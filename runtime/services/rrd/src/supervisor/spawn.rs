// SPDX-License-Identifier: Apache-2.0
//! 起进程的唯一漏斗：低电闸、旧 handle 清理、环境注入与成功/失败记账。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::job::Rr3SpawnJob;
use super::schedule::{rr3_absorb_exit, rr3_low_power_retry, rr3_schedule_due, Rr3ExitCause};
use super::unit_log::rr3_open_unit_log;
use super::RR3_LOW_POWER_RETRY_MS;
use crate::daemon::rr3_now_ms;
use crate::registry::{Rr3RestartPlan, RrdRegistry};
use crate::{rr3_lock, rr3_log, rr3_log_gate};

/// 启动现场的只读上下文（一次 supervisor 生命内不变）：注册表、时钟基点、系统
/// 总线路径与 boot role。收成结构后 spawn 链各函数不再逐项传四个常量，参数面只
/// 留"这次启动的可变输入"（作业、次序、子进程表、到期堆）——机制与现场分离。
pub(super) struct Rr3SpawnCtx<'a> {
    pub(super) shared: &'a Arc<Mutex<RrdRegistry>>,
    pub(super) t0: Instant,
    pub(super) bus_path: &'a Path,
    pub(super) boot_role: &'a str,
}

/// 起进程的唯一漏斗：boot 与到期重启都过这里（Task 10 的 D-7 同一条教训——
/// 护栏长在唯一的入口上，比在每个调用点各写一遍强）。
///
/// 次序**固定**（spec §5.4）：`rr3_reg_own(name)`（在锁里）→ `Command::spawn` →
/// 成功后 `rr3_reg_reborn`（世次标记）＋ `children.insert` + `spawn …` 日志；起进程失败 → `rr3_reg_unown` + `rr3_reg_reborn` +
/// 立刻 `rr3_reg_child_exit(&facts, false, now)` 走 EarlyExit 记账（E-3 末段：吃预算、有上限）。
/// **为什么 own 在前**：子进程可能在同一毫秒内注册完并死掉，晚一步 own 会让 conn 那一路
/// 先看到 EOF 并按"非 owned"处理 → 广播 `unregistered`，把退出码能给出的 `failed` 抢掉。
/// 这是本设计里唯一一处"次序决定语义"的地方，故测试里有对应判据（S1 的相位断言）。
///
/// 批688：只读现场（注册表/时钟基点/总线路径/boot role）收进 [`Rr3SpawnCtx`]，
/// 参数面只留本次启动的可变输入（6 参）；不再需要 too_many_arguments 豁免。
pub(super) fn rr3_boot_spawn(
    ctx: &Rr3SpawnCtx<'_>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
    job: &Rr3SpawnJob,
    attempt: u32,
    holds: u32,
) {
    let name = job.facts.name.clone();
    // S03-2：boot 名先登记进监督器子进程表（pid 暂空 + 启动装载 manifest 哈希），
    // 此后同名注册只认这个子进程 pid 与同一份 manifest 内容。
    super::children::rr3_sup_declare(&name, &job.manifest_path, &job.manifest_sha256);
    // 低电兜底（0.0.2 方案 Q4 裁定）：全局低电旗生效后**停止一切新 spawn**——boot 与
    // 重启共用本漏斗（D-7：护栏长在唯一入口上），一问全挡。挂死的旧进程不在此杀：
    // "杀而不重启"属关机策略，归 rr3-power 演进与 M6；本面只保证不再起新的。
    if rr3_boot_lp_hold(ctx.shared, due, job, &name, attempt, holds) {
        return;
    }
    rr3_boot_kill_old(children, &name);
    rr3_boot_launch(ctx, children, due, job, &name, attempt);
}

/// own → spawn → 成功入表 / 失败记账（own 必须在前：子进程可能同毫秒内注册并死掉）。
fn rr3_boot_launch(
    ctx: &Rr3SpawnCtx<'_>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
    job: &Rr3SpawnJob,
    name: &str,
    attempt: u32,
) {
    rr3_lock(ctx.shared).rr3_reg_own(name);
    let spawned = {
        let mut guard = super::children::rr3_sup_lock();
        match rr3_spawn_build(job, ctx.bus_path, ctx.boot_role, attempt).spawn() {
            Ok(child) => {
                super::children::rr3_sup_pid_put(&mut guard, name, child.id());
                Ok(child)
            }
            Err(e) => Err(e),
        }
    };
    match spawned {
        Ok(child) => {
            // 世次标记（批527）：新一轮已起、尚未注册；若它在注册前退出，收尸不得把
            // 上一世留下的 Failed 当成"本世已记过"而不再拉起。
            rr3_lock(ctx.shared).rr3_reg_reborn(name);
            rr3_spawn_ok(children, name, child, job, attempt);
        }
        Err(e) => rr3_spawn_err(ctx.shared, ctx.t0, due, job, name, e),
    }
}

/// 低电旗门：置位时留痕并把计划延后重试（返回 true = 本拍不起进程）。
/// 留痕按 [`rr3_log_gate`] 限流：连续前 3 次逐条、其后每 30 次一条摘要——
/// 低电段每 5s 一拍，没有这条时一个被扣模块约 3.5 万行/天（批679 审计面）。
/// 限流只压日志：计划照常保留、重试间隔照走。
fn rr3_boot_lp_hold(
    shared: &Arc<Mutex<RrdRegistry>>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
    job: &Rr3SpawnJob,
    name: &str,
    attempt: u32,
    holds: u32,
) -> bool {
    if !rr3_lock(shared).rr3_reg_lp_is_set() {
        return false;
    }
    // 计划不丢：旗解除后模块必须回得来。丢了就是"一次低电段永久少一个模块"，
    // rr3-power 自己死掉更会锁死解除路径（只有它能发 battery/ok）。
    if rr3_log_gate(holds) {
        rr3_log(&format!(
            "低电兜底：拒绝 spawn {name}（全局低电旗已置位，停止新 spawn）；计划保留，{}ms 后重试（连续第 {} 次被拒，旗解除即放行） scope=supervisor stage=spawn_hold code=low_power",
            RR3_LOW_POWER_RETRY_MS,
            holds.saturating_add(1)
        ));
    }
    rr3_schedule_due(
        due,
        rr3_low_power_retry(name, attempt, &job.facts.entry, holds),
    );
    true
}

/// 同名旧 handle 先杀后收：覆盖 `Child` 不等于杀进程（std 的 drop 既不 kill 也不 wait）。
/// 批773：kill 失败（典型是 ESRCH = 进程已自行退出）不再宣称"杀掉"，只报"转为收尸"——
/// 这一行是 S4 判据的证据行，说法必须与事实一致。
fn rr3_boot_kill_old(children: &mut BTreeMap<String, Child>, name: &str) {
    if let Some(mut old) = children.remove(name) {
        super::children::rr3_sup_child_gone(name);
        // 走到这里只有一种形状：到期判死挂住的子进程（conn/收尸那两路都会先把 handle 交出来）。
        // 不杀就是"两份同名进程并存 + 旧 handle 被 insert 覆盖成永久孤儿"。
        let pid = old.id();
        let killed = old.kill();
        let _ = old.wait(); // 当场收掉，绝不留僵尸；这里阻塞是故意的（就等这一个）
        match killed {
            Ok(()) => rr3_log(&format!("杀掉挂死的 {name} pid={pid}")),
            Err(e) => rr3_log(&format!(
                "清理旧进程 {name} pid={pid}：kill 未生效（{e}），已收尸 scope=supervisor stage=kill_old code=kill_failed pid={pid}"
            )),
        }
    }
}

/// 起进程命令的组装：E-6 三件环境（连哪儿/是谁/做什么）+ 四路后端覆盖与描述符、
/// 执行轴状态，空值一律不注入；stderr 接 per-unit 日志（append），打不开回退 inherit。
fn rr3_spawn_build(job: &Rr3SpawnJob, bus_path: &Path, boot_role: &str, attempt: u32) -> Command {
    let name = job.facts.name.as_str();
    // E-6 的三件环境：连哪儿（rrd 自己的 socket 绝对路径）、是谁（该 job 的 manifest
    // 绝对路径，每次重启重读）、做什么（`--boot-role` 的值，原样透传、rrd 不解释）。
    // 物理绑定描述符（批D④）只在非空时追加注入：空 = 装配单未给 [hardware]（或
    // --manifest 直起），模块侧 rr-hal 维持"无描述符"fail-closed，应急 env 可救。
    // S02：先清空继承环境，再按白名单注入——RR3_REBOOT_OK、心跳文件路径与监督参数
    // 绝不落入子模块；父环境里的任意变量（含 secret）默认不可见。
    let mut cmd = Command::new(&job.entry);
    cmd.env_clear();
    // E-6 的三件环境：连哪儿（rrd 自己的 socket 绝对路径）、是谁（该 job 的 manifest
    // 绝对路径，每次重启重读）、做什么（`--boot-role` 的值，原样透传、rrd 不解释）。
    cmd.env("RR3_BUS_PATH", bus_path)
        .env("RR3_MANIFEST", &job.manifest_path)
        .env("RR3_SIM_PEER_ROLE", boot_role);
    // 白名单转发先于 job 显式注入：同名键（如 RR3_HAL_BACKEND）以装配单/job 为真值。
    rr3_spawn_env_allow(&mut cmd);
    rr3_spawn_env(&mut cmd, job);
    // 见文件头的 stdout 纪律：子进程输出绝不进 rrd 自己那条管道（stdout null 不动）。
    // stderr 接 per-unit 日志文件（门 r 留痕通道定形，批N4 件八）：模块留痕唯一可达
    // 通道——append 语义让"一次重启后仍能取到崩溃前的最后 N 行"（§17 同轨判据）天然
    // 成立；文件打不开回退 inherit 并点名，观测通道故障降级、不挡起跑。
    let stderr_stdio = rr3_unit_stderr(bus_path, name, attempt);
    cmd.stdout(Stdio::null()).stderr(stderr_stdio);
    // 父死子收（Linux）：rrd 崩溃/被杀时子进程不能变孤儿继续占 UART/声卡。
    // 2026-11-09 真板实录：部署停旧栈后新 sense 连报两次 `HAL 设备忙`——旧 sense
    // 的音频读线程仍持有 /dev/ttyAMA0 flock。PDEATHSIG 让内核在父进程死亡时给
    // 子进程补 SIGTERM，孤儿窗口从"等模块自己发现总线断了"缩到信号投递延迟。
    // pre_exec 只调 prctl（async-signal-safe，无分配），失败按 spawn 错误上抛。
    #[cfg(target_os = "linux")]
    rr3_pdeath_signal(&mut cmd);
    cmd
}

/// pre_exec 装 PDEATHSIG：父进程死亡由内核补 SIGTERM。
/// fork 与 prctl 之间父进程若已死，内核不会再补信号（信号只在注册后父亡时投递）——
/// 装完立刻核对 getppid：已被托孤（不再是 rrd 本进程）即失败退出，不留孤儿占设备。
#[cfg(target_os = "linux")]
fn rr3_pdeath_signal(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id() as libc::pid_t;
    // SAFETY：pre_exec 闭包只调用 async-signal-safe 的 rr3_pdeath_set。
    unsafe {
        cmd.pre_exec(move || rr3_pdeath_set(parent));
    }
}

/// pre_exec 闭包体：装 PDEATHSIG 并核对父进程未被托孤（仅 prctl/getppid 调用）。
#[cfg(target_os = "linux")]
fn rr3_pdeath_set(parent: libc::pid_t) -> std::io::Result<()> {
    // SAFETY：仅 prctl/getppid 调用并读 errno，不触碰父进程状态。
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::getppid() != parent {
            return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
        }
    }
    Ok(())
}

/// per-unit 日志 stderr；打不开回退 inherit 并点名（观测降级不挡起跑）。
/// 每次 spawn 先写一行边界：append 语义保留历次重启的输出，没有边界就无法把
/// "第 N 次重启后的行"与旧行分开（attempt 与 rrd.log 的 `spawn` 行同值，
/// 真板卡住时可先把 unit 日志按界分段，再对时间戳）。
fn rr3_unit_stderr(bus_path: &Path, name: &str, attempt: u32) -> Stdio {
    match rr3_open_unit_log(bus_path, name) {
        Ok(mut f) => {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let _ = writeln!(f, "===== rrd spawn {name} attempt={attempt} at {ms} =====");
            Stdio::from(f)
        }
        Err(e) => {
            rr3_log(&format!(
                "per-unit 日志打不开（{name}）: {e} —— stderr 回退 inherit"
            ));
            Stdio::inherit()
        }
    }
}

/// 子进程环境白名单（S02-2）：白名单外变量（含 `RR3_REBOOT_OK`、`RR3_HEARTBEAT_FILE`、
/// `RR3_DATA_DIR` 等监督/解锁参数）一律不继承。逐项理由：
/// - PATH/HOME/TMPDIR：模块 fork 外部工具、读 `~/.rr3/secrets.json`、临时文件落位；
/// - RR3_HAL_BACKEND：`--manifest` 调试路径无装配单时的后端显式选择（装配单/job
///   注入的同名值随后覆盖）；
/// - RR3_HAL_SIM_*：rr-hal sim 后端现场救场/演练参数（波型、判向、电量、断链）；
/// - RR3_HAL_* 设备/外设应急覆盖：rr-hal 描述符为底、env 应急（音频/舵机/GPIO/电源/
///   链路/显示/外设/tee）；不转发会让 systemd drop-in 的覆盖静默失效（Pi4B 音频回归）；
/// - RR3_*_CONFIG：六模块 config 路径覆盖（部署/演练可把 config 放在 manifest 目录外）；
/// - RR3_PANEL_ADDR：interact 面板监听地址覆盖（演练并发隔离/现场改口）；
/// - RR3_BRAIN_CLOUD/RR3_BRAIN_MOCK_ASR_TEXT/RR3_TTS_BACKEND：云档/mock/宿主 TTS 档位；
/// - RR3_CLOUD_API_KEY：brain 云 ASR/LLM/TTS 密钥（cloud.env 注入；不转发则唤醒/对话不可用）；
/// - RR3_SECRETS_FILE：secrets 文件路径覆盖（`HOME` 之外的单点注入）；
/// - RR3_OTA_TRUST_*：ctl.ota 子进程 rr3-ota-ctl 的信任表装配数据（S01：受控目录
///   前缀表与 host 允许表；缺表即空表 fail-closed 拒——不转发等于升级永远被拒）；
/// - RR3_PANEL_TOKEN：面板鉴权令牌（S04，rr3-interact 消费；缺省全拒 401，不转发等于
///   生产面板不可用。仅转发给同 UID 受信模块面，属最小可用面）。
const RR3_SPAWN_ENV_ALLOW: [&str; 53] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "RR3_HAL_BACKEND",
    "RR3_HAL_ALSA_DEVICE",
    "RR3_HAL_PWM_CHIP",
    "RR3_HAL_PWM_CHANNEL",
    "RR3_HAL_GPIO_CHIP",
    "RR3_HAL_GPIO_FAN_LINE",
    "RR3_HAL_GPIO_LED_LINE",
    "RR3_HAL_GPIO_RELAY_LINE",
    "RR3_HAL_I2C_BUS",
    "RR3_HAL_INA219_ADDR",
    "RR3_HAL_INA219_SHUNT_MOHM",
    "RR3_HAL_INA219_ILSB_UA",
    "RR3_HAL_LINK_IFNAME",
    "RR3_HAL_SPI_DEVICE",
    "RR3_HAL_OLED_ADDR",
    "RR3_HAL_SIM_WAVE",
    "RR3_HAL_SIM_DOA_DEG",
    "RR3_HAL_SIM_BATTERY_PERCENT",
    "RR3_HAL_SIM_BATTERY_CHARGING",
    "RR3_HAL_SIM_LINK_UP",
    "RR3_HAL_SIM_LINK_SSID",
    "RR3_HAL_SIM_LINK_RSSI",
    "RR3_HAL_PERIPH_UART",
    "RR3_HAL_PERIPH_AXIS",
    "RR3_HAL_PERIPH_BAUD",
    "RR3_HAL_ESP32_TEE",
    "RR3_SENSE_CONFIG",
    "RR3_INTERACT_CONFIG",
    "RR3_ACT_CONFIG",
    "RR3_BRAIN_CONFIG",
    "RR3_CONNECT_CONFIG",
    "RR3_POWER_CONFIG",
    "RR3_PANEL_ADDR",
    "RR3_BRAIN_CLOUD",
    "RR3_BRAIN_MOCK_ASR_TEXT",
    "RR3_TTS_BACKEND",
    "RR3_CLOUD_API_KEY",
    "RR3_SECRETS_FILE",
    "RR3_OTA_TRUST_BOOTCONF",
    "RR3_OTA_TRUST_ENV",
    "RR3_OTA_TRUST_CMDLINE",
    "RR3_OTA_TRUST_KEYS",
    "RR3_OTA_TRUST_SLOT_DEV",
    "RR3_OTA_TRUST_HOSTS",
    "RR3_PANEL_TOKEN",
    "RR3_PANEL_TOKEN_FILE",
    "RR3_OTA_INDEX_URL",
    "RR3_OTA_CHANNEL",
    "RR3_OTA_UPDATE_MODE",
    "RR3_OTA_CHECK_PERIOD_S",
];

/// 白名单转发：只把显式点名的变量从 rrd 环境原样带进子进程；其余一律缺席。
fn rr3_spawn_env_allow(cmd: &mut Command) {
    for key in RR3_SPAWN_ENV_ALLOW {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
}

/// 可选面注入：物理绑定描述符、HAL 后端与音频/舵机/显示三面覆盖、执行轴状态，
/// 空值/None 一律不注入（模块侧折 fail-closed 缺省）。
fn rr3_spawn_env(cmd: &mut Command, job: &Rr3SpawnJob) {
    if !job.hal_bindings.is_empty() {
        cmd.env("RR3_HAL_BINDINGS", &job.hal_bindings);
    }
    // P0-3 根因门：装配单声明的 HAL 后端注入子进程 `RR3_HAL_BACKEND`——后端选择
    // 是部署事实，必须进装配单显式数据，不靠隐式缺省（漏 env 静默落 sim = 生产
    // 假验证）。空串 = --manifest 调试路径不注入（模块侧走平台缺省）。
    if !job.hal_backend.is_empty() {
        cmd.env("RR3_HAL_BACKEND", &job.hal_backend);
    }
    // 音频采集面后端覆盖（组合档 Pi×ESP32 用 esp32）：注入 `RR3_HAL_AUDIO_BACKEND`，
    // 让音频面独占 UART 而不影响全局后端。None 不注入（音频面回落全局 hal_backend）。
    rr3_env_opt(cmd, "RR3_HAL_AUDIO_BACKEND", job.audio_backend.as_deref());
    // 舵机面后端覆盖（P0-4 组合档归属）：组合档舵机在 ESP32 板上时设 esp32。
    // None 不注入（舵机面回落全局 hal_backend）。
    rr3_env_opt(cmd, "RR3_HAL_SERVO_BACKEND", job.servo_backend.as_deref());
    // 显示面后端覆盖（P0-4 组合档归属）：组合档 OLED/点阵在 ESP32 板上时设 esp32。
    // None 不注入（显示面回落全局 hal_backend）。
    rr3_env_opt(
        cmd,
        "RR3_HAL_DISPLAY_BACKEND",
        job.display_backend.as_deref(),
    );
    // 执行轴状态（批N3 件三）：空值不注入——模块侧折保守缺省（未标定不得自动），
    // 与 hal_bindings 同一条"空 = 无真值，fail-closed"纪律
    if !job.axis_state.is_empty() {
        cmd.env("RR3_ACT_AXIS_STATE", &job.axis_state);
    }
}

/// 可选后端覆盖注入：None 不注入（对应能力面回落全局后端）。
fn rr3_env_opt(cmd: &mut Command, key: &str, v: Option<&str>) {
    if let Some(v) = v {
        cmd.env(key, v);
    }
}

/// 起进程成功：入子进程表 + 点名日志；`attempt>0` 才附尾注（boot 那次没有
/// "第几次重启"可说——S1 正是靠这个后缀把第一世与第二世分开）。
fn rr3_spawn_ok(
    children: &mut BTreeMap<String, Child>,
    name: &str,
    child: Child,
    job: &Rr3SpawnJob,
    attempt: u32,
) {
    let pid = child.id();
    children.insert(name.to_string(), child);
    let tail = if attempt > 0 {
        format!(" attempt={attempt}")
    } else {
        String::new()
    };
    rr3_log(&format!(
        "spawn {name} pid={pid} entry={}{}",
        job.entry.display(),
        tail
    ));
}

/// 起进程失败：撤所有权标记 + EarlyExit 记账（已知边界②：瞬态错误或被外部占名，
/// 走吃预算、有上限那一路）。撤标记是必须的——否则同名新实例的 EOF 会被永远钉在
/// `DeferredToExitStatus` 上。
fn rr3_spawn_err(
    shared: &Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
    job: &Rr3SpawnJob,
    name: &str,
    e: std::io::Error,
) {
    rr3_lock(shared).rr3_reg_unown(name);
    super::children::rr3_sup_child_gone(name);
    // 新一轮尝试已发起（本次失败）：收尸不得被上一世的 Failed 封死——E-3 要求
    // 起进程失败也吃预算、有上限（批527 补：旧实现第二世起就会走 Silent 而不再记）。
    rr3_lock(shared).rr3_reg_reborn(name);
    let detail = e.to_string();
    let verdict = rr3_lock(shared).rr3_reg_child_exit(&job.facts, false, rr3_now_ms(t0));
    rr3_absorb_exit(shared, name, Rr3ExitCause::Spawn(&detail), verdict, due);
}

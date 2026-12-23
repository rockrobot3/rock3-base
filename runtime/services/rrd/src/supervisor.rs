// SPDX-License-Identifier: Apache-2.0
//! spawn/重启唯一执行者：单执行线程串行收尸与起进程，全 daemon 只此一条 + watchdog。
//!
//! 边界（不许被"崩溃自愈已完成"盖过）：只重启本守护起的进程（无 SO_PEERCRED，
//! 认不出外来者）；不持 SIGCHLD、不用 waitpid——`try_wait` + 扫尸节拍，死后至多
//! 一拍才知；depends/degraded 由 daemon/registry 裁定，本文件只交出收尸事实。
//!
//! 纪律：`rr3_lock(...).rr3_reg_*()` 先绑定再 `match`（写进匹配式会把 guard 延寿，
//! 臂内重入即自死锁）；退避进 `due`，**绝不** sleep——一条退避不能停摆整机收尸；
//! 子进程 stdout 必须 null（测试 needle 读 rrd 的 stdout），stderr 进
//! `<socket>.log/<unit>.log`；`spawn ` 只用于成功起进程，失败一律 `起进程失败`。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::registry::{Rr3RestartPlan, RrdRegistry};
use crate::rr3_log;

use reap::{rr3_fire_due, rr3_reap};
use schedule::rr3_schedule_due;
use spawn::{rr3_boot_spawn, Rr3SpawnCtx};

mod children;
pub(crate) mod counts;
mod job;
mod note;
mod peer_auth;
mod reap;
mod schedule;
mod spawn;
mod unit_log;

pub use children::{rr3_sup_child_lookup, rr3_sup_child_verify, Rr3SupChild};
pub use job::{rr3_boot_job_parse, Rr3SpawnJob, Rr3SuperMsg, Rr3Supervisor};
pub use peer_auth::{
    rr3_allowed_uids, rr3_ctl_write_ok, rr3_ctl_write_uids, rr3_parse_uids, rr3_peer_cred,
    rr3_uid_allowed, Rr3PeerCred,
};

/// 低电旗期间的启动重试间隔：计划保留、延后重问（旗解除后即放行）。
/// 5s 与运维观察节奏同档；低电段本身应短于一次充电恢复。
const RR3_LOW_POWER_RETRY_MS: u64 = 5_000;

/// 起唯一那条 supervisor 线程。`sweep` 复用 `--watchdog-tick-ms`（E-5：生产 200ms / 测试 20ms），
/// 不新增 CLI 旋钮。
pub fn rr3_spawn_supervisor(
    rx: Receiver<Rr3SuperMsg>,
    shared: Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    sweep: Duration,
    bus_path: PathBuf,
    boot_role: String,
) -> JoinHandle<()> {
    thread::spawn(move || {
        // 与 watchdog 同一口径：日志打在**线程内**，它证明的是"线程真的跑起来过"，
        // 而不是"走到了 spawn 那一行"。
        rr3_log(&format!("supervisor 启动 sweep={}ms", sweep.as_millis()));
        let mut jobs: BTreeMap<String, Rr3SpawnJob> = BTreeMap::new();
        let mut children: BTreeMap<String, Child> = BTreeMap::new();
        let mut due: Vec<(Instant, Rr3RestartPlan)> = Vec::new();
        // 只读现场一份（批688）：注册表/时钟基点/总线路径/boot role 在整条 supervisor
        // 生命内不变，收进 ctx 后 tick 与 spawn 链的参数面只留可变输入。
        let ctx = Rr3SpawnCtx {
            shared: &shared,
            t0,
            bus_path: &bus_path,
            boot_role: &boot_role,
        };
        let mut note = note::Rr3NoteWin::rr3_note_new(
            Duration::from_millis(crate::period::rr3_note_ms()),
            sweep,
            Instant::now(),
        );
        loop {
            let at = Instant::now();
            let (keep, spawned, work) =
                rr3_super_tick(&rx, sweep, &ctx, &mut jobs, &mut children, &mut due);
            // 现行欠账三格（批1212）：摘要行与 ctl.status 同一份事实——摘要给人翻日志，
            // status 给手上有总线的人，两边不许各数各的。
            let sizes = (jobs.len(), children.len(), due.len());
            counts::rr3_sup_counts_set(sizes);
            // 含进程创建的拍不计入稳态最慢一拍；稳态拍只算处理耗时（不含 recv_timeout 等待）
            let spent = if spawned {
                Duration::ZERO
            } else {
                sweep + work
            };
            note.rr3_note_feed(at, spent, sizes, &shared, t0);
            if !keep {
                break;
            }
        }
    })
}

/// 一拍等多久：`sweep` 与"最近一个到期点"取小者。为什么不能只用 `sweep`：
/// `recv_timeout` 一收到消息就立刻醒，醒完这一轮又 park 回 `sweep` —— 而既有 e2e
/// 线级用例的 tick 是 1 小时（`RR3_QUIET_WATCHDOG_TICK_MS`），那样"20ms 后到期的
/// 重启"永远等不到 `rr3_fire_due` 被叫到，E-1 那句 `跳过重启` 也就永远打不出来
/// （`e2e_sim_peer` 那条对照用例正面等的就是它）。取小者同时把 E-4 补全：退避表是
/// **到期时刻**队列，到点了就得有人看表；"没东西到期时这一拍仍等于
/// `--watchdog-tick-ms`"这句话没被改动（E-5 的接线照旧）。
fn rr3_sweep_wait(due: &[(Instant, Rr3RestartPlan)], sweep: Duration) -> Duration {
    let Some(at) = due.iter().map(|(at, _)| *at).min() else {
        return sweep;
    };
    sweep.min(at.saturating_duration_since(Instant::now()))
}

/// supervisor 一拍：收件 → 扫尸 → 到期执行。返回 `(继续运行, 本拍含 boot 投递)`。
fn rr3_super_tick(
    rx: &Receiver<Rr3SuperMsg>,
    sweep: Duration,
    ctx: &Rr3SpawnCtx<'_>,
    jobs: &mut BTreeMap<String, Rr3SpawnJob>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
) -> (bool, bool, Duration) {
    let wait = rr3_sweep_wait(due, sweep);
    // 一次收件即一拍：`Timeout` 就是"这一拍没信"（节拍本身）。
    let mut keep_running = true;
    let mut booted = false;
    match rx.recv_timeout(wait) {
        Ok(Rr3SuperMsg::Boot(job)) => {
            booted = true;
            // 先登记"我能起谁"再起第一世：`rr3_reap` 假定"children 有句柄时 jobs 必已有
            // 记录"就建立在这个顺序上（`children` 的键只可能来自这里）；万一不一致，
            // 收尸只点名跳过、不 panic（reap.rs 的防御分支，`reap_orphan_handle` 钉住）。
            // 这里不打日志：可见证据是 `rr3_boot_spawn` 的 `spawn …` 那一行，
            // 多打一条"登记了"只是把同一件事说两遍（日志面每多一行就要多审一次 needle）。
            let job = *job;
            let for_spawn = job.clone();
            jobs.insert(job.facts.name.clone(), job);
            rr3_boot_spawn(ctx, children, due, &for_spawn, 0, 0);
        }
        Ok(Rr3SuperMsg::Restart(plan)) => rr3_schedule_due(due, plan),
        Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => {
            // brief 把 Disconnected 也当"这一拍没信"，但它是**永久**状态：
            // `recv_timeout` 在已断开的通道上立即返回 Err，于是"每拍等 sweep"退化成
            // 100% 忙等（正是本仓拒 `--watchdog-tick-ms 0` 的那条理由）。
            // 现值：daemon 永不 shutdown（`incoming()` 不返回），而 watchdog 与每条 conn
            // 各持一份 Sender，所以这一支在真路径上不可达；真到了那一刻说明进程正在收尾，
            // 剩下的子进程由 rrd 退出与 `e2e_spawn_restart` 的 S5（孤儿卫生）负责。
            // 冲突已写进实施报告：这一支按"退出而不忙等"实现，语义与 brief 相同
            //（都不再处理新请求），只是不烧核。
            rr3_log("supervisor 退出：已无投递方（不再忙等）");
            keep_running = false;
        }
    }
    let work_at = Instant::now();
    rr3_reap(ctx.shared, ctx.t0, jobs, children, due);
    let spawned = rr3_fire_due(ctx, jobs, children, due);
    (keep_running, booted || spawned, work_at.elapsed())
}

#[cfg(test)]
mod tests {
    use super::job::RR3_JOB_MANIFEST_MAX;
    use super::schedule::rr3_low_power_retry;
    use super::unit_log::rr3_open_unit_log;
    use super::*;
    use crate::rr3_lock;
    use std::io::Write;
    use std::path::Path;

    /// 模块 manifest 读取上界（批815）：误指大文件按坏档拒（None），不把文件
    /// 体量带进监督线程。
    #[test]
    fn job_manifest_cap() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("时钟在 UNIX_EPOCH 之前")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rr3-manifest-big-{}-{nanos}.toml",
            std::process::id()
        ));
        std::fs::write(&path, vec![b'a'; (RR3_JOB_MANIFEST_MAX + 1) as usize])
            .expect("写超界 manifest");
        assert!(rr3_boot_job_parse(&path).is_none(), "超界 manifest 必须拒");
        let _ = std::fs::remove_file(&path);
    }

    /// 门 r 机制面（批N4 件八）：per-unit 日志三断言——打开即建、append 不截断
    /// （"一次重启后仍能取到崩溃前的行"的载体语义）、socket 无父段时 fail-closed
    /// 报错（绝不落到 CWD 相对路径上悄悄建目录）。
    #[test]
    fn unit_log_fail_closed() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("时钟在 UNIX_EPOCH 之前")
            .as_nanos();
        let sock =
            std::env::temp_dir().join(format!("rr3-unit-log-{}-{nanos}.sock", std::process::id()));

        // 两世 spawn 各写一行，两行都在——append 不 truncate
        let f1 = rr3_open_unit_log(&sock, "rr3-x").expect("首开即建");
        drop(f1);
        let f2 = rr3_open_unit_log(&sock, "rr3-x").expect("重开不拒");
        writeln!(&f2, "first").expect("写首行");
        drop(f2);
        let f3 = rr3_open_unit_log(&sock, "rr3-x").expect("第三世仍 append");
        writeln!(&f3, "second").expect("写次行");
        drop(f3);
        let mut dir_os = sock.clone().into_os_string();
        dir_os.push(".log");
        let text = std::fs::read_to_string(PathBuf::from(dir_os.clone()).join("rr3-x.log"))
            .expect("日志文件可读");
        assert!(
            text.contains("first") && text.contains("second"),
            "append 语义被破: {text:?}"
        );
        let _ = std::fs::remove_dir_all(PathBuf::from(dir_os));

        // socket 无父段（空路径）必须报错，而不是相对 CWD 悄悄建目录
        assert!(
            rr3_open_unit_log(Path::new(""), "rr3-x").is_err(),
            "空 socket 路径应 fail-closed"
        );
    }

    /// per-unit 轮转在打开前做（批746）：超上界文件 rename 到 `.1`，新代从零开始。
    /// 长跑期间子进程持 fd 直写，rrd 只能在 spawn 窗口收口体量——这条判据把
    /// "打开前轮转"钉成契约，防止有人把轮转挪到运行期（挪了也拦不住直写 fd）。
    #[test]
    fn unit_log_rotates_at_open() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("时钟在 UNIX_EPOCH 之前")
            .as_nanos();
        let sock =
            std::env::temp_dir().join(format!("rr3-unit-rot-{}-{nanos}.sock", std::process::id()));
        let dir = crate::rr3_unit_log_dir(&sock);
        std::fs::create_dir_all(&dir).expect("建日志目录");
        let path = dir.join("rr3-r.log");
        // 3 MiB 稳超 2 MiB 上界（`RR3_LOG_MAX_BYTES`，sink.rs）；阈值若上调到
        // 3 MiB 以上，本用例会红——那正是"轮转契约变了"该被看见的时刻。
        let over = vec![b'x'; 3 * 1024 * 1024];
        std::fs::write(&path, &over).expect("写超界日志");
        let f = rr3_open_unit_log(&sock, "rr3-r").expect("打开即轮转");
        drop(f);
        assert!(dir.join("rr3-r.log.1").exists(), "超界文件应让位到 .1");
        assert_eq!(
            std::fs::metadata(&path).expect("新代存在").len(),
            0,
            "新代从零开始"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内部账不一致（children 有句柄、jobs 无记录）只点名跳过（批713 审计补盲）：
    /// 句柄必须当场交出——留着就"同名进程再也起不来、退出码永远收不到"；也不得
    /// 排队重启（没有 job 就没有可起的入口）。这条防御分支此前零测试。
    #[cfg(unix)]
    #[test]
    fn reap_orphan_handle() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
        let name = format!("rr3-ghost-{}", std::process::id());
        let mut child = std::process::Command::new("/usr/bin/true")
            .spawn()
            .expect("起 /usr/bin/true");
        let _ = child.wait(); // 状态进 Child；此后 try_wait 仍回 Some
        let mut children = BTreeMap::new();
        children.insert(name.clone(), child);
        let jobs = BTreeMap::new();
        let mut due = Vec::new();
        rr3_reap(&shared, Instant::now(), &jobs, &mut children, &mut due);
        assert!(children.is_empty(), "句柄必须当场交出");
        assert!(due.is_empty(), "账不一致不得排队重启");
        assert!(
            !crate::rr3_log_query(&format!("收尸跳过 {name}"), 8).is_empty(),
            "必须点名跳过，不许静默"
        );
    }

    /// 等待拍取 min(节拍, 最近到期)：无计划按节拍；已过期立即执行；远期到期
    /// 不超过节拍（节拍本身仍要跑）——退避不能把 supervisor 停摆。
    #[test]
    fn sweep_wait_bounds() {
        let plan = Rr3RestartPlan {
            name: "m".into(),
            attempt: 1,
            delay_ms: 0,
            entry: "e".into(),
            holds: 0,
        };
        let sweep = Duration::from_millis(200);
        assert_eq!(rr3_sweep_wait(&[], sweep), sweep, "无计划按节拍");
        let past = vec![(Instant::now() - Duration::from_secs(1), plan.clone())];
        assert_eq!(rr3_sweep_wait(&past, sweep), Duration::ZERO, "过期立即");
        let far = vec![(Instant::now() + Duration::from_secs(3600), plan)];
        assert_eq!(rr3_sweep_wait(&far, sweep), sweep, "远期不超过节拍");
    }

    /// 低电拒绝只延后、不丢计划：身份/第几次/入口必须原样带过，延迟足够大
    /// （远大于扫尸节拍），避免低电段内紧循环重试；`holds` 逐次递增（打点限流
    /// 的档位来源），且不触碰重启预算。
    #[test]
    fn low_keeps_delays() {
        let p = rr3_low_power_retry("rr3-power", 2, "bin/rr3-power", 0);
        assert_eq!(p.name, "rr3-power");
        assert_eq!(p.attempt, 2, "重启预算的计数不因被拒而归零");
        assert_eq!(p.entry, "bin/rr3-power");
        assert_eq!(p.delay_ms, RR3_LOW_POWER_RETRY_MS);
        assert_eq!(p.holds, 1, "首次被拒后 holds 递增一次");
        assert!(
            p.delay_ms >= 1_000,
            "重试间隔必须远大于扫尸节拍，低电段内不得紧循环"
        );
        let p2 = rr3_low_power_retry("rr3-power", 2, "bin/rr3-power", p.holds);
        assert_eq!(p2.holds, 2, "连续被拒必须累计");
        assert_eq!(p2.attempt, 2, "累计 holds 不改重启预算");
    }

    /// 低电期拒绝 → 旗解除后同一计划照常执行（批679 审计补盲区）：机制面
    /// "计划保留"不只在形状上钉（`low_keeps_delays` 钉身份/次数/延迟），还要
    /// 走完到期表 → spawn 漏斗的两拍：低电拍不 spawn、计划回表且 holds 递增；
    /// 清旗后同一计划必须真的起进程。旧实现只测了形状，"解除后回得来"这条
    /// 端到端判据一直缺席（低电段一长就没人验证模块还会不会回来）。
    #[cfg(unix)]
    #[test]
    fn lp_hold_then_release_spawns() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
        let job = lp_test_job("rr3-sima");
        let mut jobs = BTreeMap::new();
        jobs.insert(job.facts.name.clone(), job.clone());
        let mut children = BTreeMap::new();
        let sock = std::env::temp_dir().join(format!("rr3-lp-{}.sock", std::process::id()));
        let plan = Rr3RestartPlan {
            name: "rr3-sima".into(),
            attempt: 1,
            delay_ms: 0,
            entry: "/usr/bin/true".into(),
            holds: 0,
        };
        // 第一拍：低电旗置位 → 拒绝 + 计划回表（被拒不记账）。
        rr3_lock(&shared).rr3_reg_lp_raise(0);
        let mut due = vec![(Instant::now(), plan)];
        let ctx = Rr3SpawnCtx {
            shared: &shared,
            t0: Instant::now(),
            bus_path: &sock,
            boot_role: "e2e",
        };
        rr3_fire_due(&ctx, &jobs, &mut children, &mut due);
        assert!(children.is_empty(), "低电旗置位时不得起进程");
        assert_eq!(due.len(), 1, "计划必须保留");
        assert_eq!(due[0].1.holds, 1, "被拒次数用于打点限流");
        assert_eq!(due[0].1.attempt, 1, "被拒不吃重启预算");
        // 第二拍：清旗 + 把到期点拨到现在（5s 重试间隔属策略面）→ 同一计划执行。
        rr3_lock(&shared).rr3_reg_lp_lower();
        due[0].0 = Instant::now();
        rr3_fire_due(&ctx, &jobs, &mut children, &mut due);
        assert!(
            children.contains_key("rr3-sima"),
            "旗解除后同一计划必须照常执行"
        );
        assert!(due.is_empty(), "执行过的计划不得留在到期表");
        for (_, mut c) in children {
            let _ = c.wait(); // /usr/bin/true 立即退出，收尸防僵尸
        }
        let _ = std::fs::remove_dir_all(crate::rr3_unit_log_dir(&sock));
    }

    /// 到期表 → spawn 漏斗的最小 job（entry 用系统真程序，不引入模块依赖）。
    #[cfg(unix)]
    fn lp_test_job(name: &str) -> Rr3SpawnJob {
        Rr3SpawnJob {
            manifest_path: PathBuf::from(format!("/nonexistent/{name}.toml")),
            entry: PathBuf::from("/usr/bin/true"),
            facts: crate::manifest::Rr3ManifestFacts {
                name: name.into(),
                heartbeat_ms: 1000,
                watchdog_ms: 1000,
                restart_policy: "always".into(),
                entry: "/usr/bin/true".into(),
                lang: "rust".into(),
                start_priority: 100,
                depends_required: Vec::new(),
                provides: Vec::new(),
                rpc_exposes: Vec::new(),
                subscribes: Vec::new(),
            },
            hal_bindings: String::new(),
            axis_state: String::new(),
            hal_backend: String::new(),
            audio_backend: None,
            servo_backend: None,
            display_backend: None,
            manifest_sha256: String::new(),
        }
    }
}

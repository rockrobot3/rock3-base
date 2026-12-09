// SPDX-License-Identifier: Apache-2.0
//! 装配链与启动摘要：boot 产物构造、后端/降级点名、日志落盘与独占绑定。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rr_ipc::Rr3UdsListener;
use serde_json::json;

use crate::cli::RrdConfig;
use crate::registry::RrdRegistry;
use crate::{rr3_lock, rr3_log};

/// 装配链产物：--profile 正门与 --manifest 调试后门的统一输入
pub(super) struct Rr3DaemonBoot {
    pub(super) manifests: Vec<PathBuf>,
    /// 缺格模块（`degrade` 中类别为 `missing_slot` 的投影，boot 序跳过这些名字）
    pub(super) degraded: BTreeSet<String>,
    /// 降级原因（模块, 类别, 点名文案）：`missing_slot` / `assemble_broken`，
    /// 单源供启动摘要与 `ctl.health` 读回（远程诊断不必翻启动日志）
    pub(super) degrade: Vec<(String, String, String)>,
    /// 装配点名行（缺格/缺角色/装配缺项/轴档案/环容量）：装配期只收集不播报——
    /// 落盘通道在取得端点所有权之后才开，播报随后由 [`rr3_boot_announce`] 一次做完
    pub(super) notices: Vec<String>,
    pub(super) hal_bindings: String,
    pub(super) axis_state: String,
    pub(super) predegraded: BTreeSet<String>,
    pub(super) hal_backend: String,
    pub(super) audio_backend: Option<String>,
    pub(super) servo_backend: Option<String>,
    pub(super) display_backend: Option<String>,
    /// 装配单 [platform].tier（`--manifest` 后门为空）
    pub(super) tier: String,
    /// 装配单 [platform].chip（`--manifest` 后门为空）
    pub(super) chip: String,
}

/// 装配链（0.0.2 方案 D2，Q3 裁定）：--profile 是装机正门——enabled_slots 决定起谁，
/// 装载/查册/缺格判定/manifest 解析全部在 bind 之前完成（fatal 即非 0 退出，
/// 套接字不留残迹）；--manifest 调试后门维持原路径。两路径共用 plan_boot 仲裁与
/// supervisor spawn，不双真值。缺格不是致命项（方案 P2：缺格只降点名模块）。
pub(super) fn rr3_daemon_boot(cfg: &RrdConfig) -> Result<Rr3DaemonBoot, String> {
    let Some(p) = &cfg.profile else {
        // None 臂 = 仅 --manifest 调试后门（基-23）：裸起在 cli parse 处已非 0 退出。
        // 后门无装配单：hal_bindings/axis_state/hal_backend 空（spawn 不注入）、
        // 无缺格点名、无装配快照（ctl.wiring 如实回不可得）。
        return Ok(Rr3DaemonBoot {
            manifests: cfg.manifests.clone(),
            degraded: BTreeSet::new(),
            degrade: Vec::new(),
            notices: Vec::new(),
            hal_bindings: String::new(),
            axis_state: String::new(),
            predegraded: BTreeSet::new(),
            hal_backend: String::new(),
            audio_backend: None,
            servo_backend: None,
            display_backend: None,
            tier: String::new(),
            chip: String::new(),
        });
    };
    rr3_boot_profile(cfg, p)
}

/// --profile 正门：契约定位 → 装配链装载 → 日志环/快照/真值集记账定格
fn rr3_boot_profile(cfg: &RrdConfig, profile: &std::path::Path) -> Result<Rr3DaemonBoot, String> {
    // 格位/角色/器件契约与主题契约同目录（--contracts 运行期落点，T5）；接线档按
    // 装机布局由最终 machine 推导（rock3-hardware/machines/<machine>.toml，§4.3）。
    // machine 缺省读装配单顶层键，`--machine` 给定时以它为准（同一装配单对多台物理机）。
    let contracts = crate::topics_load::rr3_contracts_dir(cfg.contracts.as_deref());
    let slots = contracts.join(crate::profile::RR3_CONTRACT_BOOKS[1]);
    let roles = contracts.join(crate::profile::RR3_CONTRACT_BOOKS[2]);
    let devices = contracts.join(crate::profile::RR3_CONTRACT_BOOKS[3]);
    let platform = crate::profile::rr3_platform_dir(&contracts);
    let machine_override = cfg.machine.as_deref();
    let (wiring, machine) = crate::wiring::rr3_wiring_locate(profile, machine_override)?;
    let boot =
        crate::profile::rr3_boot_inputs(profile, &slots, &roles, &devices, &wiring, &platform)?;
    // 日志环容量一次定格（批N5 件二 F-30）：装配单 [runtime].log_ring_cap；首份胜出。
    // 定格必须先于落盘通道开启（回填行数按真容量收），播报行随 notices 一起延后。
    let cap_set = crate::rr3_log_ring_cap_set(boot.log_ring_cap);
    let mut notices = rr3_boot_notices(&boot);
    if cap_set {
        notices.insert(
            0,
            format!(
                "日志环容量定格 {} 行（装配单 [runtime].log_ring_cap）",
                boot.log_ring_cap
            ),
        );
    }
    let d = rr3_boot_degrade(&boot);
    rr3_boot_freeze(profile, &contracts, &wiring, &machine, &boot)?;
    Ok(Rr3DaemonBoot {
        manifests: boot.manifests,
        degraded: d.missing_slots,
        degrade: d.notes,
        notices,
        hal_bindings: boot.hal_bindings,
        axis_state: boot.axis_state,
        predegraded: d.broken,
        hal_backend: boot.hal_backend,
        audio_backend: boot.audio_backend,
        servo_backend: boot.servo_backend,
        display_backend: boot.display_backend,
        tier: boot.platform_tier,
        chip: boot.platform_chip,
    })
}

/// 降级派生面：原因表（单源）+ 缺格/装配缺项两集合的投影。
struct Rr3BootDegrade {
    /// （模块, 类别, 点名文案）——启动摘要与 `ctl.health` 读回同一份
    notes: Vec<(String, String, String)>,
    /// 缺格模块（boot 序跳过这些名字）
    missing_slots: BTreeSet<String>,
    /// 装配缺项模块（注册入表即 Degraded）
    broken: BTreeSet<String>,
}

/// 降级原因单源（模块, 类别, 点名文案）：缺格与装配缺项在此合流，
/// degraded/predegraded 两集合由它投影，`ctl.health` 读回同一份。
fn rr3_boot_degrade(boot: &crate::profile::Rr3ProfileBoot) -> Rr3BootDegrade {
    let notes: Vec<(String, String, String)> = boot
        .missing
        .iter()
        .map(|(m, slot)| (m.clone(), "missing_slot".to_string(), slot.clone()))
        .chain(
            boot.assemble_broken
                .iter()
                .map(|(m, msg)| (m.clone(), "assemble_broken".to_string(), msg.clone())),
        )
        .collect();
    let missing_slots = notes
        .iter()
        .filter(|(_, kind, _)| kind == "missing_slot")
        .map(|(m, _, _)| m.clone())
        .collect();
    let broken = notes
        .iter()
        .filter(|(_, kind, _)| kind == "assemble_broken")
        .map(|(m, _, _)| m.clone())
        .collect();
    Rr3BootDegrade {
        notes,
        missing_slots,
        broken,
    }
}

/// 装配快照与契约记账定格（`ctl.wiring`/`ctl.contracts` 读面源；首份胜出）：
/// boot 链验收通过的底账一次 set 进 OnceLock；契约记账重读失败是文件系统级异常，
/// fail-closed 带因拒 boot。
fn rr3_boot_freeze(
    profile: &std::path::Path,
    contracts: &std::path::Path,
    wiring: &std::path::Path,
    machine: &str,
    boot: &crate::profile::Rr3ProfileBoot,
) -> Result<(), String> {
    if let Some(s) = boot.snapshot.clone() {
        crate::assembly::rr3_assembly_set(s);
    }
    let cs = crate::contracts::rr3_contracts_scan(
        profile,
        contracts,
        wiring,
        &boot.platform_chip,
        machine,
    )?;
    if crate::contracts::rr3_contracts_set(cs) {
        rr3_log(
            "真值集记账定格：契约四册 Z-4 账＋真值集七成员基-40 账（rr3.ctl.contracts 自检判据锚）",
        );
    }
    Ok(())
}

/// 启动摘要（一行钉住本次装配的输入面与规模，排障先看这一行）。
/// 空档/芯片 = `--manifest` 后门（无装配单），显示 `-` 不造假值。
pub(super) fn rr3_boot_summary(
    tier: &str,
    chip: &str,
    profile: &str,
    modules: usize,
    predegraded: usize,
    missing: usize,
    backends: &str,
) -> String {
    let dash = |s: &str| {
        if s.is_empty() {
            "-".to_string()
        } else {
            s.to_string()
        }
    };
    format!(
        "启动摘要: tier={} chip={} profile={profile} modules={modules} 预降级={predegraded} 缺格={missing} 后端={backends}",
        dash(tier),
        dash(chip)
    )
}

/// 降级原因 → JSON 数组（`module` / `kind` / `detail`），`ctl.health` 读回。
/// 空表照实回 `[]`：装配链明确无降级，不是"未定格"。
pub(super) fn rr3_degrade_json(notes: &[(String, String, String)]) -> serde_json::Value {
    serde_json::Value::Array(
        notes
            .iter()
            .map(|(module, kind, detail)| json!({"module": module, "kind": kind, "detail": detail}))
            .collect(),
    )
}

/// HAL 后端链摘要：全局 + 三面覆盖（None/空 = 回落全局，显示 `-`）。
pub(super) fn rr3_backend_summary(
    hal: &str,
    audio: Option<&str>,
    servo: Option<&str>,
    display: Option<&str>,
) -> String {
    let hal = if hal.is_empty() { "-" } else { hal };
    format!(
        "hal={hal} audio={} servo={} display={}",
        rr3_dash_opt(audio),
        rr3_dash_opt(servo),
        rr3_dash_opt(display)
    )
}

/// 可选后端名：None/空 → `-`（回落全局，不造假值）。
fn rr3_dash_opt(s: Option<&str>) -> &str {
    s.filter(|v| !v.is_empty()).unwrap_or("-")
}

/// 启动播报（唯一播报点）：监听行 → 装配点名 → 摘要 → 读面定格。
/// **必须在独占 bind 与日志落盘之后调用**（批609）：先取端点所有权、再开共享落盘
/// 通道，被拒的第二实例才不会把自己的一行写进活实例的 rrd.log（也不消耗它的轮转
/// 预算、不误导事后取证）。后门（--manifest）无装配单：tier/chip 显示 `-`，不造假
/// 值；降级表是未知而非事实，读面须为 null（`[]` 会被误读成"确认无降级"）。
pub(super) fn rr3_boot_announce(cfg: &RrdConfig, boot: &Rr3DaemonBoot) {
    rr3_log(&format!("监听 {}", cfg.socket.display()));
    for line in &boot.notices {
        rr3_log(line);
    }
    let profile = cfg
        .profile
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "--manifest".to_string());
    let backends = rr3_backend_summary(
        &boot.hal_backend,
        boot.audio_backend.as_deref(),
        boot.servo_backend.as_deref(),
        boot.display_backend.as_deref(),
    );
    // 缺格数按 (模块, 格位) 条目计——一格一条，不是"缺格模块数"：同一模块缺两格
    // 是两个缺格，报文只数模块会把严重度报小。
    let missing_slots = boot
        .degrade
        .iter()
        .filter(|(_, kind, _)| kind == "missing_slot")
        .count();
    let summary = rr3_boot_summary(
        &boot.tier,
        &boot.chip,
        &profile,
        boot.manifests.len(),
        boot.predegraded.len(),
        missing_slots,
        &backends,
    );
    rr3_log(&summary);
    // 同一行定格给 ctl.status：远程诊断读一次应答即可看到装配面，不必翻日志。
    let _ = crate::rr3_boot_summary_set(summary);
    // 降级原因同刻定格给 ctl.health：卡在哪一格、为何不 spawn，一条应答看全。
    // 只在装配单正门定格——后门未跑装配链，未知不冒充"无降级"。
    if cfg.profile.is_some() {
        let _ = crate::rr3_degrade_set(rr3_degrade_json(&boot.degrade));
    }
}

/// 装配链点名行：缺格 / 缺角色 / 装配缺项 / 轴档案注记——四类分开，不混写。
/// 只产出不播报：播报点统一在 [`rr3_boot_announce`]（落盘通道就绪之后）。
fn rr3_boot_notices(boot: &crate::profile::Rr3ProfileBoot) -> Vec<String> {
    let mut out = Vec::new();
    rr3_notice_missing(&mut out, boot);
    rr3_notice_roles(&mut out, boot);
    rr3_notice_broken(&mut out, boot);
    out.extend(boot.axis_notes.iter().cloned());
    out
}

fn rr3_notice_missing(out: &mut Vec<String>, boot: &crate::profile::Rr3ProfileBoot) {
    for (module, slot) in &boot.missing {
        out.push(format!(
            "拒绝启动 {module}：缺格 {slot}（装配单 bindings 无此格或探测不到，fail-closed 绝不带病起）"
        ));
    }
}

/// 缺角色点名（校验②：该格缺能力，修装配单 [pins] 后重启解除）。
fn rr3_notice_roles(out: &mut Vec<String>, boot: &crate::profile::Rr3ProfileBoot) {
    for (slot, role) in &boot.role_missing {
        out.push(format!(
            "缺角色 {slot}：角色 {role} 无 [pins] 绑定（校验②——该格缺能力，修装配单 [pins] 后重启解除）"
        ));
    }
}

fn rr3_notice_broken(out: &mut Vec<String>, boot: &crate::profile::Rr3ProfileBoot) {
    for (module, msg) in &boot.assemble_broken {
        out.push(format!(
            "装配缺项 {module}：{msg}（该模块在册即 Degraded，不致命——修数据后重启 rrd 解除）"
        ));
    }
}

/// rrd 自身日志落盘（§17 运维留痕）：`<socket>.log/rrd.log` append——与 per-unit 文件
/// 同目录同派生单点。常持句柄：每行一次写、累计超 2MiB 单代轮转（`log/sink.rs`）；
/// 启动回填把崩溃前的文件尾置回环头，`rr3.ctl.logs` 重启后仍取得到崩溃前的最后若干行。
/// 成功一行点名落盘路径（批759），失败点名降级——两种结局都在开机横幅可见。
/// 打不开 = 点名退纯内存，观测通道故障降级、不放大成可用性故障（supervisor stderr
/// 回退 inherit 同一条纪律）。调用位置钉死在独占 bind **之后**（批609：共享取证面
/// 只由取得端点所有权的实例写）与 [`rr3_boot_announce`] **之前**：--profile 路径此刻
/// 环容量已定格（回填行数按真容量收）；--manifest 调试路径按 512 兜底收。
pub(super) fn rr3_daemon_logs(cfg: &RrdConfig) {
    match crate::rr3_log_sink_set(&cfg.socket) {
        // 成功点名落盘路径（批759）：崩溃取证面在哪，开机一行即见，不必先连
        // ctl.status 才知道（巢式路径由 sink 单点返回，调用方不拼第二份）。
        Ok(path) => rr3_log(&format!(
            "rrd 日志落盘: {}（2MiB 单代轮转；重启回填环）",
            path.display()
        )),
        Err(e) => rr3_log(&format!(
            "rrd 日志落盘不可用: {e} —— 运维留痕退纯内存（rr3.ctl.logs 仅本次启动的环）"
        )),
    }
    crate::rr3_log_backfill();
}

/// 独占绑定 + 访问控制放行（chmod 0o660/chgrp 属主组，尽力而为不拒启）。
/// 成功不在这里播报：监听行归 [`rr3_boot_announce`]，落盘通道开启后再打（批609）——
/// 次序即"取所有权 → 开共享取证面 → 播报"，被拒的第二实例一行都不进活实例日志。
pub(super) fn rr3_daemon_bind(cfg: &RrdConfig) -> Result<Rr3UdsListener, String> {
    let listener = Rr3UdsListener::rr3_bind_exclusive(&cfg.socket)
        .map_err(|e| format!("绑定 {} 失败: {e}", cfg.socket.display()))?;
    super::ctl::rr3_socket_acl_grant(&cfg.socket);
    Ok(listener)
}

/// 运维计数持久化：启动加载全表 → boots 自增 → 立即回写；无数据分区 = 内存账
pub(super) fn rr3_daemon_counters(shared: &Arc<Mutex<RrdRegistry>>) -> Option<PathBuf> {
    let counters_path = crate::counters::rr3_counters_path();
    match &counters_path {
        Some(path) => {
            let (mut table, note) = crate::counters::rr3_counters_load(path);
            if let Some(n) = note {
                // 批775：note 现在也覆盖"部分键被跳过"（表非空），旧文案"按空表起账"
                // 在那个分支上就是假话。
                rr3_log(&format!("counters 启动加载异常（其余照常起账）: {n}"));
            }
            crate::counters::rr3_ctr_boot_bump(&mut table);
            rr3_lock(shared).rr3_reg_ctr_replace(table.clone());
            // 键数封面（可定位）：正常六模块远低于上界；逼近/超界说明历史异常键
            // 或故障模块换键，启动一行即见，不必等首拍心跳的拒键日志。
            let cap = crate::registry::RR3_CTR_KEY_CAP;
            if table.len() > cap {
                rr3_log(&format!(
                    "counters 启动加载 {} 键，已超上界 {cap}：新键将被拒（查历史异常键）",
                    table.len()
                ));
            } else {
                rr3_log(&format!(
                    "counters 启动加载 {} 键（上界 {cap}）",
                    table.len()
                ));
            }
            match crate::counters::rr3_counters_store(path, &table) {
                Ok(()) => rr3_log(&format!(
                    "counters 持久化已启用: {}（boots 自增已回写）",
                    path.display()
                )),
                Err(e) => rr3_log(&format!("counters 回写失败（心跳拍会自然重试）: {e}")),
            }
        }
        None => rr3_log(
            "counters 不持久化（无 RR3_DATA_DIR 且非 linux 缺省面）: 计数仅内存账，断电不保",
        ),
    }
    counters_path
}

/// 计数持久化装配（R26 批W3）：路径判定 → 启动加载 → 合并写闸门 → 异步落盘线程 →
/// SIGTERM/SIGINT 强制 flush。env 只在启动解析一次，闸门全连接共享一份——每连接
/// 各持一份等于把窗口放大 N 连接倍；未启用持久化 = 落盘线程 None，闸门照建
/// （协议面不因存储缺席而分叉）。
pub(super) fn rr3_ctr_wire(
    shared: &Arc<Mutex<RrdRegistry>>,
    t0: Instant,
) -> (
    Option<std::sync::mpsc::SyncSender<()>>,
    Arc<Mutex<crate::counters::Rr3CountersGate>>,
) {
    let counters_path = rr3_daemon_counters(shared);
    let counters_gate = Arc::new(Mutex::new(crate::counters::Rr3CountersGate::rr3_new(
        crate::counters::rr3_flush_ms(),
        crate::counters::rr3_flush_max(),
    )));
    // 落盘执行面单线程（快照 + fsync + 回执 gate），心跳 reader 只投非阻塞信号；
    // 线程起不来也回 None 并点名（不回落同步写）。
    let ctr_store = counters_path.clone().and_then(|p| {
        crate::counters::rr3_ctr_store_spawn(shared.clone(), counters_gate.clone(), p, t0)
    });
    // 合并写窗口内未落盘的尾部计数靠关停路径兜底，缺了它 R26 的"最多丢 M 秒"
    // 只在断电时成立、正常关停会白丢。
    super::ctl::rr3_flush_on_term(shared.clone(), counters_path);
    (ctr_store, counters_gate)
}

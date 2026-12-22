// SPDX-License-Identifier: Apache-2.0
//! 装配链与启动摘要：boot 产物构造、后端/降级点名。运行期设施（日志落盘、
//! 独占绑定、计数持久化）在 [`super::runtime`]（批894 按职责拆出）。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::cli::RrdConfig;
use crate::rr3_log;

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
    let boot = rr3_boot_try(profile, &slots, &roles, &devices, &wiring, &platform)?;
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

/// 装载失败自动回滚：首次装载失败且 `<装配单>.bak` 在册时原子恢复旧档并重试一次。
fn rr3_boot_try(
    profile: &Path,
    slots: &Path,
    roles: &Path,
    devices: &Path,
    wiring: &Path,
    platform: &Path,
) -> Result<crate::profile::Rr3ProfileBoot, String> {
    let first = crate::profile::rr3_boot_inputs(profile, slots, roles, devices, wiring, platform);
    if first.is_ok() {
        return first;
    }
    let err = first.err().unwrap_or_default();
    rr3_boot_rollback(profile, &err, || {
        crate::profile::rr3_boot_inputs(profile, slots, roles, devices, wiring, platform)
    })
}

/// 旧档备份恢复 + 重试：备份缺失如实回原错，恢复失败点名，重试失败带因上抛。
fn rr3_boot_rollback<T>(
    profile: &Path,
    err: &str,
    retry: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let bak = PathBuf::from(format!("{}.bak", profile.display()));
    let Ok(old) = crate::read::rr3_text_read(&bak, crate::read::RR3_TEXT_FILE_MAX) else {
        return Err(format!("{err}（无旧档备份可回滚: {}）", bak.display()));
    };
    rr3_boot_restore(profile, old.as_bytes())?;
    crate::rr3_log(&format!(
        "启动回滚：{} 装载失败（{err}），已恢复旧档备份 {} 并重试",
        profile.display(),
        bak.display()
    ));
    retry().map_err(|e| format!("启动回滚后仍装载失败: {e}"))
}

/// 旧档备份原子写回装配单（独占临时档 + 机制单点原子换）。
fn rr3_boot_restore(profile: &Path, body: &[u8]) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.tmp-rollback", profile.display()));
    rr_ipc::rr3_stage_excl(&tmp, body, 0o600)
        .map_err(|e| format!("写回滚临时档 {} 失败: {e}", tmp.display()))?;
    rr_ipc::persist::rr3_atomic_store(profile, &tmp, body).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("旧档备份写回 {} 失败: {e}", profile.display())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_rollback_restore() {
        let dir = std::env::temp_dir().join(format!("rr3-boot-rb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let profile = dir.join("test.toml");
        std::fs::write(&profile, "bad =").unwrap();
        std::fs::write(dir.join("test.toml.bak"), "good = 1\n").unwrap();
        let out: Result<&str, String> = rr3_boot_rollback(&profile, "坏档", || Ok("ok"));
        assert_eq!(out.expect("备份在册应回滚并重试"), "ok");
        assert_eq!(
            std::fs::read_to_string(&profile).unwrap(),
            "good = 1\n",
            "旧档备份须原子写回装配单"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

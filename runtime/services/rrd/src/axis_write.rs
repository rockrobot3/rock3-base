// SPDX-License-Identifier: Apache-2.0
//! 执行件档案写入面：标定档案（`rock3-hardware/machines/axis/<machine>-<instance>.toml`）的写入编排。
//!
//! 机制与策略分离：装载、校验、序列化、原子落盘全在 [`crate::axis`] 与
//! [`crate::profile`]；本模块只做写入策略——谁能写（档案外键 pin ∈ 装配单 `[[pins]]`
//! 的 pin_id 全集）、写到哪（形态名 = 装配单文件名 stem）、什么不许写（坏目标不覆盖；
//! 同 pin 异名副本不制造——副本会让 boot 链"恰一份合法才投影"拒注入）。
//!
//! 独立产线小工具而非 daemon 子命令：daemon CLI 是守护进程参数面，混进一次性写档案会
//! 让两种生命周期各说一套。本工具是 [`crate::axis::rr3_act_prof_store`] 的第一个接线
//! 位，面板动作面复用同一函数（落盘只许一份实现，第二条即红）。
//!
//! rtos 档今日无落点：`Rr3Store` 载体性质实测前 `calibrated` 只许运行期内存态，本工具只
//! 服务 host 档。标定纪律：只落盘人工流程产物、不驱动运动，拒动判据在
//! [`rr_hal_api::rr3_motion_allowed`]。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::axis::{rr3_act_prof_parse, rr3_act_profile_load, Rr3AxisFile};
// 落盘序随写盘面 unix 门（counters/axis 同径，批N9 件一补钉；run 的接线位同门）
#[cfg(unix)]
use crate::axis::rr3_act_prof_store;
#[cfg(unix)]
use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

/// 写入参数：`--profile` 装配单（pin_id 全集与形态名的唯一输入）＋
/// `--candidate` 候选档案（十四键平表全文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3AxisWriteArgs {
    /// 装配单路径（`<root>/profiles/<形态>.toml`）
    pub profile: PathBuf,
    /// 候选档案路径（完整十四键，装载判据全绿才落盘）
    pub candidate: PathBuf,
}

const USAGE: &str = "用法: axis_write --profile <装配单.toml> --candidate <候选档案.toml>\n说明: 执行件档案写入面（批N3 件四）——候选档案过装载全判据（十四键全键必填、类型域界、词表在册、行程自洽、pin 外键 ∈ 装配单 [[pins]]）后，原子落盘到 rock3-hardware/machines/axis/<machine>-<instance>.toml（tmp→fsync→rename 唯一写路径）。坏目标不覆盖；同 pin 异名副本拒写（boot 链恰一份合法才投影）。产线标定流程见 rock3-docs/process/dev/0.0.8/0.0.8版本真件装配与标定手册.md 件2b。";

/// 路径型开关取值：缺参数与疑似开关的值都拒（与 rrd cli 的
/// `need_path_value` 同一条口径——fail-open 的形状两处都不许有）。
fn need_path_value(flag: &str, args: &[String], i: usize) -> Result<PathBuf, String> {
    let Some(raw) = args.get(i + 1) else {
        return Err(format!("{flag} 缺参数\n{USAGE}"));
    };
    if raw.starts_with('-') {
        return Err(format!(
            "{flag} 缺参数：收到疑似开关的 {raw}（路径值不得以 - 开头）\n{USAGE}"
        ));
    }
    Ok(PathBuf::from(raw))
}

/// 解析写入参数。未知开关 / 缺参数 / `-` 开头路径一律报错不回落（fail-closed）。
pub fn rr3_axis_write_parse(args: &[String]) -> Result<Rr3AxisWriteArgs, String> {
    let mut profile: Option<PathBuf> = None;
    let mut candidate: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        i = rr3_aw_arg(args, i, &mut profile, &mut candidate)?;
    }
    let Some(profile) = profile else {
        return Err(format!("--profile 缺失\n{USAGE}"));
    };
    let Some(candidate) = candidate else {
        return Err(format!("--candidate 缺失\n{USAGE}"));
    };
    Ok(Rr3AxisWriteArgs { profile, candidate })
}

/// 单个参数位分派，返回下一个待解析下标：未知开关 / 缺参数 / `-` 开头值即拒。
fn rr3_aw_arg(
    args: &[String],
    i: usize,
    profile: &mut Option<PathBuf>,
    candidate: &mut Option<PathBuf>,
) -> Result<usize, String> {
    let flag = args[i].as_str();
    if flag == "--profile" {
        *profile = Some(need_path_value("--profile", args, i)?);
        return Ok(i + 2);
    }
    if flag == "--candidate" {
        *candidate = Some(need_path_value("--candidate", args, i)?);
        return Ok(i + 2);
    }
    if ["-h", "--help"].contains(&flag) {
        return Err(USAGE.to_string());
    }
    Err(format!("未知选项 {flag}\n{USAGE}"))
}

/// 写入编排（策略全在本函数，逐条显式）：装配单装载 → 候选全判据 → 拒绝面
/// （坏目标不覆盖 / 同 pin 异名副本不制造）→ 原子落盘。成功回显写入路径与
/// 档案要点；失败逐条点名，**不落任何字节**。随落盘序 unix 门（批N9 件一
/// 补钉）——解析面 [`rr3_axis_write_parse`] 跨平台照常在册。
#[cfg(unix)]
pub fn rr3_axis_write_run(cfg: &Rr3AxisWriteArgs) -> Result<String, String> {
    let (pin_ids, axis_dir, machine) = rr3_aw_layout(cfg)?;
    let (file, target) = rr3_aw_candidate(cfg, &pin_ids, &axis_dir, &machine)?;
    rr3_aw_existing(&target, &file, &pin_ids)?;
    rr3_aw_duplicates(&axis_dir, &machine, &target, &file, &pin_ids)?;
    rr3_aw_store(&axis_dir, &target, &file)
}

/// 装配单装载与落位：pin_id 全集来自 [[pins]]，axis/ 由接线布局推导，机型 stem
/// 取自接线档文件名（`rock3-hardware/machines/<machine>.toml` → `<machine>`）。
/// 写入面只吃装载域，不做 boot 的十条校验（整机合法性归 boot 正门）。
#[cfg(unix)]
fn rr3_aw_layout(cfg: &Rr3AxisWriteArgs) -> Result<(BTreeSet<String>, PathBuf, String), String> {
    let profile = rr3_aw_profile(cfg)?;
    let pin_ids: BTreeSet<String> = profile.pins.iter().map(|p| p.rr3_pin_id()).collect();
    let wiring_path = crate::wiring::rr3_wiring_path(&cfg.profile)?;
    let axis_dir = wiring_path.with_file_name("axis");
    rr3_aw_dir_chk(&axis_dir)?;
    let Some(machine) = wiring_path
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(format!(
            "接线档 {} 无机型文件名，无法定位轴档案",
            wiring_path.display()
        ));
    };
    Ok((pin_ids, axis_dir, machine.to_string()))
}

/// 轴档案目录形制门：已存在须为真目录且非符号链接（不跟链把档案写进目标目录）。
fn rr3_aw_dir_chk(dir: &Path) -> Result<(), String> {
    let Ok(md) = std::fs::symlink_metadata(dir) else {
        return Ok(());
    };
    let ft = md.file_type();
    if ft.is_symlink() {
        return Err(format!(
            "轴档案目录 {} 是符号链接（拒绝跟随）",
            dir.display()
        ));
    }
    ft.is_dir()
        .then_some(())
        .ok_or_else(|| format!("轴档案路径 {} 不是目录", dir.display()))
}

/// 装配单读入并解析（路径绝对化后读文本）。
#[cfg(unix)]
fn rr3_aw_profile(cfg: &Rr3AxisWriteArgs) -> Result<crate::profile::Rr3Profile, String> {
    let profile_abs = crate::profile::rr3_profile_abs(&cfg.profile)?;
    let profile_text = rr3_text_read(&profile_abs, RR3_TEXT_FILE_MAX)
        .map_err(|e| format!("读不到装配单 {}: {e}", profile_abs.display()))?;
    crate::profile::rr3_profile_parse(&profile_text).map_err(|errs| {
        format!(
            "装配单 {} 形状不合: {}",
            profile_abs.display(),
            errs.join("; ")
        )
    })
}

/// 候选档案全判据 + 落位文件名（pin 末段 instance；非两段式拒猜）
#[cfg(unix)]
fn rr3_aw_candidate(
    cfg: &Rr3AxisWriteArgs,
    pin_ids: &BTreeSet<String>,
    axis_dir: &Path,
    machine: &str,
) -> Result<(Rr3AxisFile, PathBuf), String> {
    let candidate_path = crate::profile::rr3_profile_abs(&cfg.candidate)?;
    let candidate_text = rr3_text_read(&candidate_path, RR3_TEXT_FILE_MAX)
        .map_err(|e| format!("读不到候选档案 {}: {e}", candidate_path.display()))?;
    let file = rr3_act_prof_parse(
        &candidate_text,
        &candidate_path.display().to_string(),
        pin_ids,
    )
    .map_err(|errs| errs.join("; "))?;
    let Some(instance) = file
        .pin
        .rsplit('.')
        .next()
        .filter(|seg| !seg.is_empty() & (*seg != file.pin))
    else {
        return Err(format!(
            "候选 pin = {:?} 不是 role.instance 两段式（act.axis.pwm.pan 形），拒绝猜测落位",
            file.pin
        ));
    };
    let target = axis_dir.join(format!("{machine}-{instance}.toml"));
    Ok((file, target))
}

/// 拒绝面 a：不在场 = 无旧档可保护；坏档/读不出不覆盖；同档异 pin 拒覆盖（pin
/// 才是档案身份键）。**不以 `exists()` 先判**：判与读之间档会被移除（运维并发、
/// 外部清理），那样"装载回 None"只能落进 panic——写面拒面不许用 panic 表达
/// 文件系统事实，daemon 写口线程 panic 会断连接、丢应答。装载三态即三分支本身。
#[cfg(unix)]
fn rr3_aw_existing(
    target: &Path,
    file: &Rr3AxisFile,
    pin_ids: &BTreeSet<String>,
) -> Result<(), String> {
    match rr3_act_profile_load(target, pin_ids) {
        Ok(Some(existing)) if existing.pin != file.pin => Err(format!(
            "目标 {} 已存在且 pin = {:?}（候选 {:?}）——instance 落位与档案身份冲突，拒绝覆盖",
            target.display(),
            existing.pin,
            file.pin
        )),
        Ok(_) => Ok(()),
        Err(errs) => Err(format!(
            "目标 {} 已存在且装载红（{}）——坏档案不许覆盖，先修或手工移除后再写",
            target.display(),
            errs.join("; ")
        )),
    }
}

/// 目录项与目标同 pin：跳过目标本身、非 toml 与别机档案，命中同 pin 返回点名原因。
fn rr3_aw_same_pin(
    p: &Path,
    machine: &str,
    target: &Path,
    file: &Rr3AxisFile,
    pin_ids: &BTreeSet<String>,
) -> Option<String> {
    if rr3_aw_peer_skip(p, machine, target) {
        return None;
    }
    rr3_aw_pin_hit(p, target, file, pin_ids)
}

/// 装载一份目录项：与候选同 pin 即交出拒写原因（坏档/异 pin 不越权判）。
fn rr3_aw_pin_hit(
    p: &Path,
    target: &Path,
    file: &Rr3AxisFile,
    pin_ids: &BTreeSet<String>,
) -> Option<String> {
    match rr3_act_profile_load(p, pin_ids) {
        Ok(Some(other)) if other.pin == file.pin => Some(rr3_aw_dup_msg(p, target, file)),
        _ => None,
    }
}

/// 目录项过滤：目标本身、非 `.toml`、别机前缀档案都不是本机副本候选。
fn rr3_aw_peer_skip(p: &Path, machine: &str, target: &Path) -> bool {
    if (p == target) | (p.extension().and_then(|x| x.to_str()) != Some("toml")) {
        return true;
    }
    let prefix = format!("{machine}-");
    p.file_stem()
        .and_then(|x| x.to_str())
        .is_none_or(|stem| !stem.starts_with(&prefix))
}

/// 同 pin 异名副本的拒写文案（点名副本、pin 与候选目标）。
fn rr3_aw_dup_msg(p: &Path, target: &Path, file: &Rr3AxisFile) -> String {
    format!(
        "axis/ 下已有 {} 装同一 pin {:?}（候选目标 {}）——同 pin 两份合法档会让 boot 链拒注入（恰一份才投影），先清理副本",
        p.display(),
        file.pin,
        target.display()
    )
}

/// 拒绝面 b：同 pin 异名副本不制造（boot 链恰一份合法才投影；装载红散件不越权判）。
/// 目录不存在 = 尚无副本；目录读不到 / 条目读失败 = 无法核副本，fail-closed 拒写
/// （此前 `read_dir().ok()?` 与 `flatten()` 静默当无副本，会在不可读目录上绕开本门）。
#[cfg(unix)]
fn rr3_aw_duplicates(
    axis_dir: &Path,
    machine: &str,
    target: &Path,
    file: &Rr3AxisFile,
    pin_ids: &BTreeSet<String>,
) -> Result<(), String> {
    if !axis_dir.exists() {
        return Ok(());
    }
    let entries = std::fs::read_dir(axis_dir).map_err(|e| rr3_aw_dir_err(axis_dir, &e))?;
    for entry in entries {
        let entry = entry.map_err(|e| rr3_aw_dir_err(axis_dir, &e))?;
        if let Some(msg) = rr3_aw_same_pin(&entry.path(), machine, target, file, pin_ids) {
            return Err(msg);
        }
    }
    Ok(())
}

/// 轴档案目录读失败文案（副本门无法核，点名拒写与病灶路径）。
fn rr3_aw_dir_err(axis_dir: &Path, e: &std::io::Error) -> String {
    format!(
        "读轴档案目录 {} 失败（无法核同 pin 副本，拒写）: {e}",
        axis_dir.display()
    )
}

/// 原子落盘（tmp→fsync→rename 唯一写路径）并回显写入路径与档案要点
#[cfg(unix)]
fn rr3_aw_store(axis_dir: &Path, target: &Path, file: &Rr3AxisFile) -> Result<String, String> {
    std::fs::create_dir_all(axis_dir)
        .map_err(|e| format!("建档案目录 {} 失败: {e}", axis_dir.display()))?;
    rr3_act_prof_store(target, file).map_err(|e| format!("写入 {} 失败: {e}", target.display()))?;
    let p = &file.profile;
    Ok(format!(
        "已写入 {}\n  pin = {}  calibrated = {}  hard_stop = {}  source = {}\n  生效时点：rrd 下次 --profile boot 扫描 axis/ 时投影执行轴状态（恰一份合法才投影）",
        target.display(),
        file.pin,
        p.calibrated,
        p.hard_stop.rr3_hard_stop_name(),
        p.source.rr3_act_source_name(),
    ))
}

#[cfg(all(test, unix))]
mod tests;

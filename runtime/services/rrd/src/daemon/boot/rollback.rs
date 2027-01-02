// SPDX-License-Identifier: Apache-2.0
//! 启动装载尝试与旧档回滚（自 `boot.rs` 按职责拆出）：首次装载、旧档候选预核与
//! 原子恢复。回滚判据是"先证旧档可装载再换回"，失败与装配单无关时不换档。

use std::path::{Path, PathBuf};

/// 装载尝试（接线档定位 → 装载链全量）：首次尝试与旧档预核共用同一份闭包——
/// 定位也在内，装配单坏档（接线档按 machine 定位要读装配单）才会进回滚判据。
fn rr3_boot_attempt(
    profile: &Path,
    slots: &Path,
    roles: &Path,
    devices: &Path,
    platform: &Path,
    machine_override: Option<&str>,
) -> Result<(PathBuf, String, crate::profile::Rr3ProfileBoot), String> {
    let (wiring, machine) = crate::wiring::rr3_wiring_locate(profile, machine_override)?;
    let boot = crate::profile::rr3_boot_inputs(profile, slots, roles, devices, &wiring, platform)?;
    Ok((wiring, machine, boot))
}

/// 装载失败自动回滚：首次装载失败且 `<装配单>.bak` 在册、**旧档独立预核能过**时
/// 原子恢复旧档并采用其装载结果（判据见 [`rr3_boot_rollback`]）。
pub(crate) fn rr3_boot_try(
    profile: &Path,
    slots: &Path,
    roles: &Path,
    devices: &Path,
    platform: &Path,
    machine_override: Option<&str>,
) -> Result<(PathBuf, String, crate::profile::Rr3ProfileBoot), String> {
    let attempt = |p: &Path| rr3_boot_attempt(p, slots, roles, devices, platform, machine_override);
    match attempt(profile) {
        Ok(v) => Ok(v),
        Err(err) => rr3_boot_rollback(profile, &err, attempt),
    }
}

/// 旧档备份预核 + 原子恢复：当前档装载失败时，只有旧档（`<装配单>.bak`）在册且
/// **独立预核能过**才换回——预核把旧档内容落成同目录候选件（`*.tmp-rollback-check`）
/// 跑同一条装载链：失败若与装配单无关（契约册/接线档/平台表缺件），旧档同样起不来，
/// 此时绝不把好档换成旧档（原错原样上抛、当前档零改动）；预核通过才原子写回并采用
/// 其装载结果。备份缺失/符号链接照旧拒（回原错，不动装配单）。
pub(crate) fn rr3_boot_rollback<T>(
    profile: &Path,
    err: &str,
    retry: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let bak = PathBuf::from(format!("{}.bak", profile.display()));
    let old = rr3_boot_bak_read(&bak).map_err(|e| format!("{err}（{e}）"))?;
    let cand = PathBuf::from(format!("{}.tmp-rollback-check", profile.display()));
    rr_ipc::rr3_stage_excl(&cand, old.as_bytes(), 0o644)
        .map_err(|e| format!("{err}（旧档候选预核件落盘失败: {e}）"))?;
    let checked = retry(&cand);
    let _ = std::fs::remove_file(&cand);
    let boot = checked.map_err(|e| format!("{err}（旧档备份预核不过，不回滚: {e}）"))?;
    rr3_boot_restore(profile, old.as_bytes())?;
    crate::rr3_log(&format!(
        "启动回滚：{} 装载失败（{err}），旧档备份 {} 预核通过，已恢复旧档并采用其装载结果",
        profile.display(),
        bak.display()
    ));
    Ok(boot)
}

/// 旧档备份读入：符号链接点名拒（不跟链把任意文件当备份写回装配单），
/// 其余读失败（缺档/超界/坏编码）照旧折成"无旧档备份可回滚"。
fn rr3_boot_bak_read(bak: &Path) -> Result<String, String> {
    if std::fs::symlink_metadata(bak).is_ok_and(|md| md.file_type().is_symlink()) {
        return Err(format!("旧档备份 {} 是符号链接（拒绝跟随）", bak.display()));
    }
    crate::read::rr3_text_read(bak, crate::read::RR3_TEXT_FILE_MAX)
        .map_err(|_| format!("无旧档备份可回滚: {}", bak.display()))
}

/// 旧档备份原子写回装配单（独占临时档 + 机制单点原子换：独占建、写全、fsync、
/// 换名、清残留全在 rr3_atomic_store 一条写序里；预建再写会白写一遍并白 fsync 一次）。
fn rr3_boot_restore(profile: &Path, body: &[u8]) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.tmp-rollback", profile.display()));
    rr_ipc::persist::rr3_atomic_store(profile, &tmp, body)
        .map_err(|e| format!("旧档备份写回 {} 失败: {e}", profile.display()))
}

// SPDX-License-Identifier: Apache-2.0
//! 契约册装载器族：格位 / 角色 / 器件三册的装载与 fail-closed 门（空表门 +
//! 形状门），三册口径同构；装配单 / 接线档 / 平台事实表的装载留在父文件。

use std::path::{Path, PathBuf};

use rr_registry::{
    rr3_dev_parse, rr3_role_parse, rr3_slot_parse, Rr3DeviceTable, Rr3RoleTable, Rr3SlotTable,
};

use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

/// 格位契约装载 + 空表/形状门（查册真值 = rr-registry 那一册，与 CI 全集层同源）
pub(super) fn rr3_load_slots(path: &Path) -> Result<Rr3SlotTable, String> {
    let (abs, text) = rr3_boot_text(path, "格位契约")?;
    let table: Rr3SlotTable = rr3_slot_parse(&text);
    rr3_slots_gate(&abs, &table)?;
    Ok(table)
}

/// 格位契约的空表门与形状门（与 topics 装载同构：CI 全集层与运行期门两轴缺一即带病）。
fn rr3_slots_gate(abs: &Path, table: &Rr3SlotTable) -> Result<(), String> {
    if table.rr3_slot_is_empty() {
        return Err(format!(
            "格位契约 {} 解析后为空，拒绝启动（空格位表是契约事故）",
            abs.display()
        ));
    }
    rr3_slots_shape(abs, table)
}

/// 格位契约的形状门（空表门已在调用方）。
fn rr3_slots_shape(abs: &Path, table: &Rr3SlotTable) -> Result<(), String> {
    let errs = table.rr3_slot_check();
    if errs.is_empty() {
        return Ok(());
    }
    Err(format!(
        "格位契约 {} 形状不合，拒绝启动: {}",
        abs.display(),
        errs.join("; ")
    ))
}

/// 角色契约装载 + 空表/形状门（与格位契约同一 fail-closed 口径）
pub(super) fn rr3_load_roles(path: &Path) -> Result<Rr3RoleTable, String> {
    let (abs, text) = rr3_boot_text(path, "角色契约")?;
    let roles: Rr3RoleTable = rr3_role_parse(&text);
    rr3_roles_gate(&abs, &roles)?;
    Ok(roles)
}

/// 角色契约的空表门与形状门（与格位契约同一 fail-closed 口径）。
fn rr3_roles_gate(abs: &Path, roles: &Rr3RoleTable) -> Result<(), String> {
    if roles.rr3_role_is_empty() {
        return Err(format!(
            "角色契约 {} 解析后为空，拒绝启动（空角色表是契约事故）",
            abs.display()
        ));
    }
    rr3_roles_shape(abs, roles)
}

/// 角色契约的形状门（空表门已在调用方）。
fn rr3_roles_shape(abs: &Path, roles: &Rr3RoleTable) -> Result<(), String> {
    let errs = roles.rr3_role_check();
    if errs.is_empty() {
        return Ok(());
    }
    Err(format!(
        "角色契约 {} 形状不合，拒绝启动: {}",
        abs.display(),
        errs.join("; ")
    ))
}

/// 器件词表装载 + 空表/形状门（装载期只查 mate 外键闭合，不认型号能力，D10a）
pub(super) fn rr3_load_devices(path: &Path) -> Result<Rr3DeviceTable, String> {
    let (abs, text) = rr3_boot_text(path, "器件词表")?;
    let devices: Rr3DeviceTable = rr3_dev_parse(&text);
    rr3_devs_gate(&abs, &devices)?;
    Ok(devices)
}

/// 契约册装载前两步：绝对化 + 带帽读文本（失败同一句"读不到{what}"；批817
/// 起读面走 `crate::read`，接线/器件/格位/角色四册共用同一上界）。
pub(super) fn rr3_boot_text(path: &Path, what: &str) -> Result<(PathBuf, String), String> {
    let abs =
        std::fs::canonicalize(path).map_err(|e| format!("读不到{what} {}: {e}", path.display()))?;
    let text = rr3_text_read(&abs, RR3_TEXT_FILE_MAX)
        .map_err(|e| format!("读不到{what} {}: {e}", abs.display()))?;
    Ok((abs, text))
}

/// 器件词表的空表门与形状门（与格位/角色同一 fail-closed 口径）。
fn rr3_devs_gate(abs: &Path, devices: &Rr3DeviceTable) -> Result<(), String> {
    if devices.rr3_dev_is_empty() {
        return Err(format!(
            "器件词表 {} 解析后为空，拒绝启动（空器件表是契约事故）",
            abs.display()
        ));
    }
    rr3_devs_shape(abs, devices)
}

/// 器件词表的形状门（空表门已在调用方）。
fn rr3_devs_shape(abs: &Path, devices: &Rr3DeviceTable) -> Result<(), String> {
    let errs = devices.rr3_dev_check();
    if errs.is_empty() {
        return Ok(());
    }
    Err(format!(
        "器件词表 {} 形状不合，拒绝启动: {}",
        abs.display(),
        errs.join("; ")
    ))
}

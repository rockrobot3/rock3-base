// SPDX-License-Identifier: Apache-2.0
//! 槽位设备路径信任面（`upgrade_cmd` 子模块）：受控 dev_dir 前缀表（装配数据
//! 注入）与词法/符号链接逃逸校验；普通文件顶替只经显式测试旗标传给 rr-ota
//! （非生产构建才放行，生产面由 `rr3_slot_dev_at_test` 拒普通文件）。

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use rr_ota::slot;
use rr_ota::Rr3Slot;

use crate::args::{rr3_env_is_one, rr3_flag, rr3_opt_arg, rr3_use};

use super::rr3_up_deny;

/// 显式测试旗标（仅单元测试构建生效；生产面忽略）。
pub(super) const RR3_TEST_SLOT: &str = "--test-allow-regular-slot";

/// 显式测试旗标：仅单元测试构建或主机面冒烟（显式环境 `RR3_OTA_TEST_ALLOW_REGULAR=1`
/// 由部署侧/CI 注入，客户端经 ctl.ota 无法设置环境）且显式给出旗标时生效；
/// 生产缺省忽略（生产面拒任意普通文件槽位，双条件防止单面绕过）。
pub(super) fn rr3_up_test_flag(args: &[String], flag: &str) -> bool {
    rr3_flag(args, flag) && (cfg!(test) || rr3_env_is_one("RR3_OTA_TEST_ALLOW_REGULAR"))
}

/// 受控槽位设备目录表（装配数据注入；测试构建取临时目录）。
fn rr3_up_dev_trust() -> Vec<PathBuf> {
    #[cfg(test)]
    {
        vec![std::env::temp_dir()]
    }
    #[cfg(not(test))]
    {
        use crate::args::rr3_env_of;

        rr3_env_of(
            "RR3_OTA_TRUST_SLOT_DEV",
            std::env::var_os("RR3_OTA_TRUST_SLOT_DEV"),
        )
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            None
        })
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
    }
}

/// 槽位路径词法门：绝对路径、无 NUL、无 `..` 穿越分量。
fn rr3_up_lex(key: &str, raw: &str) -> Result<PathBuf, (String, ExitCode)> {
    let p = PathBuf::from(raw);
    let bad =
        raw.contains('\0') || !p.is_absolute() || p.components().any(|c| c == Component::ParentDir);
    if bad {
        return Err(rr3_use(format!(
            "{key} 路径 {raw} 非法（须绝对路径且不得含 .. 穿越分量）"
        )));
    }
    Ok(p)
}

/// 槽位路径解析：存在则 canonicalize；不存在则解析父目录后拼名。
fn rr3_up_resolve(p: &Path) -> Result<PathBuf, (String, ExitCode)> {
    if std::fs::symlink_metadata(p).is_ok() {
        return std::fs::canonicalize(p)
            .map_err(|e| rr3_up_deny(format!("路径 {} 解析失败：{e}", p.display())));
    }
    let parent = p
        .parent()
        .ok_or_else(|| rr3_up_deny(format!("路径 {} 缺父目录", p.display())))?;
    let name = p
        .file_name()
        .ok_or_else(|| rr3_up_deny(format!("路径 {} 缺文件名", p.display())))?;
    let base = std::fs::canonicalize(parent)
        .map_err(|e| rr3_up_deny(format!("路径 {} 父目录不可解析：{e}", p.display())))?;
    Ok(base.join(name))
}

/// 槽位路径前缀门：解析结果须落在受控 dev_dir 前缀表内。
fn rr3_up_prefix(key: &str, resolved: &Path, dirs: &[PathBuf]) -> Result<(), (String, ExitCode)> {
    if dirs.is_empty() {
        return Err(rr3_up_deny(format!(
            "{key} 受控目录表为空（装配数据未注入，fail-closed 拒）"
        )));
    }
    let ok = dirs
        .iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .any(|b| resolved.starts_with(b));
    if ok {
        return Ok(());
    }
    Err(rr3_up_deny(format!(
        "{key} 路径 {} 不在受控目录前缀表内（来源校验拒绝）",
        resolved.display()
    )))
}

/// 槽位路径完整校验：词法 → 解析符号链接 → 验受控前缀；返回解析后的真实路径
/// （调用方须按它打开设备——校验与打开同对象，防校验后链接重指向）。
pub(super) fn rr3_up_dev_chk(
    key: &str,
    raw: &str,
    dirs: &[PathBuf],
) -> Result<PathBuf, (String, ExitCode)> {
    let p = rr3_up_lex(key, raw)?;
    let resolved = rr3_up_resolve(&p)?;
    rr3_up_prefix(key, &resolved, dirs)?;
    Ok(resolved)
}

/// 槽位设备来源：`--slot-dev <路径>` 与 `--dev-dir <目录>` 二选一（不缺省）。
pub(super) fn rr3_up_dev(
    args: &[String],
    slot: Rr3Slot,
    allow_regular: bool,
) -> Result<slot::Rr3SlotDev, (String, ExitCode)> {
    let dev_path = rr3_opt_arg(args, "--slot-dev").map_err(rr3_use)?;
    let dev_dir = rr3_opt_arg(args, "--dev-dir").map_err(rr3_use)?;
    let dirs = rr3_up_dev_trust();
    match (&dev_path, &dev_dir) {
        (Some(p), None) => rr3_up_dev_chk("slot_dev", p, &dirs).and_then(|resolved| {
            slot::rr3_slot_dev_at_test(slot, &resolved, allow_regular).map_err(rr3_up_deny)
        }),
        (None, Some(d)) => rr3_up_dev_chk("dev_dir", d, &dirs).and_then(|resolved| {
            slot::rr3_slot_res_test(slot, &resolved, allow_regular).map_err(rr3_up_deny)
        }),
        _ => Err(rr3_use(
            "upgrade 的 --slot-dev 与 --dev-dir 必须二选一（显式设备路径，或按标签查目录）".into(),
        )),
    }
}

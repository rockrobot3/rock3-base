// SPDX-License-Identifier: Apache-2.0
//! 装载产物：manifest 路径、hal_bindings 注入文本与执行轴档案装载投影。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::profile::{rr3_axis_files_load, rr3_axis_state_text, rr3_bindings_text, Rr3Profile};

/// manifest 路径（模块名升序：BTreeMap 键序，确定性）
pub(crate) fn rr3_manifests(profile: &Rr3Profile, root: &Path) -> Vec<PathBuf> {
    profile
        .enabled_slots
        .keys()
        .map(|m| {
            crate::profile::rr3_layout_dir(root, "modules")
                .join(m)
                .join("module.toml")
        })
        .collect()
}

/// hal_bindings 注入文本：host 档派生视图 ∪ [hardware] 非引脚键（门 n 已保证
/// 物理键不双占，合并无覆盖歧义）；rtos/bare 档 derived 为空，[hardware] 原样。
pub(crate) fn rr3_hal_bindings(
    derived: BTreeMap<String, String>,
    hardware: &BTreeMap<String, String>,
) -> String {
    let mut merged = derived;
    for (k, v) in hardware {
        merged.insert(k.clone(), v.clone());
    }
    rr3_bindings_text(&merged)
}

/// 选轴读数裁决（单一读点）：未设/空白 → 缺省轴；非 UTF-8 → Err 点名（不静默落
/// 缺省 pan：错轴投影会把别轴行程注入本板执行器；Err 时调用方不投影、模块按
/// 保守缺省起跑）。
fn rr3_axis_wanted(raw: Option<std::ffi::OsString>) -> Result<String, String> {
    let Some(os) = raw else {
        return Ok(rr_hal_api::RR3_PERIPH_AXIS_DEFAULT.to_string());
    };
    let Some(s) = os.to_str() else {
        return Err(format!(
            "环境变量 {} 已设置但非 UTF-8（不投影执行轴状态，按保守缺省起跑）",
            rr_hal_api::RR3_PERIPH_AXIS_ENV
        ));
    };
    let v = s.trim();
    if v.is_empty() {
        Ok(rr_hal_api::RR3_PERIPH_AXIS_DEFAULT.to_string())
    } else {
        Ok(v.to_string())
    }
}

/// 执行轴装载与投影：目录 = 接线档同级共享 axis/（`rock3-hardware/machines/axis/`），
/// 机型 stem = 接线档文件名，装载只取 `<machine>-` 前缀档案；pin_ids = [[pin]] 全集。
/// 装载一次，清单同时进装配快照（面板出图要看见全部轴），投影只吃这份清单。
pub(crate) fn rr3_axis_load(
    wiring_abs: &Path,
    pin_ids: &BTreeSet<String>,
) -> (Vec<crate::axis::Rr3AxisFile>, String, Vec<String>) {
    let axis_dir = wiring_abs.with_file_name("axis");
    let machine = wiring_abs
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    let (axis_files, axis_notes) = rr3_axis_files_load(&axis_dir, machine, pin_ids);
    let mut axis_notes = axis_notes;
    let (axis_state, proj_notes) =
        rr3_axis_wanted(std::env::var_os(rr_hal_api::RR3_PERIPH_AXIS_ENV))
            .map(|want| rr3_axis_state_text(&axis_files, &want))
            .unwrap_or_else(|e| {
                eprintln!("{e}");
                axis_notes.push(e);
                (String::new(), Vec::new())
            });
    axis_notes.extend(proj_notes);
    (axis_files, axis_state, axis_notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_env_bad_named() {
        assert_eq!(
            rr3_axis_wanted(None).unwrap(),
            rr_hal_api::RR3_PERIPH_AXIS_DEFAULT
        );
        assert_eq!(rr3_axis_wanted(Some(" tilt ".into())).unwrap(), "tilt");
        assert_eq!(
            rr3_axis_wanted(Some("  ".into())).unwrap(),
            rr_hal_api::RR3_PERIPH_AXIS_DEFAULT
        );
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff]);
            let e = rr3_axis_wanted(Some(bad)).unwrap_err();
            assert!(
                e.contains(rr_hal_api::RR3_PERIPH_AXIS_ENV) && e.contains("非 UTF-8"),
                "{e}"
            );
        }
    }
}

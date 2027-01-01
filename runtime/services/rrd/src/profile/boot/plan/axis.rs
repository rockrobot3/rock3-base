// SPDX-License-Identifier: Apache-2.0
//! 轴档案目录装载：本机前缀扫描、排序确定性与坏件逐条点名。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 轴档案全量装载：扫 `axis_dir` 下本机 `*.toml`（升序 = 确定性），全部合法
/// 装载，返回 (合法档案件, 坏件逐条点名)。目录读不到同零份（无 axis 目录 =
/// 无档案）。
pub(crate) fn rr3_axis_files_load(
    axis_dir: &Path,
    machine: &str,
    pin_ids: &BTreeSet<String>,
) -> (Vec<crate::axis::Rr3AxisFile>, Vec<String>) {
    let mut notes = Vec::new();
    let files = rr3_axis_paths(axis_dir, machine, &mut notes);
    let mut found = Vec::new();
    for f in &files {
        rr3_axis_file_take(f, pin_ids, &mut found, &mut notes);
    }
    (found, notes)
}

fn rr3_axis_paths(axis_dir: &Path, machine: &str, notes: &mut Vec<String>) -> Vec<PathBuf> {
    let rd = std::fs::read_dir(axis_dir);
    let Ok(rd) = rd else {
        let err = rd.err();
        let why = err.as_ref().map(|e| e.to_string()).unwrap_or_default();
        let missing = err.is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        (!missing).then(|| {
            notes.push(format!(
                "读轴档案目录 {} 失败（不注入轴状态）: {why}",
                axis_dir.display()
            ))
        });
        return Vec::new();
    };
    let entries = rd.collect::<Result<Vec<_>, _>>();
    let Ok(entries) = entries else {
        let why = entries.err().map(|e| e.to_string()).unwrap_or_default();
        notes.push(format!(
            "读轴档案目录 {} 条目失败（不注入轴状态）: {why}",
            axis_dir.display()
        ));
        return Vec::new();
    };
    let prefix = format!("{machine}-");
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("toml"))
        .filter(|p| {
            p.file_stem()
                .and_then(|x| x.to_str())
                .is_some_and(|stem| stem.starts_with(&prefix))
        })
        .collect();
    files.sort();
    files
}

fn rr3_axis_file_take(
    f: &Path,
    pin_ids: &BTreeSet<String>,
    found: &mut Vec<crate::axis::Rr3AxisFile>,
    notes: &mut Vec<String>,
) {
    match crate::axis::rr3_act_profile_load(f, pin_ids) {
        Ok(Some(file)) => found.push(file),
        Ok(None) => {}
        Err(errs) => notes.extend(
            errs.into_iter()
                .map(|e| format!("轴档案 {} 坏形: {e}", f.display())),
        ),
    }
}

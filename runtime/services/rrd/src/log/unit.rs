// SPDX-License-Identifier: Apache-2.0
//! 单元日志尾读（S41-2）：`rr3.ctl.logs unit=<rr3-xxx>` 的落盘面，有界尾块 + 脱敏。
//!
//! 复用 rrd 回填的尾块读取与残行判据，只读 `<socket>.log/rr3-<unit>.log`；未定格
//! 落盘（`--manifest` 调试路径）如实拒，不造假数据。

use std::path::PathBuf;

use super::{rr3_backfill_lines, rr3_backfill_tail, sink};

fn rr3_unit_name_ok(unit: &str) -> bool {
    unit.strip_prefix("rr3-")
        .filter(|r| !r.is_empty())
        .is_some_and(|r| r.bytes().all(|b| b.is_ascii_lowercase()))
}

fn rr3_unit_path(unit: &str) -> Result<PathBuf, String> {
    if !rr3_unit_name_ok(unit) {
        return Err(format!("ctl.logs unit 须为 rr3-<小写字母>，收到 {unit}"));
    }
    let Some(sink) = sink::rr3_log_sink_path() else {
        return Err("ctl.logs unit 不可用：日志落盘未定格（仅装配路径）".into());
    };
    Ok(sink.with_file_name(format!("{unit}.log")))
}

/// 读单元日志尾部：prefix 过滤后取最后 `tail` 行（0 = 不限，受 64KB 尾块封顶）；
/// 输出逐行经统一脱敏（与 rrd 日志出口同规则）。
pub fn rr3_unit_log_read(unit: &str, prefix: &str, tail: usize) -> Result<Vec<String>, String> {
    let path = rr3_unit_path(unit)?;
    let Some((text, partial)) = rr3_backfill_tail(&path) else {
        return Err(format!(
            "读单元日志 {} 失败（缺失或不可读）",
            path.display()
        ));
    };
    let mut lines: Vec<String> = rr3_backfill_lines(&text, partial, usize::MAX)
        .into_iter()
        .rev()
        .collect();
    if !prefix.is_empty() {
        lines.retain(|line| line.contains(prefix));
    }
    let drop = if tail == 0 {
        0
    } else {
        lines.len().saturating_sub(tail)
    };
    lines.drain(..drop);
    Ok(lines
        .into_iter()
        .map(|line| rr_ipc::rr3_redact_secrets(&line))
        .collect())
}

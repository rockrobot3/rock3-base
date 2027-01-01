// SPDX-License-Identifier: Apache-2.0
//! 日志行形制（U25）：`ts level component=rrd boot=<id> <脱敏 msg>`。
//! ts 为 UTC ISO8601 秒级；boot_id 进程内恒定（每次启动重新生成，跨重启可区分）。

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) use rr_periph_proto::rr3_iso;

const RR3_COMPONENT: &str = "rrd";

fn rr3_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 进程启动标识（8 位十六进制）：由纳秒时间与 pid 混洗，仅用于日志关联。
pub(crate) fn rr3_boot_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mix = nanos ^ (u128::from(std::process::id()) << 32) ^ (nanos >> 43);
        format!("{:08x}", (mix as u32) ^ ((mix >> 32) as u32))
    })
}

/// 单行日志组装：`<ts> <LEVEL> component=rrd boot=<id> <脱敏 msg>`。
pub(crate) fn rr3_line(level: &str, msg: &str) -> String {
    rr_periph_proto::rr3_log_line(
        &rr3_iso(rr3_now()),
        level,
        RR3_COMPONENT,
        rr3_boot_id(),
        msg,
    )
}

#[cfg(test)]
mod tests;

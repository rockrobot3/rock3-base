// SPDX-License-Identifier: Apache-2.0
//! 日志行形制（U25）：`ts level component=rrd boot=<id> <脱敏 msg>`。
//! ts 为 UTC ISO8601 秒级；boot_id 进程内恒定（每次启动重新生成，跨重启可区分）。

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const RR3_COMPONENT: &str = "rrd";

fn rr3_ymd(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 秒级 epoch → `YYYY-MM-DDTHH:MM:SSZ`（UTC，纯整数换算，零依赖）。
pub(crate) fn rr3_iso(secs: u64) -> String {
    let (y, m, d) = rr3_ymd(secs / 86_400);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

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
    let clean = rr_ipc::rr3_redact_secrets(msg);
    format!(
        "{} {level} component={RR3_COMPONENT} boot={} {clean}",
        rr3_iso(rr3_now()),
        rr3_boot_id()
    )
}

#[cfg(test)]
mod tests;

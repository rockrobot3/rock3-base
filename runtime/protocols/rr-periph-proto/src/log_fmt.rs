// SPDX-License-Identifier: Apache-2.0
//! 统一日志行契约（U25）：`<ts> <LEVEL> component=<c> boot=<id> [tags] <脱敏 msg>`。
//!
//! host（UTC ISO ts）与 ESP（uptime ts）共用本件组装与脱敏；级别过滤规则同源，
//! 各端 facade 只提供时钟/靴号/输出通道，不在各端另抄行形制或脱敏逻辑。

pub const RR3_LEVELS: [&str; 4] = ["ERROR", "WARN", "INFO", "DEBUG"];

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
pub fn rr3_iso(secs: u64) -> String {
    let (y, m, d) = rr3_ymd(secs / 86_400);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

/// 基本行形制；消息先经统一脱敏再拼行。
pub fn rr3_log_line(ts: &str, level: &str, component: &str, boot: &str, msg: &str) -> String {
    let clean = rr_ipc::rr3_redact_secrets(msg);
    format!("{ts} {level} component={component} boot={boot} {clean}")
}

/// 单字段令牌清洗：去首尾空白、脱敏密钥、空白/控制字符折 `_`（防换行/伪造键值注入）。
fn rr3_kv_token(v: &str) -> String {
    let clean = rr_ipc::rr3_redact_secrets(v.trim());
    clean
        .chars()
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// 带可选 `unit`/`trace` 标签的行形制（无标签时与 `rr3_log_line` 等价）。
/// 标签键与值同过脱敏/清洗，避免把密钥或换行经标签带进日志。
pub fn rr3_log_tags(
    ts: &str,
    level: &str,
    component: &str,
    boot: &str,
    tags: &[(&str, &str)],
    msg: &str,
) -> String {
    let clean = rr_ipc::rr3_redact_secrets(msg);
    let mut out = format!("{ts} {level} component={component} boot={boot}");
    for (k, v) in tags {
        let key = rr3_kv_token(k);
        if key.is_empty() {
            continue;
        }
        out.push_str(&format!(" {key}={}", rr3_kv_token(v)));
    }
    out.push(' ');
    out.push_str(&clean);
    out
}

/// 失败卡点字段串：`scope=<范围> stage=<阶段> code=<业务码>`，供宿主/Rust 失败日志定位。
pub fn rr3_fail_fields(scope: &str, stage: &str, code: i32) -> String {
    format!(
        "scope={} stage={} code={code}",
        rr3_kv_token(scope),
        rr3_kv_token(stage)
    )
}

/// 级别过滤：消息级别不低于门槛才输出（未知级别按 INFO 处理）。
pub fn rr3_level_ok(min: &str, level: &str) -> bool {
    fn rank(v: &str) -> usize {
        RR3_LEVELS
            .iter()
            .position(|x| x.eq_ignore_ascii_case(v))
            .unwrap_or(2)
    }
    rank(level) <= rank(min)
}

/// 过滤规则配置（可选 env 只由 facade 读取，纯判定留在本件）。
pub fn rr3_level_min(raw: Option<&str>) -> &'static str {
    let v = raw.unwrap_or("INFO");
    RR3_LEVELS
        .iter()
        .copied()
        .find(|x| x.eq_ignore_ascii_case(v))
        .unwrap_or("INFO")
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
// 日志契约单测：UTC 换算、行形制与脱敏、可选标签、级别过滤。

use super::{rr3_iso, rr3_level_min, rr3_level_ok, rr3_log_line, rr3_log_tags};

#[test]
fn iso_cases() {
    assert_eq!(rr3_iso(0), "1970-01-01T00:00:00Z");
    assert_eq!(rr3_iso(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(rr3_iso(951_782_400), "2000-02-29T00:00:00Z");
}

#[test]
fn line_redacts_and_shapes() {
    let line = rr3_log_line(
        "2027-01-01T00:00:00Z",
        "INFO",
        "periph",
        "deadbeef",
        "key=sk-probe-99887766 token=abc ok",
    );
    assert!(line.starts_with("2027-01-01T00:00:00Z INFO component=periph boot=deadbeef "));
    assert!(!line.contains("sk-probe-99887766"), "{line}");
    assert!(!line.contains("token=abc"), "{line}");
    assert!(line.ends_with(" ok"), "{line}");
}

#[test]
fn tags_are_optional_fields() {
    let line = rr3_log_tags(
        "+1.250s",
        "WARN",
        "dialog",
        "0011aabb",
        &[("unit", "turn-3"), ("trace", "t9")],
        "slow",
    );
    assert_eq!(
        line,
        "+1.250s WARN component=dialog boot=0011aabb unit=turn-3 trace=t9 slow"
    );
}

#[test]
fn level_filter_contract() {
    assert!(rr3_level_ok("INFO", "ERROR"));
    assert!(rr3_level_ok("INFO", "INFO"));
    assert!(!rr3_level_ok("INFO", "DEBUG"));
    assert!(!rr3_level_ok("WARN", "INFO"));
    assert_eq!(rr3_level_min(Some("debug")), "DEBUG");
    assert_eq!(rr3_level_min(Some("bogus")), "INFO");
    assert_eq!(rr3_level_min(None), "INFO");
}

#[test]
fn long_message_kept_redacted() {
    let long = format!("prefix token=abc {} tail", "x".repeat(600));
    let line = rr3_log_line("+0.000s", "INFO", "periph", "deadbeef", &long);
    assert!(line.starts_with("+0.000s INFO component=periph boot=deadbeef "));
    assert!(line.ends_with(" tail"), "长消息不得丢弃尾部: {line}");
    assert!(line.len() > 600);
    assert!(!line.contains("token=abc"), "长消息仍须脱敏");
}

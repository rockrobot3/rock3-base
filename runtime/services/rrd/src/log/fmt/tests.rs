// SPDX-License-Identifier: Apache-2.0
// 日志行形制单测：UTC 换算边界、三字段定位与密钥脱敏、boot_id 进程内稳定。

use super::{rr3_boot_id, rr3_iso, rr3_line};

#[test]
fn iso_epoch() {
    assert_eq!(rr3_iso(0), "1970-01-01T00:00:00Z");
}

#[test]
fn iso_known() {
    assert_eq!(rr3_iso(1_700_000_000), "2023-11-14T22:13:20Z");
}

#[test]
fn iso_leap() {
    assert_eq!(rr3_iso(951_782_400), "2000-02-29T00:00:00Z");
}

#[test]
fn line_shape() {
    let line = rr3_line("INFO", "装配单已加载 key=sk-probe-99887766");
    assert!(line.contains(" INFO component=rrd boot="), "{line}");
    let (ts, rest) = line.split_once(' ').expect("ts 后须有字段");
    assert!(ts.ends_with('Z'), "{line}");
    let (lvl, rest) = rest.split_once(' ').expect("level 后须有字段");
    assert_eq!(lvl, "INFO", "{line}");
    let (ctx, rest) = rest.split_once(' ').expect("component 后须有字段");
    assert_eq!(ctx, "component=rrd", "{line}");
    let (boot, msg) = rest.split_once(' ').expect("boot 后须有消息");
    assert!(boot.starts_with("boot="), "{line}");
    assert!(msg.starts_with("装配单已加载"), "{line}");
    assert!(!line.contains("sk-probe-99887766"), "密钥须脱敏: {line}");
}

#[test]
fn boot_id_stable() {
    let a = rr3_boot_id();
    let b = rr3_boot_id();
    assert_eq!(a, b);
    assert_eq!(a.len(), 8);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
}

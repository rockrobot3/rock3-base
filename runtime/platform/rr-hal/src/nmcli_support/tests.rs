// SPDX-License-Identifier: Apache-2.0
//! nmcli 子进程承载机制层单测（自 `nmcli_support.rs` 按职责拆出，守 400 行管理档）。

use super::*;

/// 超时/非零错误里的 argv 必须脱敏：ssid 与非凭据值保留，psk 值打码。
#[test]
fn redact_wifi_psk() {
    let args = [
        "con",
        "modify",
        "rr3-provision",
        "802-11-wireless.ssid",
        "Home",
        "802-11-wireless-security.psk",
        "s3cret",
        "802-11-wireless-security.key-mgmt",
        "wpa-psk",
    ];
    let s = rr3_nm_redact(&args);
    assert!(s.contains("Home"), "ssid 保留: {s}");
    assert!(s.contains("wpa-psk"), "非凭据值保留: {s}");
    assert!(!s.contains("s3cret"), "口令不得出现: {s}");
    assert!(s.contains("***"), "凭据位必须打码: {s}");
    let eq = rr3_nm_redact(&["con", "modify", "x", "802-11-wireless-security.psk=s3cret"]);
    assert!(
        !eq.contains("s3cret") && eq.contains("802-11-wireless-security.psk=***"),
        "等号形式同样脱敏: {eq}"
    );
    // 字段清单含逗号不是凭据键：不得把下一项 `con` 误打码
    let fields = rr3_nm_redact(&[
        "-s",
        "-t",
        "-f",
        "802-11-wireless.ssid,802-11-wireless-security.psk",
        "con",
        "show",
    ]);
    assert!(
        fields.contains(" con show"),
        "字段清单不触发下一项打码: {fields}"
    );
}

/// 读帽：源源不断的输入也只收到 1MiB（deadline 管时间，帽管字节量）。
#[test]
fn read_stops_byte_cap() {
    let mut src = std::io::repeat(b'x').take((RR3_NM_OUT_CAP as u64) * 4);
    let out = capped_loop(&mut src, Instant::now() + Duration::from_secs(5));
    assert_eq!(out.len(), RR3_NM_OUT_CAP, "超帽即截断");
}

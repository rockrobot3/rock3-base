// SPDX-License-Identifier: Apache-2.0
//! 桥面连接盒状态面单测（不触串口）：失败计数/留痕节流/成功清零，构造与
//! 等价状态机可独立验证。

use std::path::PathBuf;

use super::*;

#[test]
fn bad_counts_and_ok_resets() {
    let mut c = Rr3BridgeConn::rr3_bridge_conn_new(PathBuf::from("/dev/null"), 115200);
    assert_eq!(c.fails, 0);
    c.rr3_bad("门一失败");
    assert_eq!(c.fails, 1, "首败必打并计数");
    c.rr3_bad("门二失败");
    assert_eq!(c.fails, 2);
    for i in 0..8 {
        c.rr3_bad(format!("连续失败 {i}"));
    }
    assert_eq!(c.fails, 10);
    c.rr3_ok();
    assert_eq!(c.fails, 0, "全链成功清零");
    c.rr3_ok();
    assert_eq!(c.fails, 0, "无失败时成功不重复打恢复行");
}

#[test]
fn fail_log_throttle_contract() {
    assert!(crate::esp32_uart::rr3_bridge_log_due(1));
    assert!(!crate::esp32_uart::rr3_bridge_log_due(2));
    let every = crate::esp32_uart::RR3_BRIDGE_LOG_EVERY;
    assert!(crate::esp32_uart::rr3_bridge_log_due(every));
    assert!(!crate::esp32_uart::rr3_bridge_log_due(every + 1));
}

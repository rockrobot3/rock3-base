// SPDX-License-Identifier: Apache-2.0
//! 索引模式参数互斥与成对门单测。

use super::*;

/// 索引模式与显式模式互斥且 --index-url/--channel 成对。
#[test]
fn index_mode_exclusive() {
    let legacy = v(&["--url", "https://a", "--version", "0.0.1"]);
    assert!(!rr3_index_mode(&legacy).unwrap());
    let idx = v(&["--index-url", "http://a/i", "--channel", "stable"]);
    assert!(rr3_index_mode(&idx).unwrap());
    let mixed = v(&["--index-url", "x", "--channel", "stable", "--url", "y"]);
    let (msg, code) = rr3_index_mode(&mixed).unwrap_err();
    assert_eq!(code, ExitCode::from(2));
    assert!(msg.contains("互斥"), "{msg}");
    let partial = v(&["--index-url", "x"]);
    let (msg, code) = rr3_index_mode(&partial).unwrap_err();
    assert_eq!(code, ExitCode::from(2));
    assert!(msg.contains("成对"), "{msg}");
}

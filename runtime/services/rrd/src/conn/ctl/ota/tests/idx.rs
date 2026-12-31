// SPDX-License-Identifier: Apache-2.0
//! 索引模式参数面单测（`ctl.ota` 的 `--index-url/--channel` 分支）。

use super::super::*;
use super::TrustFix;

/// 索引模式：白名单收 index_url/channel；与 url/version 互斥、通道词表门、禁降级开关。
#[test]
fn ota_index_mode_gate() {
    let f = TrustFix::new("idx");
    let mut idx = f.base();
    for k in ["url", "version"] {
        idx.as_object_mut().unwrap().remove(k);
    }
    idx["index_url"] = json!("https://example.test/rr3-index-stable.txt");
    idx["channel"] = json!("stable");
    idx["current_version"] = json!("0.0.8");
    assert!(rr3_ota_keys(&idx).is_ok());
    let args = rr3_ota_args_with(&idx, &f.trust).unwrap();
    assert!(args.contains(&"--index-url".to_string()));
    assert!(!args.iter().any(|a| a == "--url" || a == "--version"));
    let mut mix = idx.clone();
    mix["url"] = json!("https://example.test/ota");
    let (code, msg) = rr3_ota_args_with(&mix, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("互斥"), "{msg}");
    let mut bad = idx.clone();
    bad["channel"] = json!("beta");
    let (_, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert!(msg.contains("通道词表"), "{msg}");
    let mut bad = idx;
    bad["allow_downgrade"] = json!(true);
    let (_, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert!(msg.contains("allow_downgrade"), "{msg}");
}

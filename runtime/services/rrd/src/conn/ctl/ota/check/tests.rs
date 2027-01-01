// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota_check` 单测（文件头：本文件只放测试，生产面在 `../check.rs`）。

use super::*;
use std::path::PathBuf;

fn trust() -> Rr3OtaTrust {
    Rr3OtaTrust {
        hosts: vec!["example.test".into()],
        keys: vec![PathBuf::from("/tmp/rr3-check-keys")],
        ..Rr3OtaTrust::default()
    }
}

fn sample_targets() -> &'static str {
    "schema_version = 1\nschema = \"ota-targets\"\n\
     [[target]]\nid = \"a\"\nplatform = \"rk3566\"\nboard = \"radxa-zero3\"\n\
     machine = \"rk3566-zero3\"\nasset_supported = true\n\
     [[target]]\nid = \"b\"\nplatform = \"pi4b\"\nboard = \"pi4b\"\n\
     machine = \"distro\"\nasset_supported = true\n"
}

#[test]
fn param_whitelist_rejects() {
    assert!(rr3_check_obj(&Value::Null).unwrap().is_none());
    assert!(rr3_check_obj(&json!({})).unwrap().is_some());
    let (code, msg) = rr3_check_obj(&json!([])).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("对象"), "{msg}");
    let (code, msg) = rr3_check_obj(&json!({"mode": "check"})).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("mode") && msg.contains("channel/index_url"),
        "{msg}"
    );
    let v = json!({"channel": 3});
    let obj = rr3_check_obj(&v).unwrap();
    assert!(rr3_check_field(obj, "channel").is_err());
}

#[test]
fn channel_closed_table() {
    let okv = json!({"channel": "stable"});
    let ok = rr3_check_obj(&okv).unwrap();
    assert_eq!(rr3_check_channel(ok).unwrap(), "stable");
    let badv = json!({"channel": "beta"});
    let bad = rr3_check_obj(&badv).unwrap();
    let (code, msg) = rr3_check_channel(bad).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("beta") && msg.contains("stable"), "{msg}");
}

#[test]
fn index_url_controlled() {
    let t = trust();
    let okv = json!({"index_url": "https://example.test/rr3-index-stable.txt"});
    let ok = rr3_check_obj(&okv).unwrap();
    assert_eq!(
        rr3_check_index(ok, &t).unwrap(),
        "https://example.test/rr3-index-stable.txt"
    );
    for bad in [
        "http://example.test/i.txt",
        "https://evil.test/i.txt",
        "https://example.test/a b",
    ] {
        let v = json!({"index_url": bad});
        let o = rr3_check_obj(&v).unwrap();
        let (code, msg) = rr3_check_index(o, &t).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid, "{bad}");
        assert!(msg.contains("index_url"), "{msg}");
    }
    let empty = Rr3OtaTrust::default();
    let v = json!({"index_url": "https://example.test/i.txt"});
    let o = rr3_check_obj(&v).unwrap();
    let (code, msg) = rr3_check_index(o, &empty).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("允许表为空"), "{msg}");
}

#[test]
fn target_single_hit() {
    let t = rr3_target_pick(sample_targets(), "rk3566-zero3").unwrap();
    assert_eq!(
        t,
        Rr3CheckTarget {
            platform: "rk3566".into(),
            board: "radxa-zero3".into()
        }
    );
    let err = rr3_target_pick(sample_targets(), "nope").unwrap_err();
    assert!(err.contains("machine=nope 命中 0 行"), "{err}");
    let dup = format!(
        "{}[[target]]\nid = \"c\"\nplatform = \"x\"\nboard = \"x\"\n\
machine = \"rk3566-zero3\"\nasset_supported = true\n",
        sample_targets()
    );
    assert!(rr3_target_pick(&dup, "rk3566-zero3")
        .unwrap_err()
        .contains("命中 2 行"));
    let bad_schema = sample_targets().replace("schema_version = 1", "schema_version = 2");
    assert!(rr3_target_pick(&bad_schema, "rk3566-zero3")
        .unwrap_err()
        .contains("schema_version"));
}

#[test]
fn target_resolve_paths() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("deploy")).unwrap();
    std::fs::write(dir.join("deploy/ota-targets.toml"), sample_targets()).unwrap();
    let t = rr3_target_resolve(Some("distro"), Some(&dir)).unwrap();
    assert_eq!(t.platform, "pi4b");
    assert_eq!(t.board, "pi4b");
    let (code, msg) = rr3_target_resolve(None, Some(&dir)).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Permission);
    assert!(msg.contains("装配快照"), "{msg}");
    let (code, msg) = rr3_target_resolve(Some("distro"), None).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Permission);
    assert!(msg.contains("契约记账"), "{msg}");
    let (_, msg) = rr3_target_resolve(Some("distro"), Some(&dir.join("missing"))).unwrap_err();
    assert!(msg.contains("ota-targets.toml"), "{msg}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn args_and_line_parse() {
    let spec = Rr3CheckSpec {
        index_url: "https://example.test/i.txt".into(),
        channel: "stable".into(),
        platform: "rk3566".into(),
        board: "radxa-zero3".into(),
        current: "0.0.8".into(),
        key_dir: "/tmp/keys".into(),
    };
    assert_eq!(
        rr3_check_args(&spec),
        vec![
            "update-check",
            "--index-url",
            "https://example.test/i.txt",
            "--channel",
            "stable",
            "--platform",
            "rk3566",
            "--board",
            "radxa-zero3",
            "--current-version",
            "0.0.8",
            "--pub-dir",
            "/tmp/keys",
            "--mode",
            "check",
        ]
    );
    let line = "action=update-available current=0.0.8 latest=0.0.9 platform=rk3566 \
board=radxa-zero3 min_supported=0.0.7 serial=42 reason=ok";
    let v = rr3_check_parse(line).unwrap();
    assert_eq!(v["action"], "update-available");
    assert_eq!(v["current"], "0.0.8");
    assert_eq!(v["latest"], "0.0.9");
    assert_eq!(v["reason"], "ok");
    assert_eq!(v["serial"], 42);
    let (_, msg) = rr3_check_parse("action=weird current=1 latest=2 reason=ok").unwrap_err();
    assert!(msg.contains("封闭词表"), "{msg}");
    let (_, msg) = rr3_check_parse("action=up-to-date current=1").unwrap_err();
    assert!(msg.contains("latest"), "{msg}");
}

#[test]
fn out_maps_exit_codes() {
    let line = "action=up-to-date current=0.0.8 latest=0.0.8 reason=ok";
    let v = rr3_check_res(true, Some(0), line, "", "0.0.8").unwrap();
    assert_eq!(v["action"], "up-to-date");
    let (code, _) = rr3_check_res(true, Some(0), "garbage", "", "0.0.8").unwrap_err();
    assert_eq!(code, Rr3StatusCode::Permission);
    let (code, msg) = rr3_check_res(false, Some(2), "", "用法错", "0.0.8").unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("用法错"), "{msg}");
    let v = rr3_check_res(false, Some(1), "", "DNS 失败", "0.0.8").unwrap();
    assert_eq!(v["action"], "error");
    assert_eq!(v["current"], "0.0.8");
    assert_eq!(v["latest"], "none");
    assert_eq!(v["reason"], "check-failed");
    assert_eq!(v["message"], "DNS 失败");
}

// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 参数面与信任值域单测（生产面在 `../ota.rs` 与 `../ota/trust.rs`）。

use super::trust::{rr3_dir_meta_chk, Rr3OtaTrust};
use super::*;
use std::fs;
use std::path::{Path, PathBuf};

struct TrustFix {
    root: PathBuf,
    trust: Rr3OtaTrust,
}

impl TrustFix {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("rr3-ota-ctl-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["boot", "etc", "proc", "keys", "dev"] {
            let p = root.join(d);
            fs::create_dir_all(&p).unwrap();
            rr3_perm(&p, 0o755);
        }
        let trust = Rr3OtaTrust {
            bootconf: vec![root.join("boot")],
            env: vec![root.join("etc")],
            cmdline: vec![root.join("proc")],
            keys: vec![root.join("keys")],
            slot_dev: vec![root.join("dev")],
            hosts: vec!["example.test".into()],
            require_root_keys: false,
        };
        Self { root, trust }
    }

    fn base(&self) -> Value {
        json!({
            "url": "https://example.test/ota",
            "platform": "rk3566",
            "board": "radxa-zero3",
            "version": "0.0.9",
            "pub": self.p("keys/a.pub"),
            "slot": "rr_b",
            "slot_dev": self.p("dev/rr_b.dev"),
            "bootconf": self.p("boot/extlinux.conf"),
            "env": self.p("etc/fw_env.config"),
            "cmdline": self.p("proc/cmdline"),
            "altcmd": "run altbootcmd",
            "limit": 3,
            "confirm": true
        })
    }

    fn p(&self, rel: &str) -> String {
        self.root.join(rel).to_string_lossy().into_owned()
    }
}

impl Drop for TrustFix {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn rr3_perm(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// 缺 confirm/false 一律 Permission 拒，不拼参数、不碰子进程。
#[test]
fn ota_confirm_gate() {
    let f = TrustFix::new("confirm");
    let mut v = f.base();
    v.as_object_mut().unwrap().remove("confirm");
    let (code, msg) = rr3_ota_confirm(&v).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Permission);
    assert!(msg.contains("confirm"), "拒因: {msg}");
    let v = json!({"confirm": false});
    assert!(rr3_ota_confirm(&v).is_err());
    assert!(rr3_ota_confirm(&f.base()).is_ok());
}

/// 参数面 fail-closed：未知键、slot 越权、二选一破坏、降级开关孤立、limit 非法。
#[test]
fn ota_param_gate() {
    let f = TrustFix::new("gate");
    assert!(rr3_ota_keys(&f.base()).is_ok());
    let mut bad = f.base();
    bad["bogus"] = json!(1);
    let (code, msg) = rr3_ota_keys(&bad).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("bogus"));

    let mut bad = f.base();
    bad["slot"] = json!("rr_factory");
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("rr_factory"), "拒因: {msg}");

    let mut bad = f.base();
    bad["dev_dir"] = json!("/dev/disk/by-label");
    let (code, _) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(
        code,
        Rr3StatusCode::Invalid,
        "slot_dev 与 dev_dir 同给必须拒"
    );

    let mut bad = f.base();
    bad["pub_dir"] = json!(f.p("keys"));
    assert!(
        rr3_ota_args_with(&bad, &f.trust).is_err(),
        "pub 与 pub_dir 同给必须拒"
    );

    let mut bad = f.base();
    bad["allow_downgrade"] = json!(true);
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("current_version"), "拒因: {msg}");

    let mut bad = f.base();
    bad["limit"] = json!(0);
    assert!(rr3_ota_args_with(&bad, &f.trust).is_err(), "limit=0 必须拒");
}

/// 参数拼装：必填项按 flag 成对送出，--confirm 恒在末尾。
#[test]
fn ota_args_assembly() {
    let f = TrustFix::new("assembly");
    let args = rr3_ota_args_with(&f.base(), &f.trust).unwrap();
    assert_eq!(args[0], "online-upgrade");
    for (flag, val) in [
        ("--url", "https://example.test/ota".to_string()),
        ("--platform", "rk3566".to_string()),
        ("--board", "radxa-zero3".to_string()),
        ("--version", "0.0.9".to_string()),
        ("--pub", f.p("keys/a.pub")),
        ("--slot", "rr_b".to_string()),
        ("--slot-dev", f.p("dev/rr_b.dev")),
        ("--bootconf", f.p("boot/extlinux.conf")),
        ("--env", f.p("etc/fw_env.config")),
        ("--cmdline", f.p("proc/cmdline")),
        ("--altcmd", "run altbootcmd".to_string()),
        ("--limit", "3".to_string()),
    ] {
        let i = args.iter().position(|a| a == flag).unwrap();
        assert_eq!(args[i + 1], val, "flag {flag}");
    }
    assert_eq!(args.last().map(String::as_str), Some("--confirm"));
    assert_eq!(
        rr3_ota_url_host("https://user:tok@ghcr.io/a/b?x=1"),
        "https://ghcr.io",
        "日志只留 scheme+host，userinfo/查询串剥离"
    );
}

/// 路径穿越：含 `..` 分量直接 Invalid 拒（不交给规范化兜底）。
#[test]
fn ota_reject_path_traversal() {
    let f = TrustFix::new("traversal");
    let mut bad = f.base();
    bad["bootconf"] = json!(format!("{}/../etc/extlinux.conf", f.p("boot")));
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("..") && msg.contains("bootconf"),
        "拒因: {msg}"
    );
}

/// 符号链接逃逸：受控目录内软链指向目录外 → resolve 后前缀不符即拒。
#[cfg(unix)]
#[test]
fn ota_reject_symlink_escape() {
    let f = TrustFix::new("symlink");
    let outside = f.root.join("outside.pub");
    fs::write(&outside, b"self-signed").unwrap();
    let link = f.root.join("keys/evil.pub");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let mut bad = f.base();
    bad["pub"] = json!(link.to_string_lossy());
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("不在受控目录") && msg.contains("pub"),
        "拒因: {msg}"
    );
}

/// 自签公钥：客户端可写目录不在受控密钥表 / 受控目录可被组其他写 → 拒。
#[test]
fn ota_reject_self_signed_pub() {
    let f = TrustFix::new("pub");
    let outside = f.root.join("client-writable.pub");
    fs::write(&outside, b"self-signed").unwrap();
    let mut bad = f.base();
    bad["pub"] = json!(outside.to_string_lossy());
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("pub") && msg.contains("受控目录"),
        "拒因: {msg}"
    );

    let keys = f.root.join("keys");
    rr3_perm(&keys, 0o777);
    let mut bad = f.base();
    bad["pub"] = json!(f.p("keys/a.pub"));
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("可被组/其他写"), "拒因: {msg}");
    rr3_perm(&keys, 0o755);
    assert!(
        rr3_ota_args_with(&f.base(), &f.trust).is_ok(),
        "受控密钥目录正例必须通过"
    );
    assert!(
        rr3_dir_meta_chk(1000, 0o755, true).is_err(),
        "root 属主校验必须拒绝非 root"
    );
    assert!(rr3_dir_meta_chk(0, 0o755, true).is_ok());
}

/// URL：scheme 只收 https，host 必须在装配数据允许表内。
#[test]
fn ota_reject_bad_url() {
    let f = TrustFix::new("url");
    for (url, needle) in [
        ("http://example.test/ota", "https://"),
        ("https://evil.test/ota", "允许表"),
        ("https:///ota", "host"),
    ] {
        let mut bad = f.base();
        bad["url"] = json!(url);
        let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid, "{url}");
        assert!(msg.contains(needle), "url={url} 拒因缺 {needle}: {msg}");
    }
    let mut ok = f.base();
    ok["url"] = json!("https://example.test:443/ota");
    assert!(rr3_ota_args_with(&ok, &f.trust).is_ok(), "带端口正例通过");
}

/// 伪造 cmdline 与任意普通文件槽位：均 Invalid 拒，目标文件零字节改动。
#[test]
fn ota_reject_fake_cmdline_and_slot_file() {
    let f = TrustFix::new("cmdline-slot");
    let fake = f.root.join("fake.cmdline");
    fs::write(&fake, b"root=LABEL=rr_a rootwait\n").unwrap();
    let mut bad = f.base();
    bad["cmdline"] = json!(fake.to_string_lossy());
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("cmdline") && msg.contains("来源校验"),
        "拒因: {msg}"
    );

    let target = f.root.join("arbitrary.bin");
    fs::write(&target, vec![0xAAu8; 64]).unwrap();
    let mut bad = f.base();
    bad["slot_dev"] = json!(target.to_string_lossy());
    let (code, msg) = rr3_ota_args_with(&bad, &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("slot_dev"), "拒因: {msg}");
    assert_eq!(
        fs::read(&target).unwrap(),
        vec![0xAAu8; 64],
        "被拒请求不得碰目标文件"
    );
}

/// 空信任表（装配数据未注入）一律 fail-closed 拒，不以默认值放行。
#[test]
fn ota_empty_trust_fail_closed() {
    let f = TrustFix::new("empty");
    let (code, msg) = rr3_ota_args_with(&f.base(), &Rr3OtaTrust::default()).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("为空"), "拒因: {msg}");
}

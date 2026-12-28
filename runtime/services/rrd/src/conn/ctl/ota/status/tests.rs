// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota.status` 读面单测（文件头：本文件只放测试，生产面在 `../status.rs`）。

use super::*;
use std::fs;

struct Fix {
    root: PathBuf,
    trust: Rr3OtaTrust,
}

impl Fix {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("rr3-ota-status-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["boot", "etc", "proc", "keys", "dev"] {
            fs::create_dir_all(root.join(d)).unwrap();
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

    fn write_bootconf(&self, slot: &str) {
        fs::write(
            self.root.join("boot/extlinux.conf"),
            format!("label rr3\n    append root=LABEL={slot} rootwait rw\n"),
        )
        .unwrap();
    }

    fn write_cmdline(&self, slot: &str) {
        fs::write(
            self.root.join("proc/cmdline"),
            format!("console=ttyS2 root=LABEL={slot} rootwait\n"),
        )
        .unwrap();
    }

    fn write_env(&self, vars: &[(&str, &str)]) {
        let mut env = Rr3BootEnv::default();
        for (k, v) in vars {
            env.rr3_env_set(k, v).unwrap();
        }
        let img = env.rr3_env_render(1024).unwrap();
        let dev = self.root.join("etc/env.bin");
        fs::write(&dev, img).unwrap();
        fs::write(
            self.root.join("etc/fw_env.config"),
            format!("{} 0x0 0x400\n", dev.display()),
        )
        .unwrap();
    }
}

impl Drop for Fix {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn status_full_sources_and_armed() {
    let f = Fix::new("full");
    f.write_bootconf("rr_b");
    f.write_cmdline("rr_a");
    f.write_env(&[
        ("upgrade_available", "1"),
        ("bootcount", "0"),
        ("bootlimit", "3"),
        ("altbootcmd", "run altbootcmd"),
    ]);
    let v = rr3_ota_status_with(&json!({}), &f.trust).unwrap();
    assert_eq!(v["slot"], "rr_a", "运行槽以 cmdline 为准");
    assert_eq!(v["slot_source"], "cmdline");
    assert_eq!(v["bootconf_slot"], "rr_b", "引导配置槽单列");
    assert_eq!(v["slot_peer"], "rr_b");
    assert_eq!(v["upgrade_available"], true);
    assert_eq!(v["upgrade_blockers"].as_array().unwrap().len(), 0);
    assert_eq!(v["rollback"]["state"], "armed");
    assert_eq!(v["rollback"]["armed"], true);
    assert_eq!(v["rollback"]["pending_confirm"], true);
    assert_eq!(v["rollback"]["bootcount"], 0);
    assert_eq!(v["rollback"]["bootlimit"], 3);
    assert_eq!(v["rollback"]["altbootcmd"], "run altbootcmd");
    assert_eq!(v["sources"]["bootconf"]["ok"], true);
    assert_eq!(v["sources"]["env"]["ok"], true);
    assert_eq!(v["sources"]["cmdline"]["ok"], true);
    assert!(!v["version"].as_str().unwrap_or("").is_empty());
}

#[test]
fn status_missing_sources_named() {
    let f = Fix::new("missing");
    let v = rr3_ota_status_with(&json!({}), &f.trust).unwrap();
    assert_eq!(v["slot"], Value::Null);
    assert_eq!(v["upgrade_available"], false);
    let blockers = v["upgrade_blockers"].as_array().unwrap();
    assert_eq!(blockers.len(), 3, "三源缺项逐一入阻塞清单: {blockers:?}");
    assert_eq!(v["rollback"]["state"], "unknown");
    assert_eq!(v["sources"]["env"]["ok"], false);
    assert!(v["sources"]["env"]["error"]
        .as_str()
        .unwrap()
        .contains("未定位"));
}

#[test]
fn status_idle_and_bad_args() {
    let f = Fix::new("idle");
    f.write_bootconf("rr_a");
    f.write_cmdline("rr_a");
    f.write_env(&[("upgrade_available", "0"), ("bootcount", "0")]);
    let v = rr3_ota_status_with(&json!({}), &f.trust).unwrap();
    assert_eq!(v["rollback"]["state"], "idle");
    assert_eq!(v["rollback"]["armed"], false);
    assert_eq!(v["upgrade_available"], true);

    let (code, msg) = rr3_ota_status_with(&json!({"bogus": 1}), &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("bogus"), "{msg}");

    let out = f.root.join("evil.conf").display().to_string();
    let (code, _) = rr3_ota_status_with(&json!({"bootconf": out}), &f.trust).unwrap_err();
    assert_eq!(code, Rr3StatusCode::Invalid, "越出受控目录前缀表须拒");
}

#[test]
fn status_factory_slot_blocks_upgrade() {
    let f = Fix::new("factory");
    f.write_bootconf("rr_factory");
    f.write_cmdline("rr_factory");
    f.write_env(&[("upgrade_available", "0")]);
    let v = rr3_ota_status_with(&json!({}), &f.trust).unwrap();
    assert_eq!(v["slot"], "rr_factory");
    assert_eq!(v["upgrade_available"], false);
    assert!(v["upgrade_blockers"][0]
        .as_str()
        .unwrap()
        .contains("rr_factory"));
}

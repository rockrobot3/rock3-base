// SPDX-License-Identifier: Apache-2.0
//! upgrade 子命令单测（文件头：本文件只放测试，生产面在 `../upgrade_cmd.rs`）。

use super::*;

/// cmdline 来源门形制单测在 `tests/cmdline.rs`（本文件控 400 行门）。
#[cfg(unix)]
mod cmdline;
use crate::sign_cmd::{rr3_cmd_keypub, rr3_cmd_manifest, rr3_cmd_sign};
use rr_ota::bootenv::Rr3BootEnv;
use std::fs;
use std::path::PathBuf;

const IMG: &[u8] = b"rr3-rootfs-upgrade-test-image";
const SEED: [u8; 32] = [9u8; 32];
const CONF: &str =
    "label rockrobot3\n    append root=LABEL=rr_a rootwait rw console=ttyS2,1500000\n";
const CMDLINE: &str = "console=ttyS2,1500000 root=LABEL=rr_a rootwait\n";

struct UpFix {
    dir: PathBuf,
    image: PathBuf,
    pubkey: PathBuf,
    manifest: PathBuf,
    sig: PathBuf,
    slot_a: PathBuf,
    slot_b: PathBuf,
    dev_dir: PathBuf,
    bootconf: PathBuf,
    env_cfg: PathBuf,
    cmdline: PathBuf,
}

impl UpFix {
    fn new(tag: &str) -> UpFix {
        let dir = std::env::temp_dir().join(format!("rr3-ota-up-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("rr3-rootfs-rk3566-0.0.8.img");
        fs::write(&image, IMG).unwrap();
        let key = dir.join("sign.key");
        fs::write(&key, format!("{}\n", sign::rr3_hex_encode(&SEED))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let pubkey = dir.join("sign.pub");
        let manifest = dir.join("rr3-ota.manifest");
        let sig = dir.join("rr3-ota.sig");
        let k = key.to_string_lossy().into_owned();
        rr3_cmd_keypub(&[
            "--key-file".into(),
            k.clone(),
            "--out-pub".into(),
            pubkey.to_string_lossy().into_owned(),
        ])
        .unwrap();
        rr3_cmd_manifest(&[
            "--image".into(),
            image.to_string_lossy().into_owned(),
            "--platform".into(),
            "rk3566".into(),
            "--board".into(),
            "radxa-zero3".into(),
            "--version".into(),
            "0.0.8".into(),
            "--key-file".into(),
            k.clone(),
            "--out".into(),
            manifest.to_string_lossy().into_owned(),
        ])
        .unwrap();
        rr3_cmd_sign(&[
            "--manifest".into(),
            manifest.to_string_lossy().into_owned(),
            "--key-file".into(),
            k,
            "--sig-out".into(),
            sig.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let slot_a = dir.join("rr_a.dev");
        let slot_b = dir.join("rr_b.dev");
        fs::write(&slot_a, vec![0xBBu8; 4096]).unwrap();
        fs::write(&slot_b, vec![0xAAu8; 4096]).unwrap();
        let dev_dir = dir.join("by-label");
        fs::create_dir_all(&dev_dir).unwrap();
        fs::write(dev_dir.join("rr_b"), vec![0xAAu8; 4096]).unwrap();
        let bootconf = dir.join("extlinux.conf");
        fs::write(&bootconf, CONF).unwrap();
        let env_file = dir.join("uboot.env");
        fs::write(
            &env_file,
            Rr3BootEnv::default().rr3_env_render(256).unwrap(),
        )
        .unwrap();
        let env_cfg = dir.join("fw_env.config");
        fs::write(&env_cfg, format!("{} 0 256\n", env_file.display())).unwrap();
        let cmdline = dir.join("cmdline");
        fs::write(&cmdline, CMDLINE).unwrap();
        UpFix {
            dir,
            image,
            pubkey,
            manifest,
            sig,
            slot_a,
            slot_b,
            dev_dir,
            bootconf,
            env_cfg,
            cmdline,
        }
    }
    fn args(&self) -> Vec<String> {
        vec![
            "--manifest".into(),
            self.manifest.to_string_lossy().into_owned(),
            "--sig".into(),
            self.sig.to_string_lossy().into_owned(),
            "--pub".into(),
            self.pubkey.to_string_lossy().into_owned(),
            "--platform".into(),
            "rk3566".into(),
            "--board".into(),
            "radxa-zero3".into(),
            "--slot".into(),
            "rr_b".into(),
            "--slot-dev".into(),
            self.slot_b.to_string_lossy().into_owned(),
            "--cmdline".into(),
            self.cmdline.to_string_lossy().into_owned(),
            "--bootconf".into(),
            self.bootconf.to_string_lossy().into_owned(),
            "--env".into(),
            self.env_cfg.to_string_lossy().into_owned(),
            "--limit".into(),
            "3".into(),
            "--altcmd".into(),
            "run altboot".into(),
            "--test-allow-regular-slot".into(),
            "--test-allow-cmdline".into(),
            "--confirm".into(),
        ]
    }
    fn env(&self) -> Rr3BootEnv {
        let dev = crate::bootconf_cmd::rr3_env_dev(&self.env_cfg).unwrap();
        bootenv::rr3_env_read(&dev).unwrap()
    }
}

impl Drop for UpFix {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn expect_rej(args: &[String], needle: &str, code: u8) {
    let (msg, c) = rr3_cmd_upgrade(args).expect_err("必须被拒");
    assert_eq!(c, ExitCode::from(code), "{msg}");
    assert!(msg.contains(needle), "拒因缺 {needle}: {msg}");
}

fn untouched(f: &UpFix) {
    assert_eq!(fs::read(&f.slot_b).unwrap(), vec![0xAAu8; 4096]);
    assert_eq!(fs::read_to_string(&f.bootconf).unwrap(), CONF);
    assert_eq!(f.env().rr3_env_get("upgrade_available"), None);
}

#[test]
fn upgrade_ok() {
    let f = UpFix::new("ok");
    let msg = rr3_cmd_upgrade(&f.args()).expect("升级应成功");
    assert!(msg.contains("升级完成") && msg.contains("rr_b"), "{msg}");
    assert!(msg.contains("bootlimit=3"), "{msg}");
    let got = fs::read(&f.slot_b).unwrap();
    assert_eq!(&got[..IMG.len()], IMG, "槽头必须逐字节等于镜像");
    assert!(got[IMG.len()..].iter().all(|b| *b == 0xAA), "尾部不得改写");
    let conf = fs::read_to_string(&f.bootconf).unwrap();
    assert!(
        conf.contains("root=LABEL=rr_b"),
        "引导配置必须切到新槽: {conf}"
    );
    let env = f.env();
    assert_eq!(env.rr3_env_get("upgrade_available"), Some("1"));
    assert_eq!(env.rr3_env_get("bootcount"), Some("0"));
    assert_eq!(env.rr3_env_get("bootlimit"), Some("3"));
    assert_eq!(env.rr3_env_get("altbootcmd"), Some("run altboot"));
    assert_eq!(fs::read_to_string(&f.cmdline).unwrap(), CMDLINE);
}

#[test]
fn up_confirm_rej() {
    let f = UpFix::new("confirm");
    let mut args = f.args();
    args.pop();
    expect_rej(&args, "--confirm", 2);
    untouched(&f);
}

/// 写槽期间引导配置漂移（并发 switch/人工改动）：切引导前重读复核必须拒绝，
/// 不得用写槽前陈旧文本覆盖现配置（S49-424）。
#[test]
fn up_conf_drift_mid_write() {
    let f = UpFix::new("drift");
    let a = rr3_up_args(&f.args()).unwrap();
    let va = rr3_verify_args(&f.args()).unwrap();
    let c = rr3_check_pkg(&va).unwrap();
    let active = rr3_up_active(Path::new(&a.cmdline), a.test_allow_cmdline).unwrap();
    rr3_up_conf(Path::new(&a.bootconf), active).unwrap();
    let drifted = CONF.replace("root=LABEL=rr_a", "root=LABEL=rr_factory");
    fs::write(&f.bootconf, &drifted).unwrap();
    let (msg, code) = rr3_up_exec(&a, &c, active).unwrap_err();
    assert_eq!(code, ExitCode::from(1), "{msg}");
    assert!(msg.contains("复核") && msg.contains("引导未切"), "{msg}");
    assert_eq!(
        fs::read_to_string(&f.bootconf).unwrap(),
        drifted,
        "现配置不得被陈旧文本覆盖"
    );
    assert_eq!(f.env().rr3_env_get("upgrade_available"), Some("1"));
    assert_eq!(&fs::read(&f.slot_b).unwrap()[..IMG.len()], IMG);
}

#[test]
fn upgrade_same_slot() {
    let f = UpFix::new("same");
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--slot").unwrap();
    args[i + 1] = "rr_a".into();
    let j = args.iter().position(|a| a == "--slot-dev").unwrap();
    args[j + 1] = f.slot_a.to_string_lossy().into_owned();
    expect_rej(&args, "拒绝写入当前运行槽", 1);
    assert_eq!(fs::read(&f.slot_a).unwrap(), vec![0xBBu8; 4096]);
    assert_eq!(fs::read(&f.slot_b).unwrap(), vec![0xAAu8; 4096]);
    assert_eq!(fs::read_to_string(&f.bootconf).unwrap(), CONF);
}

#[test]
fn upgrade_factory_rej() {
    let f = UpFix::new("factory");
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--slot").unwrap();
    args[i + 1] = "rr_factory".into();
    expect_rej(&args, "rr_factory", 1);
    untouched(&f);
}

#[test]
fn up_active_factory() {
    let f = UpFix::new("active-factory");
    fs::write(&f.cmdline, "root=LABEL=rr_factory rootwait\n").unwrap();
    expect_rej(&f.args(), "rr_factory", 1);
    untouched(&f);
}

#[test]
fn upgrade_conf_drift() {
    let f = UpFix::new("drift");
    let drift = CONF.replace("rr_a", "rr_b");
    fs::write(&f.bootconf, &drift).unwrap();
    expect_rej(&f.args(), "不一致", 1);
    assert_eq!(fs::read(&f.slot_b).unwrap(), vec![0xAAu8; 4096]);
    assert_eq!(f.env().rr3_env_get("upgrade_available"), None);
    assert_eq!(fs::read_to_string(&f.bootconf).unwrap(), drift);
}

#[test]
fn upgrade_bad_image() {
    let f = UpFix::new("bad");
    fs::write(&f.image, [IMG, b"x"].concat()).unwrap();
    expect_rej(&f.args(), "镜像校验失败", 1);
    untouched(&f);
}

#[test]
fn upgrade_cap_small() {
    let f = UpFix::new("cap");
    fs::write(&f.slot_b, vec![0xAAu8; 4]).unwrap();
    expect_rej(&f.args(), "容量不足", 1);
    assert_eq!(fs::read(&f.slot_b).unwrap(), vec![0xAAu8; 4]);
    assert_eq!(fs::read_to_string(&f.bootconf).unwrap(), CONF);
    assert_eq!(f.env().rr3_env_get("upgrade_available"), None);
}

#[test]
fn upgrade_lock_busy() {
    let f = UpFix::new("lock");
    let lock = bootenv::rr3_env_lock(&f.env_cfg).expect("持锁");
    expect_rej(&f.args(), "env 写锁被占", 1);
    untouched(&f);
    drop(lock);
    rr3_cmd_upgrade(&f.args()).expect("锁释放后应成功");
}

#[test]
fn upgrade_dev_dir_ok() {
    let f = UpFix::new("devdir");
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--slot-dev").unwrap();
    args.drain(i..=i + 1);
    args.extend(["--dev-dir".into(), f.dev_dir.to_string_lossy().into_owned()]);
    let msg = rr3_cmd_upgrade(&args).expect("按 by-label 目录解析应成功");
    assert!(msg.contains("升级完成"), "{msg}");
    let got = fs::read(f.dev_dir.join("rr_b")).unwrap();
    assert_eq!(&got[..IMG.len()], IMG);
}

fn without_flag(args: &[String], flag: &str) -> Vec<String> {
    let mut out = args.to_vec();
    if let Some(i) = out.iter().position(|a| a == flag) {
        out.remove(i);
    }
    out
}

/// 任意普通文件槽位：关掉测试旗标即拒（生产面口径），目标零字节改动。
#[test]
fn upgrade_rejects_regular_slot_prod() {
    let f = UpFix::new("slot-prod");
    let args = without_flag(&f.args(), "--test-allow-regular-slot");
    expect_rej(&args, "普通文件", 1);
    untouched(&f);
}

/// 槽位路径不在受控 dev_dir 前缀表内即拒（路径穿越/未知目录 fail-closed）。
#[test]
fn upgrade_rejects_untrusted_dev_dir() {
    let f = UpFix::new("dev-trust");
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--slot-dev").unwrap();
    args.drain(i..=i + 1);
    args.extend(["--dev-dir".into(), "/etc".into()]);
    expect_rej(&args, "受控目录", 1);
    untouched(&f);
}

/// 槽位路径为符号链接时按解析目标验受控前缀（目标出受控目录即拒，不按链接位置放行）。
#[cfg(unix)]
#[test]
fn upgrade_slot_link_outside_rej() {
    let f = UpFix::new("dev-link");
    let link = f.dir.join("link-b");
    std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--slot-dev").unwrap();
    args[i + 1] = link.to_string_lossy().into_owned();
    expect_rej(&args, "受控目录", 1);
    untouched(&f);
}

/// 活动槽真值来源：客户端任意 cmdline 文件拒且点名来源校验；/proc/cmdline 放行。
#[test]
fn upgrade_cmdline_source_chk() {
    let f = UpFix::new("cmd-src");
    let (msg, code) = rr3_up_active(&f.cmdline, false).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("来源校验"), "拒因须点名来源校验: {msg}");
    assert_eq!(rr3_up_active(&f.cmdline, true).unwrap(), Rr3Slot::SlotA);
    #[cfg(target_os = "linux")]
    assert!(
        super::cmdline::rr3_up_cmdline_src(std::path::Path::new("/proc/cmdline"), false).is_ok(),
        "/proc/cmdline 是唯一允许的 procfs 来源"
    );
}

/// cmdline 为符号链接时按解析目标判形（不按链接本身放行）；非 root 目标拒。
#[cfg(unix)]
#[test]
fn upgrade_cmdline_symlink_target_chk() {
    let f = UpFix::new("cmd-link");
    let link = f.dir.join("cmdline-link");
    std::os::unix::fs::symlink(&f.cmdline, &link).unwrap();
    let (msg, code) = rr3_up_active(&link, false).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("来源校验"), "链接目标须过来源校验: {msg}");
}

#[test]
fn upgrade_use_errs() {
    let f = UpFix::new("use");
    let mut args = f.args();
    let i = args.iter().position(|a| a == "--cmdline").unwrap();
    args.drain(i..=i + 1);
    expect_rej(&args, "--cmdline", 2);
    let mut both = f.args();
    both.extend(["--dev-dir".into(), f.dev_dir.to_string_lossy().into_owned()]);
    expect_rej(&both, "二选一", 2);
    let mut no_limit = f.args();
    let i = no_limit.iter().position(|a| a == "--limit").unwrap();
    no_limit.drain(i..=i + 1);
    expect_rej(&no_limit, "--limit", 2);
}

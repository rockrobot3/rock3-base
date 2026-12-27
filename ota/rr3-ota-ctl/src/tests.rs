// SPDX-License-Identifier: Apache-2.0
//! rr3-ota-ctl 单测（文件头：本文件只放测试，生产面在 `main.rs`）。

use super::*;
use crate::bootconf_cmd::*;
use rr_ota::bootenv;
use std::path::PathBuf;

/// 信任面环境裁决（S49-214）：非 UTF-8 点名 Err，不当未设误报「装配数据未注入」。
#[test]
fn trust_env_bad_named() {
    assert_eq!(
        crate::args::rr3_env_of("RR3_OTA_TRUST_HOSTS", None),
        Ok(None)
    );
    assert_eq!(
        crate::args::rr3_env_of("RR3_OTA_TRUST_HOSTS", Some("a,b".into())),
        Ok(Some("a,b".into()))
    );
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff]);
        let e = crate::args::rr3_env_of("RR3_OTA_TRUST_HOSTS", Some(bad)).unwrap_err();
        assert!(
            e.contains("RR3_OTA_TRUST_HOSTS") && e.contains("非 UTF-8"),
            "{e}"
        );
    }
}

/// 参数面重复/开关当值（S49-462）：重复 flag 与把下个开关吞成值都须点名拒。
#[test]
fn args_dup_and_switch_val() {
    let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let dup = v(&["--image", "a", "--image", "b"]);
    let e = crate::args::rr3_opt_arg(&dup, "--image").unwrap_err();
    assert!(e.contains("重复"), "{e}");
    let sw = v(&["--image", "--confirm"]);
    let e = crate::args::rr3_opt_arg(&sw, "--image").unwrap_err();
    assert!(e.contains("缺参数值"), "{e}");
    let ok = v(&["--image", "a", "--platform", "rk3566"]);
    assert_eq!(
        crate::args::rr3_opt_arg(&ok, "--image").unwrap().as_deref(),
        Some("a")
    );
}

/// 打印的标签必须与 rr-ota 常量逐一对应（否则文档与代码就分家了）
#[test]
fn slot_rr_constants() {
    assert_eq!(
        ALL_SLOTS.map(|s| s.rr3_slot_label()),
        ["rr_a", "rr_b", "rr_factory"]
    );
    assert_eq!(rr_ota::RR3_OTA_SLOT_NAMES, ["rr_a", "rr_b"]);
}
/// 写侧实装后，"恒拒"面由"无效目标拒"取代：不在册标签在用法层拒
/// （exit 2）；业务规则（同槽 / factory 目标 / 形状漂移）归 rr-ota::bootconf
#[test]
fn slot_arg_rej_unknown() {
    assert_eq!(rr3_slot_arg("rr_a"), Ok(Rr3Slot::SlotA));
    assert_eq!(rr3_slot_arg("rr_b"), Ok(Rr3Slot::SlotB));
    assert_eq!(rr3_slot_arg("rr_factory"), Ok(Rr3Slot::Factory));
    let e = rr3_slot_arg("nonsense").unwrap_err();
    assert!(e.contains("未知槽位标签"), "不在册标签必须拒: {e}");
}
/// CLI 壳端到端：临时文件 读 → 改写 → 原子写回；业务拒（同槽）透传 rr-ota 文案
#[test]
fn switch_rej_same_slot() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-ctl-{}-e2e", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("extlinux.conf");
    std::fs::write(
        &path,
        "label rockrobot3\n    append root=LABEL=rr_a rootwait\n",
    )
    .unwrap();
    let msg = rr3_cmd_switch(Rr3Slot::SlotB, &path).unwrap();
    assert!(msg.contains("rr_b"), "成功文案须点名新槽: {msg}");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("root=LABEL=rr_b"),
        "文件必须真的落了新标签"
    );
    // 同槽再切：业务拒（退出码 1），文件不被重写
    let err = rr3_cmd_switch(Rr3Slot::SlotB, &path).unwrap_err();
    assert_eq!(err.1, ExitCode::from(1), "业务拒退出码是 1");
    assert!(err.0.contains("拒绝切换"), "拒因须点名: {}", err.0);
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("root=LABEL=rr_b"),
        "被拒的请求不得改动文件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 引导配置写锁（S49-453）：另一进程持锁时 switch 须原地拒且不改文件；释放后成功。
#[test]
fn switch_lock_busy_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-ctl-{}-lock", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("extlinux.conf");
    let orig = "label rockrobot3\n    append root=LABEL=rr_a rootwait\n";
    std::fs::write(&path, orig).unwrap();
    let held = rr_ota::bootenv::rr3_conf_lock(&path).unwrap();
    let (m, c) = rr3_cmd_switch(Rr3Slot::SlotB, &path).unwrap_err();
    assert_eq!(c, ExitCode::from(1));
    assert!(m.contains("写锁被占"), "锁被占须点名: {m}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        orig,
        "被拒不得改文件"
    );
    drop(held);
    rr3_cmd_switch(Rr3Slot::SlotB, &path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 引导配置读入带上界（批827）：超界按坏档拒，不整读、不误判成"标签不在册"
#[test]
fn switch_rej_oversize() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-ctl-{}-cap", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("extlinux.conf");
    std::fs::write(
        &path,
        vec![b'x'; (crate::bootconf_cmd::RR3_CFG_FILE_MAX + 1) as usize],
    )
    .unwrap();
    let (m, c) = rr3_cmd_switch(Rr3Slot::SlotB, &path).unwrap_err();
    assert_eq!(c, ExitCode::from(1));
    assert!(
        m.contains("读引导配置") && m.contains("过大"),
        "超界须点名读面与上界: {m}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// --bootconf 是硬门槛：缺参必须在用法层拒，不得缺省碰任何路径
#[test]
fn bootconf_defaulted() {
    let args: Vec<String> = vec!["switch".into(), "rr_b".into()];
    assert!(rr3_bootconf_arg(&args).is_err(), "缺 --bootconf 必须拒");
    let args: Vec<String> = vec!["switch".into(), "rr_b".into(), "--bootconf".into()];
    assert!(
        rr3_bootconf_arg(&args).is_err(),
        "--bootconf 缺路径值必须拒"
    );
    let args: Vec<String> = vec![
        "switch".into(),
        "rr_b".into(),
        "--bootconf".into(),
        "/tmp/x.conf".into(),
    ];
    assert_eq!(
        rr3_bootconf_arg(&args).unwrap(),
        PathBuf::from("/tmp/x.conf")
    );
}
/// 回滚链夹具：合法 raw env（一条 bootcmd）+ 单行 fw_env.config。
/// 普通文件顶替块设备（同 rr-ota::bootenv 测试口径），返回 (config 路径, 目录)。
#[cfg(unix)]
fn rb_fixture(tag: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("rr3-ota-rb-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dev = dir.join("env.bin");
    let mut env = bootenv::Rr3BootEnv::default();
    env.rr3_env_set("bootcmd", "run distro_bootcmd").unwrap();
    std::fs::write(&dev, env.rr3_env_render(128).unwrap()).unwrap();
    let cfg = dir.join("fw_env.config");
    std::fs::write(&cfg, format!("{} 0x0 0x80\n", dev.display())).unwrap();
    (cfg, dir)
}
/// arm 写四变量、ok 写两变量：都经真实 fs 读改写，读回逐键等值。
#[cfg(unix)]
#[test]
fn rollback_ok_env_file() {
    let (cfg, dir) = rb_fixture("cycle");
    let envp = vec!["--env".into(), cfg.to_string_lossy().into_owned()];
    let mut arm = vec!["--limit".into(), "3".into(), "--altcmd".into()];
    arm.push("run rr3_alt".into());
    arm.extend(envp.iter().cloned());
    let msg = rr3_cmd_rb_arm(&arm).unwrap();
    assert!(msg.contains("bootlimit=3"), "成功文案须点名上限: {msg}");
    assert!(
        msg.contains("upgrade_available=1"),
        "成功文案须点名上膛: {msg}"
    );
    // 时序契约（批701）：成功行必须带上"先 arm 后 switch"的顺序，反序时断电
    // 会失去回滚保护——这句话是操作面的唯一提示，不许在改文案时丢掉。
    assert!(
        msg.contains("先 arm 后 switch") && msg.contains("switch <目标槽> → reboot"),
        "成功文案须带有序后续步骤: {msg}"
    );
    let dev = rr3_env_dev(&cfg).unwrap();
    let env = bootenv::rr3_env_read(&dev).unwrap();
    assert_eq!(env.rr3_env_get("upgrade_available"), Some("1"));
    assert_eq!(env.rr3_env_get("bootcount"), Some("0"));
    assert_eq!(env.rr3_env_get("bootlimit"), Some("3"));
    assert_eq!(env.rr3_env_get("altbootcmd"), Some("run rr3_alt"));
    let msg = rr3_cmd_rb_ok(&envp).unwrap();
    assert!(msg.contains("upgrade_available=0"), "{msg}");
    let env = bootenv::rr3_env_read(&dev).unwrap();
    assert_eq!(env.rr3_env_get("upgrade_available"), Some("0"));
    assert_eq!(env.rr3_env_get("bootcount"), Some("0"));
    // 落点与上限保留（排障可见、下次上膛少写两笔）
    assert_eq!(env.rr3_env_get("bootlimit"), Some("3"));
    assert_eq!(env.rr3_env_get("altbootcmd"), Some("run rr3_alt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// env 配置读入带上界（批830）：超界按坏档拒，不整读
#[cfg(unix)]
#[test]
fn env_oversize_rej() {
    let (cfg, dir) = rb_fixture("capenv");
    std::fs::write(
        &cfg,
        vec![b'x'; (crate::bootconf_cmd::RR3_CFG_FILE_MAX + 1) as usize],
    )
    .unwrap();
    let (err, code) = rr3_env_dev(&cfg).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(
        err.contains("读 env 配置") && err.contains("过大"),
        "超界须点名读面与上界: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 冗余双份 env（config 两条）必须 fail-closed 拒绝：单份写会假绿（批692）。
#[cfg(unix)]
#[test]
fn rb_two_copies_refused() {
    let (cfg, dir) = rb_fixture("two");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("{text}{text}")).unwrap();
    let (err, code) = rr3_env_dev(&cfg).unwrap_err();
    assert!(
        err.contains("冗余双份") && err.contains("假绿"),
        "多副本必须点名拒绝理由: {err}"
    );
    assert_eq!(code, ExitCode::from(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 三条业务拒（altcmd 空 / limit=0 / env 缺位）+ 两条用法错（缺参 / 非数）
/// 各自独立成立：文案点名对象，退出码分 1（业务）与 2（用法）。
#[cfg(unix)]
#[test]
fn rollback_error_named() {
    let (cfg, dir) = rb_fixture("err");
    let envp = cfg.to_string_lossy().into_owned();
    let mk = |limit: &str, alt: &str| -> Vec<String> {
        vec![
            "--limit".into(),
            limit.into(),
            "--altcmd".into(),
            alt.into(),
            "--env".into(),
            envp.clone(),
        ]
    };
    let (m, c) = rr3_cmd_rb_arm(&mk("3", "  ")).unwrap_err();
    assert_eq!(c, ExitCode::from(1), "空落点是业务拒");
    assert!(m.contains("拒绝上膛") && m.contains("altbootcmd"), "{m}");
    let (m, c) = rr3_cmd_rb_arm(&mk("0", "run x")).unwrap_err();
    assert_eq!(c, ExitCode::from(1), "零上限是业务拒");
    assert!(m.contains("bootlimit"), "{m}");
    let (m, c) = rr3_cmd_rb_arm(&mk("x", "run x")).unwrap_err();
    assert_eq!(c, ExitCode::from(2), "非数是用法错");
    assert!(m.contains("--limit") && m.contains("无符号整数"), "{m}");
    let no_env: Vec<String> = mk("3", "run x")[..4].to_vec();
    let (m, c) = rr3_cmd_rb_arm(&no_env).unwrap_err();
    assert_eq!(c, ExitCode::from(2), "缺 --env 是用法错");
    assert!(m.contains("--env"), "{m}");
    let missing = vec![
        "--limit".into(),
        "3".into(),
        "--altcmd".into(),
        "run x".into(),
        "--env".into(),
        dir.join("absent.config").to_string_lossy().into_owned(),
    ];
    let (m, c) = rr3_cmd_rb_arm(&missing).unwrap_err();
    assert_eq!(c, ExitCode::from(1), "配置读不到是业务面");
    assert!(m.contains("读 env 配置"), "{m}");
    let _ = std::fs::remove_dir_all(&dir);
}
// OTA 签名/验签子命令（ADR-0026）——用例住 tests/sign.rs。
mod sign;

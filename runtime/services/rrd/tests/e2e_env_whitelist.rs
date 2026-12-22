// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! S02-3：子模块环境白名单的线上级证据。
//!
//! 夹具用自写 shell 脚本当 boot entry：它把自身继承到的环境 dump 到临时文件后退出。
//! 断言两件事：① 白名单内变量（E-6 三件、PATH、演练用 sim/配置键）确实到达子进程；
//! ② 白名单外变量（RR3_REBOOT_OK、RR3_HEARTBEAT_FILE、RR3_DATA_DIR、任意注入键、
//! 以及本应只由装配单/job 注入的 RR3_HAL_BINDINGS/RR3_ACT_AXIS_STATE）一律不可见。

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use rrd_testkit::*;

fn wl_script(tag: &str, dump: &std::path::Path) -> PathBuf {
    let script = std::env::temp_dir().join(format!("rr3-env-wl-{}-{tag}.sh", std::process::id()));
    let body = format!(
        "#!/bin/sh\n/usr/bin/env > '{}'\n",
        dump.to_string_lossy().replace('\'', "'\\''")
    );
    std::fs::write(&script, body).expect("写环境 dump 脚本");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("脚本可执行位");
    script
}

fn wl_manifest(tag: &str, script: &std::path::Path) -> PathBuf {
    let manifest =
        std::env::temp_dir().join(format!("rr3-env-wl-{}-{tag}.toml", std::process::id()));
    std::fs::write(
        &manifest,
        format!(
            "[manifest]\n\
             schema_version = 1\n\
             name = \"rr3-wl\"\n\
             version = \"0.0.1\"\n\
             type = \"module\"\n\
             lang = \"rust\"\n\
             entry = \"{}\"\n\
             \n\
             [events]\n\
             publishes = []\n\
             subscribes = []\n\
             \n\
             [resources]\n\
             restart_policy = \"never\"\n\
             \n\
             [health]\n\
             heartbeat_ms = 100\n\
             watchdog_timeout_ms = 500\n",
            script.display()
        ),
    )
    .expect("写夹具 manifest");
    manifest
}

#[test]
fn spawn_env_whitelist_enforced() {
    let dump = std::env::temp_dir().join(format!("rr3-env-wl-{}.txt", std::process::id()));
    let hb = std::env::temp_dir().join(format!("rr3-env-wl-{}.hb", std::process::id()));
    let _ = std::fs::remove_file(&dump);
    let _ = std::fs::remove_file(&hb);
    let script = wl_script("wl", &dump);
    let manifest = wl_manifest("wl", &script);

    let mut rrd = RrdTest::rr3_start_boot_env(
        "env-wl",
        &[&manifest],
        "resident",
        E2E_TICK_MS,
        &[
            ("RR3_REBOOT_OK", "1"),
            ("RR3_HEARTBEAT_FILE", hb.to_string_lossy().as_ref()),
            ("RR3_DATA_DIR", "/tmp/rr3-env-wl-leak-data"),
            ("RR3_SUPER_SECRET", "must-not-leak"),
            ("RR3_HAL_BINDINGS", "[must-not-leak]"),
            ("RR3_ACT_AXIS_STATE", "calibrated=false"),
            ("RR3_HAL_ALSA_DEVICE", "rr3"),
            ("RR3_HAL_SPI_DEVICE", "/dev/spidev0.0"),
            ("RR3_CLOUD_API_KEY", "test-key"),
            ("RR3_PANEL_TOKEN_FILE", "/tmp/rr3-panel-token-test"),
            ("RR3_HAL_SIM_WAVE", "burst"),
        ],
    );
    rrd.rr3_wait_log("spawn rr3-wl pid=");
    assert!(
        rr3_wait_until(
            || std::fs::metadata(&dump)
                .map(|m| m.len() > 0)
                .unwrap_or(false),
            Duration::from_secs(10)
        ),
        "子进程环境 dump 未生成: {dump:?}"
    );
    let env = std::fs::read_to_string(&dump).expect("读环境 dump");
    for need in [
        "RR3_BUS_PATH=",
        "RR3_MANIFEST=",
        "RR3_SIM_PEER_ROLE=resident",
        "PATH=",
        "RR3_HAL_ALSA_DEVICE=rr3",
        "RR3_HAL_SPI_DEVICE=/dev/spidev0.0",
        "RR3_CLOUD_API_KEY=test-key",
        "RR3_PANEL_TOKEN_FILE=/tmp/rr3-panel-token-test",
        "RR3_HAL_SIM_WAVE=burst",
    ] {
        assert!(
            env.lines().any(|l| l.starts_with(need)),
            "白名单项缺失 {need}: {env}"
        );
    }
    for forbid in [
        "RR3_REBOOT_OK=",
        "RR3_HEARTBEAT_FILE=",
        "RR3_DATA_DIR=",
        "RR3_SUPER_SECRET=",
        "RR3_HAL_BINDINGS=",
        "RR3_ACT_AXIS_STATE=",
    ] {
        assert!(
            !env.lines().any(|l| l.starts_with(forbid)),
            "白名单外变量泄漏 {forbid}: {env}"
        );
    }
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
    let _ = std::fs::remove_file(&dump);
    let _ = std::fs::remove_file(&hb);
}

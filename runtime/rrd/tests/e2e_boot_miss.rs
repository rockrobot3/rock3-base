// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! boot 未注册点名的线上级证据（批510）：模块进程活着却不连总线时，rrd 必须在
//! 「`--pre-register-timeout-ms` ＋ 2s」后把它**点名**，而不是只留一条 spawn 行。
//!
//! 夹具用自写 shell 脚本当 entry（`sleep 6`，既不连 socket 也不注册）——不用
//! `sim_peer`：它的 `rr3_peer_setup` 先注册再选行为，造不出"连不上"的形状。
//! `restart_policy = "never"`：被测的是 boot 那一次 spawn，重启会把差集抹平；
//! 脚本 6s 后自行退出，用例收尾零泄漏（断言窗口 ≈ 2.3s，远小于脚本寿命）。
//!
//! 判据分两段：① 点名行存在且列出模块名（"谁没上来"可读）；② 点名行含形态词
//! "未完成注册"——只断言 needle 前半句会把"连不上/握手被拒"两路混成一路读不出来。

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use support::*;

/// 夹具脚本：连不上总线、活够断言的进程（不注册）。
fn boot_miss_script() -> PathBuf {
    let script = std::env::temp_dir().join(format!(
        "rr3-boot-miss-{}-{}.sh",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("时钟在 UNIX_EPOCH 之前")
            .as_nanos()
    ));
    std::fs::write(&script, "#!/bin/sh\nsleep 6\n").expect("写夹具脚本");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("脚本可执行位");
    script
}

/// 夹具 manifest：entry 指脚本，策略 `never`（不重启，差集不被抹平）。
fn boot_miss_manifest(script: &Path) -> PathBuf {
    let manifest = std::env::temp_dir().join(format!("rr3-boot-miss-{}.toml", std::process::id()));
    std::fs::write(
        &manifest,
        format!(
            "[manifest]\n\
             schema_version = 1\n\
             name = \"rr3-silent\"\n\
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
fn boot_miss_named() {
    let script = boot_miss_script();
    let manifest = boot_miss_manifest(&script);
    let mut rrd = RrdTest::rr3_start_boot("miss", &[&manifest], "abort", E2E_TICK_MS);
    // spawn 先行：确认走到了"进程起来了但没注册"的分支，而不是根本没收 boot 队列。
    rrd.rr3_wait_log("spawn rr3-silent pid=");
    let line = rrd.rr3_wait_log("boot 未注册点名");
    assert!(
        line.contains("rr3-silent"),
        "点名行必须列出未注册的模块名: {line}"
    );
    assert!(
        line.contains("未完成注册"),
        "点名行必须说明形态（连不上总线或握手失败）: {line}"
    );
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
}

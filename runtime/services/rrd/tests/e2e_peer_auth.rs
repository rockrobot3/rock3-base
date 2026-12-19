// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! S03-5：对端身份与同名抢注的线上级正反例。
//!
//! - 非授权 UID（用 `RR3_ALLOWED_UIDS` 声明成别的 UID）：注册与 ctl 都 Permission 拒；
//! - 授权 UID（缺省 = rrd 自身 euid）：注册与 ctl 读正常；
//! - boot 起的模块名被不同 pid 抢注：Permission 拒（监督器子进程表核对）；
//! - boot 后篡改磁盘 manifest 再注册：内容哈希不一致 Permission 拒；
//! - ctl 写操作（reboot/ota）在 `RR3_CTL_WRITE_UIDS` 不含对端 UID 时 Permission 拒，
//!   读操作仍放行。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rr_ipc::Rr3StatusCode;
use rrd_testkit::*;
use serde_json::json;

fn auth_script(tag: &str, body: &str) -> PathBuf {
    let script = std::env::temp_dir().join(format!("rr3-auth-{}-{tag}.sh", std::process::id()));
    std::fs::write(&script, body).expect("写脚本");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("脚本可执行位");
    script
}

fn auth_manifest(tag: &str, name: &str, entry: &Path, policy: &str) -> PathBuf {
    let manifest = std::env::temp_dir().join(format!("rr3-auth-{}-{tag}.toml", std::process::id()));
    std::fs::write(
        &manifest,
        format!(
            "[manifest]\n\
             schema_version = 1\n\
             name = \"{name}\"\n\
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
             restart_policy = \"{policy}\"\n\
             \n\
             [health]\n\
             heartbeat_ms = 100\n\
             watchdog_timeout_ms = 500\n",
            entry.display()
        ),
    )
    .expect("写 manifest");
    manifest
}

#[test]
fn unauthorized_uid_denied_register_and_ctl() {
    let mut rrd = RrdTest::rr3_start_env("auth-uid-deny", &[("RR3_ALLOWED_UIDS", "65534")]);
    let mut c = rrd.rr3_connect();
    rr3_send(
        &mut c,
        &rr3_register_frame(&rr3_manifest("rr3-sima", 100, 1000, "never"), "rr3-sima"),
    );
    let v = rr3_read_rpc(&mut c);
    assert_eq!(
        v["error"]["code"],
        Rr3StatusCode::Permission as i32,
        "非授权 UID 注册须 Permission 拒: {v}"
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("允许 UID")),
        "拒因须点名允许 UID 集: {v}"
    );
    let mut ctl = rrd.rr3_connect();
    rr3_send(&mut ctl, &rr3_rpc_frame("rr3.ctl.status", 1, json!({}), 0));
    let v = rr3_read_rpc(&mut ctl);
    assert_eq!(
        v["error"]["code"],
        Rr3StatusCode::Permission as i32,
        "非授权 UID ctl 须 Permission 拒: {v}"
    );
    let log = rrd.rr3_wait_log("不在允许 UID 集");
    assert!(log.contains("uid="), "拒因须留痕对端 uid: {log}");
}

#[test]
fn authorized_uid_registers_and_reads_ctl() {
    let rrd = RrdTest::rr3_start("auth-uid-ok");
    let mut a = rrd.rr3_connect();
    let v = rr3_register_passive(&mut a, "rr3-sima");
    assert!(
        v["result"]["src_task"].as_u64().is_some(),
        "授权 UID 注册不回归: {v}"
    );
    let mut c = rrd.rr3_connect();
    let s = rr3_ask_ctl(&mut c, "rr3.ctl.status", 1);
    assert!(
        s["result"]["modules"].is_array(),
        "授权 UID ctl 读不回归: {s}"
    );
}

#[test]
fn boot_name_hijack_by_pid_rejected() {
    let script = auth_script(
        "hijack",
        "#!/bin/sh\ni=0\nwhile [ ! -f \"$0.stop\" ] && [ \"$i\" -lt 100 ]; do\n\
         \tsleep 0.2\ni=$((i + 1))\ndone\n",
    );
    let manifest = auth_manifest("hijack", "rr3-silent", &script, "never");
    let text = std::fs::read_to_string(&manifest).expect("读 manifest");
    let mut rrd = RrdTest::rr3_start_boot("auth-hijack", &[&manifest], "resident", E2E_TICK_MS);
    rrd.rr3_wait_log("spawn rr3-silent pid=");
    let mut c = rrd.rr3_connect();
    rr3_send(&mut c, &rr3_register_frame(&text, "rr3-silent"));
    let v = rr3_read_rpc(&mut c);
    assert_eq!(
        v["error"]["code"],
        Rr3StatusCode::Permission as i32,
        "非子进程同名抢注须 Permission 拒: {v}"
    );
    let msg = v["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("pid") && msg.contains("抢注"),
        "拒因须点名 pid 与抢注: {v}"
    );
    let mut stop = script.clone().into_os_string();
    stop.push(".stop");
    let _ = std::fs::write(PathBuf::from(stop), "");
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
}

#[test]
fn boot_manifest_tamper_rejected_by_hash() {
    let sim_peer = rr3_bin_exe("sim_peer");
    let script = auth_script(
        "tamper",
        &format!(
            "#!/bin/sh\nsed -i 's/heartbeat_ms = 100/heartbeat_ms = 101/' \"$RR3_MANIFEST\"\n\
             exec '{sim_peer}'\n"
        ),
    );
    let manifest = auth_manifest("tamper", "rr3-sima", &script, "never");
    let mut rrd = RrdTest::rr3_start_boot("auth-tamper", &[&manifest], "resident", E2E_TICK_MS);
    rrd.rr3_wait_log("spawn rr3-sima pid=");
    let line = rrd.rr3_wait_log("线上 manifest 内容哈希");
    assert!(
        line.contains("不一致") && line.contains("rr3-sima"),
        "篡改 manifest 须按内容哈希拒: {line}"
    );
    rrd.rr3_assert_no_log("注册 rr3-sima task=", Duration::from_millis(200));
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
}

#[test]
fn ctl_write_ops_require_write_uids() {
    let mut rrd = RrdTest::rr3_start_env("auth-write-deny", &[("RR3_CTL_WRITE_UIDS", "65534")]);
    let mut c = rrd.rr3_connect();
    let s = rr3_ask_ctl(&mut c, "rr3.ctl.status", 1);
    assert!(
        s["result"]["modules"].is_array(),
        "读操作不在写授权集也须放行: {s}"
    );
    for (method, id) in [("rr3.ctl.reboot", 2), ("rr3.ctl.ota", 3)] {
        let mut w = rrd.rr3_connect();
        let v = rr3_ask_ctl(&mut w, method, id);
        assert_eq!(
            v["error"]["code"],
            Rr3StatusCode::Permission as i32,
            "写操作 {method} 须 Permission 拒: {v}"
        );
        assert!(
            v["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("写操作")),
            "拒因须点名写操作授权: {v}"
        );
    }
    let line = rrd.rr3_wait_log("ctl 写操作");
    assert!(line.contains("uid="), "写拒须留痕 uid: {line}");
}

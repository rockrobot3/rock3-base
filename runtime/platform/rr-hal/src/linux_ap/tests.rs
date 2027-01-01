// SPDX-License-Identifier: Apache-2.0
//! Linux NM hotspot 后端夹具单测（假 nmcli 脚本 + 临时状态文件）。

use super::*;
use crate::nmcli_support::RR3_TEST_NM_TIMEOUT;

fn rr3_tmp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("rr3-hal-ap-{}-{nanos}-{tag}", std::process::id()))
}

fn rr3_fake_nm(dir: &std::path::Path, body: &str) -> PathBuf {
    let script = dir.join("fake-nmcli");
    std::fs::write(&script, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

const FAKE_NM: &str = "#!/bin/sh\n\
state=\"${0}.state\"\n\
case \"$*\" in\n\
  *--version*) echo 'nmcli 1.52.0'; exit 0;;\n\
  *'con add'*) echo added > \"$state\"; exit 0;;\n\
  *'con modify'*) echo modified > \"$state\"; exit 0;;\n\
  *'con up'*) echo up >> \"$state\"; exit 0;;\n\
  *'con down'*) rm -f \"$state\"; exit 0;;\n\
  *'802-11-wireless.ssid'*) printf '802-11-wireless.ssid:RR3-TEST\\n'; exit 0;;\n\
  *'NAME,ACTIVE'*) if [ -f \"$state\" ] && grep -q '^up$' \"$state\"; then printf 'rr3-hotspot:yes\\n'; else printf 'rr3-hotspot:no\\n'; fi; exit 0;;\n\
  *'-f NAME con show'*) if [ -f \"$state\" ] && grep -q added \"$state\"; then printf 'rr3-hotspot\\n'; fi; exit 0;;\n\
  *) exit 1;;\n\
esac\n";

#[test]
fn ap_nm_start_state_stop() {
    let dir = rr3_tmp_dir("start");
    std::fs::create_dir_all(&dir).unwrap();
    let script = rr3_fake_nm(&dir, FAKE_NM);
    let ap = Rr3LinuxAp::rr3_linux_ap_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    assert_eq!(ap.rr3_ap_capability(), Rr3ApBackend::NetworkManager);
    let st0 = ap.rr3_ap_state().unwrap();
    assert!(!st0.active, "初始未启动");
    assert_eq!(st0.backend, Rr3ApBackend::NetworkManager);

    ap.rr3_ap_start("RR3-TEST", "rock3robot").unwrap();
    let st1 = ap.rr3_ap_state().unwrap();
    assert!(st1.active, "启动后 ACTIVE=yes");
    assert_eq!(
        st1.ssid.map(|s| s.rr3_ssid_text_as_str().to_string()),
        Some("RR3-TEST".to_string())
    );

    ap.rr3_ap_stop().unwrap();
    assert!(!ap.rr3_ap_state().unwrap().active, "停止后回未激活");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ap_rej_weak_cred() {
    let dir = rr3_tmp_dir("cred");
    std::fs::create_dir_all(&dir).unwrap();
    let script = rr3_fake_nm(&dir, FAKE_NM);
    let ap = Rr3LinuxAp::rr3_linux_ap_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    assert!(matches!(
        ap.rr3_ap_start("RR3-TEST", "short").unwrap_err(),
        Rr3HalError::InvalidParam(_)
    ));
    assert!(matches!(
        ap.rr3_ap_start("", "rock3robot").unwrap_err(),
        Rr3HalError::InvalidParam(_)
    ));
    assert!(!ap.rr3_ap_state().unwrap().active, "拒绝时不启动");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ap_unsupported_explicit() {
    let dir = rr3_tmp_dir("unsup");
    std::fs::create_dir_all(&dir).unwrap();
    let script = rr3_fake_nm(&dir, "#!/bin/sh\nexit 1\n");
    let ap = Rr3LinuxAp::rr3_linux_ap_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    assert_eq!(ap.rr3_ap_capability(), Rr3ApBackend::Unsupported);
    assert!(matches!(
        ap.rr3_ap_start("RR3-TEST", "rock3robot").unwrap_err(),
        Rr3HalError::Unsupported("wifi-ap")
    ));
    assert!(matches!(
        ap.rr3_ap_state().unwrap_err(),
        Rr3HalError::Unsupported("wifi-ap")
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ap_upsert_args_has_ap_shape() {
    let args = rr3_ap_upsert_args("add", "wlan0", "RR3-TEST", "rock3robot");
    let s = args.join(" ");
    for key in [
        "con add",
        "type wifi",
        "ifname wlan0",
        "802-11-wireless.mode ap",
        "802-11-wireless-security.key-mgmt wpa-psk",
        "ipv4.method shared",
    ] {
        assert!(s.contains(key), "缺 {key}: {s}");
    }
    let m = rr3_ap_upsert_args("modify", "wlan0", "RR3-TEST", "rock3robot");
    assert_eq!(m[0..3], ["con", "modify", RR3_NM_AP_CON]);
    assert_eq!(rr3_ap_backend_name_probe(), "nm-hotspot");
}

fn rr3_ap_backend_name_probe() -> &'static str {
    Rr3ApBackend::NetworkManager.rr3_ap_backend_name()
}

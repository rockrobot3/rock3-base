// SPDX-License-Identifier: Apache-2.0
//! ota-confirm 正负夹具（S49-545，R3-b）：健康门/超时/boot_id 对账/幂等。

use super::*;
use serde_json::Value;

fn rr3_health_fixture(dir: &Path, good: bool) -> String {
    let phases = if good {
        ["running"; 6]
    } else {
        [
            "running", "running", "running", "running", "running", "degraded",
        ]
    };
    let modules: Vec<Value> = phases
        .iter()
        .enumerate()
        .map(|(i, p)| serde_json::json!({"name": format!("m{i}"), "phase": p}))
        .collect();
    let health_mods = modules.clone();
    let v = serde_json::json!({
        "panel_ok": true,
        "status": {"modules": modules},
        "health": {
            "modules": health_mods,
            "restart_exhausted": [],
            "watchdog_overruns": 0,
            "degraded": null,
        }
    });
    let p = dir.join(if good {
        "health_ok.json"
    } else {
        "health_bad.json"
    });
    std::fs::write(&p, v.to_string()).unwrap();
    p.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn rr3_conf_fixture(
    name: &str,
    phase: &str,
    rec_boot: &str,
) -> (std::path::PathBuf, String, String) {
    let dir = std::env::temp_dir().join(format!("rr3-confirm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dev = dir.join("env.bin");
    let mut env = bootenv::Rr3BootEnv::default();
    env.rr3_env_set("bootcmd", "run distro_bootcmd").unwrap();
    env.rr3_rollback_arm(3, "run rr3_alt").unwrap();
    std::fs::write(&dev, env.rr3_env_render(128).unwrap()).unwrap();
    let cfg = dir.join("fw_env.config");
    std::fs::write(&cfg, format!("{} 0x0 0x80\n", dev.display())).unwrap();
    let boot = dir.join("boot_id");
    std::fs::write(&boot, "new-boot-id\n").unwrap();
    let rec = format!("{}.ota-record", cfg.display());
    std::fs::write(
        &rec,
        format!("phase={phase}\nboot_id={rec_boot}\nslot=rr_b\nversion=0.0.8\n"),
    )
    .unwrap();
    (
        dir,
        cfg.to_string_lossy().into_owned(),
        boot.to_string_lossy().into_owned(),
    )
}

#[cfg(unix)]
#[test]
fn confirm_positive_and_idempotent() {
    let (dir, cfg, boot) = rr3_conf_fixture("ok", "armed", "old-boot-id");
    let hf = rr3_health_fixture(&dir, true);
    let args = vec![
        "--env".into(),
        cfg.clone(),
        "--boot-id-file".into(),
        boot,
        "--health-file".into(),
        hf,
        "--stable-sec".into(),
        "0".into(),
        "--timeout-sec".into(),
        "5".into(),
        "--poll-ms".into(),
        "1".into(),
    ];
    let msg = rr3_cmd_confirm(&args).unwrap();
    assert!(
        msg.contains("OTA 确认 PASS") && msg.contains("slot=rr_b"),
        "{msg}"
    );
    let dev = crate::bootconf_cmd::rr3_env_dev(Path::new(&cfg)).unwrap();
    let env = bootenv::rr3_env_read(&dev).unwrap();
    assert_eq!(env.rr3_env_get("upgrade_available"), Some("0"));
    assert_eq!(env.rr3_env_get("bootcount"), Some("0"));
    assert_eq!(env.rr3_env_get("bootlimit"), Some("3"));
    assert_eq!(env.rr3_env_get("altbootcmd"), Some("run rr3_alt"));
    let rec = rr3_record_load(&format!("{cfg}.ota-record")).unwrap();
    assert_eq!(rec.phase, RR3_RECORD_PHASE_CONFIRM);
    assert_eq!(rec.boot_id, "new-boot-id");
    let again = rr3_cmd_confirm(&args).unwrap();
    assert!(again.contains("幂等成功"), "{again}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn confirm_negative_gates() {
    let (dir, cfg, boot) = rr3_conf_fixture("neg", "armed", "old-boot-id");
    let bad = rr3_health_fixture(&dir, false);
    let base = |hf: &str| {
        vec![
            "--env".into(),
            cfg.clone(),
            "--boot-id-file".into(),
            boot.clone(),
            "--health-file".into(),
            hf.to_string(),
            "--stable-sec".into(),
            "0".into(),
            "--timeout-sec".into(),
            "0".into(),
            "--poll-ms".into(),
            "1".into(),
        ]
    };
    let (msg, code) = rr3_cmd_confirm(&base(&bad)).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("健康门超时") && msg.contains("m5"), "{msg}");
    let dev = crate::bootconf_cmd::rr3_env_dev(Path::new(&cfg)).unwrap();
    let env = bootenv::rr3_env_read(&dev).unwrap();
    assert_eq!(
        env.rr3_env_get("upgrade_available"),
        Some("1"),
        "负例不得解除回滚链"
    );
    assert_eq!(env.rr3_env_get("bootlimit"), Some("3"));
    assert_eq!(env.rr3_env_get("altbootcmd"), Some("run rr3_alt"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn confirm_boot_id_checks() {
    let (dir, cfg, boot) = rr3_conf_fixture("bootid", "confirming", "other-boot");
    let good = rr3_health_fixture(&dir, true);
    let args = vec![
        "--env".into(),
        cfg.clone(),
        "--boot-id-file".into(),
        boot.clone(),
        "--health-file".into(),
        good.clone(),
        "--stable-sec".into(),
        "0".into(),
        "--timeout-sec".into(),
        "1".into(),
        "--poll-ms".into(),
        "1".into(),
    ];
    let (msg, code) = rr3_cmd_confirm(&args).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("boot_id") && msg.contains("不匹配"), "{msg}");
    let rec = format!("{cfg}.ota-record");
    std::fs::write(
        &rec,
        "phase=armed\nboot_id=new-boot-id\nslot=rr_b\nversion=0.0.8\n",
    )
    .unwrap();
    let (msg, _) = rr3_cmd_confirm(&args).unwrap_err();
    assert!(msg.contains("尚未重启"), "{msg}");
    std::fs::remove_file(&rec).unwrap();
    let (msg, _) = rr3_cmd_confirm(&args).unwrap_err();
    assert!(msg.contains("升级记录"), "{msg}");
    let _ = std::fs::remove_dir_all(&dir);
}

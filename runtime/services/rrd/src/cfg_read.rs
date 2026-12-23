// SPDX-License-Identifier: Apache-2.0
//! 配置三态聚合读面（S40-3f）：对写口白名单键（domain armed/severe_mv、axis
//! current_ceil_ma）聚合给出 saved（落盘）/active（运行态快照）/pending（下次
//! boot 生效值 = saved），面板/CLI/产线同源消费；缺快照或读档失败 fail-closed
//! 点名，不造值。

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::axis::Rr3AxisFile;
use crate::contracts::Rr3ContractsSnapshot;
use crate::domain_write::{rr3_write_paths, Rr3DomainWritePaths};
use crate::profile::{rr3_profile_parse, Rr3Domain, Rr3Profile};
use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

/// ctl 臂入口：`rr3.ctl.cfg` 应答。
pub fn rr3_cfg_read_json() -> Value {
    let Some(snap) = crate::assembly::rr3_assembly_snap() else {
        return rr3_unavail("装配快照未在册（--manifest 调试路径无装配单），配置三态读面不可得");
    };
    let Some(truth) = crate::contracts::rr3_contracts_snap() else {
        return rr3_unavail("契约记账未在册（--manifest 调试路径），配置三态读面不可得");
    };
    rr3_cfg_render(snap, &truth)
}

fn rr3_unavail(reason: &str) -> Value {
    json!({ "available": false, "reason": reason })
}

fn rr3_cfg_render(
    snap: &crate::assembly::Rr3AssemblySnapshot,
    truth: &Rr3ContractsSnapshot,
) -> Value {
    match rr3_cfg_body(snap, truth) {
        Ok(v) => v,
        Err(reason) => rr3_unavail(&reason),
    }
}

fn rr3_cfg_body(
    snap: &crate::assembly::Rr3AssemblySnapshot,
    truth: &Rr3ContractsSnapshot,
) -> Result<Value, String> {
    let paths = rr3_write_paths(&truth.truth_set)?;
    let disk = rr3_disk_profile(&paths)?;
    let domains: Vec<Rr3Domain> = snap.profile.supplies.domains.clone();
    let mut entries = rr3_domain_entries(&disk, &domains);
    entries.extend(rr3_axis_entries(&paths, &disk, &snap.axis)?);
    let drift = entries.iter().filter(|e| e["in_sync"] == false).count();
    Ok(json!({
        "available": true,
        "profile": snap.profile_name,
        "count": entries.len(),
        "drift": drift,
        "entries": entries,
    }))
}

fn rr3_disk_profile(paths: &Rr3DomainWritePaths) -> Result<Rr3Profile, String> {
    let text = rr3_text_read(&paths.profile, RR3_TEXT_FILE_MAX)
        .map_err(|e| format!("读不到装配单 {}: {e}", paths.profile.display()))?;
    rr3_profile_parse(&text).map_err(|e| format!("装配单解析失败: {}", e.join("; ")))
}

fn rr3_entry(target: &str, name: &str, key: &str, saved: Value, active: Value) -> Value {
    let in_sync = saved == active;
    json!({
        "target": target,
        "name": name,
        "key": key,
        "saved": saved.clone(),
        "active": active,
        "pending": saved,
        "in_sync": in_sync,
    })
}

fn rr3_domain_entries(disk: &Rr3Profile, active: &[Rr3Domain]) -> Vec<Value> {
    let mut out = Vec::new();
    for a in active {
        let d = disk.supplies.domains.iter().find(|d| d.name == a.name);
        let saved_armed = d.map_or(Value::Null, |d| json!(d.armed));
        let saved_severe = d.map_or(Value::Null, |d| json!(d.severe_mv));
        out.push(rr3_entry(
            "domain",
            &a.name,
            "armed",
            saved_armed,
            json!(a.armed),
        ));
        out.push(rr3_entry(
            "domain",
            &a.name,
            "severe_mv",
            saved_severe,
            json!(a.severe_mv),
        ));
    }
    out
}

fn rr3_axis_entries(
    paths: &Rr3DomainWritePaths,
    disk: &Rr3Profile,
    active: &[Rr3AxisFile],
) -> Result<Vec<Value>, String> {
    let axis_dir = paths
        .wiring
        .parent()
        .map(|p| p.join("axis"))
        .ok_or_else(|| "接线档路径无父目录，轴目录不可推导".to_string())?;
    let machine = paths
        .wiring
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| "接线档路径无机型文件名".to_string())?;
    let pin_ids: BTreeSet<String> = disk.pins.iter().map(|p| p.rr3_pin_id()).collect();
    let mut out = Vec::new();
    for a in active {
        let inst = a.pin.rsplit('.').next().unwrap_or("");
        let path = axis_dir.join(format!("{machine}-{inst}.toml"));
        let saved = match crate::axis::rr3_act_profile_load(&path, &pin_ids) {
            Ok(Some(f)) => json!(f.profile.current_ceil_ma),
            Ok(None) => Value::Null,
            Err(errs) => {
                return Err(format!(
                    "读轴档 {} 失败: {}",
                    path.display(),
                    errs.join("; ")
                ))
            }
        };
        out.push(rr3_entry(
            "axis",
            inst,
            "current_ceil_ma",
            saved,
            json!(a.profile.current_ceil_ma),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = concat!(
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/testdata/profile_host_prefix.toml"
        )),
        "[bindings]\n\"act.servo\" = \"rr3-act\"\n\n[hardware]\nalsa_device = \"default\"\nlink_ifname = \"wlan0\"\n",
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/testdata/pin_servo_pan.toml"
        )),
        "\n[enabled_slots]\nrr3-act = [\"act.servo\", \"power.charger\"]\n\n[slots]\npresent = [\"act.servo\", \"power.charger\"]\n",
    );

    fn disk_paths(dir: &std::path::Path) -> Rr3DomainWritePaths {
        Rr3DomainWritePaths {
            profile: dir.join("rock3-profiles/test.toml"),
            slots: dir.join("slots.toml"),
            roles: dir.join("roles.toml"),
            devices: dir.join("devices.toml"),
            wiring: dir.join("machines/test.toml"),
            platform_dir: dir.join("soc"),
        }
    }

    #[test]
    fn entries_show_saved_active_pending() {
        let dir = std::env::temp_dir().join(format!("rr3-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rock3-profiles")).unwrap();
        std::fs::create_dir_all(dir.join("machines/axis")).unwrap();
        let saved_text = BASE.replace("severe_mv = 4400", "severe_mv = 4500");
        std::fs::write(dir.join("rock3-profiles/test.toml"), &saved_text).unwrap();
        let disk = rr3_profile_parse(&saved_text).unwrap();
        let active = rr3_profile_parse(BASE).unwrap();
        let entries = rr3_domain_entries(&disk, &active.supplies.domains);
        let armed = entries
            .iter()
            .find(|e| e["key"] == "armed")
            .expect("armed 条目");
        assert_eq!(armed["saved"], armed["active"]);
        assert_eq!(armed["in_sync"], true);
        let severe = entries
            .iter()
            .find(|e| e["key"] == "severe_mv")
            .expect("severe_mv 条目");
        assert_eq!(severe["saved"], 4500);
        assert_eq!(severe["active"], 4400);
        assert_eq!(severe["pending"], 4500);
        assert_eq!(severe["in_sync"], false);
        let paths = disk_paths(&dir);
        let axis = Rr3AxisFile {
            pin: "act.axis.pwm.pan".to_string(),
            profile: rr_hal_api::Rr3ActProfile {
                center_deg: 90,
                lo_deg: 60,
                hi_deg: 120,
                dir_sign: 1,
                slew_deg_s: 100,
                settle_ms: 200,
                hold: rr_hal_api::Rr3ActHold::Release,
                current_ceil_ma: 700,
                warmup_ms: 0,
                hard_stop: rr_hal_api::Rr3ActHardStop::Yes,
                calibrated: true,
                source: rr_hal_api::Rr3ActSource::Manual,
            },
        };
        let saved_axis = Rr3AxisFile {
            pin: "act.axis.pwm.pan".to_string(),
            profile: rr_hal_api::Rr3ActProfile {
                current_ceil_ma: 750,
                ..axis.profile
            },
        };
        std::fs::write(
            dir.join("machines/axis/test-pan.toml"),
            crate::axis::rr3_act_prof_toml(&saved_axis),
        )
        .unwrap();
        let a_entries = rr3_axis_entries(&paths, &disk, &[axis]).unwrap();
        assert_eq!(a_entries.len(), 1);
        assert_eq!(a_entries[0]["name"], "pan");
        assert_eq!(a_entries[0]["saved"], 750);
        assert_eq!(a_entries[0]["active"], 700);
        assert_eq!(a_entries[0]["pending"], 750);
        assert_eq!(a_entries[0]["in_sync"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

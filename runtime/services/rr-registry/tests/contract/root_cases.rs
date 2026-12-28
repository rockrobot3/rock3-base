// SPDX-License-Identifier: Apache-2.0
//! 装配单/档位档形状的判据帮手（从 `contract.rs` 根按职责拆出，判据一条不改）。
//!
//! 承接：供给表与预算段、[enabled_slots]/[slots].present 对账、platform.chip/tier
//! 钉值、S3 板侧十一键、[bindings] 逐项对账。`pub(super)` 供 crate root 引入，
//! 各 profile 子模块经 `use super::*` 取同一份——同一判据只有一处真值。

use super::str_list;

/// [supplies] 表在册 + 六个安全供给键逐一在册（default/distro 装配单共用），带回表续用
pub(super) fn supplies_keys(v: &toml::Value) -> &toml::Table {
    let supplies = v
        .get("supplies")
        .and_then(toml::Value::as_table)
        .expect("缺 [supplies]");
    for k in [
        "watchdog_present",
        "watchdog_timeout_ms",
        "watchdog_feeder",
        "tick_period_ms",
        "tick_jitter_ms",
        "safety_core_interval_ms",
    ] {
        assert!(supplies.contains_key(k), "缺 [supplies].{k}");
    }
    supplies
}

/// [supplies.budget]（校验⑩ 分母，批N2）全段 pin（host 机装配单共用）：
/// not_applicable 显式 true，数字预算键不得并存
pub(super) fn pin_budget(supplies: &toml::Table, what: &str) {
    let budget = supplies
        .get("budget")
        .and_then(toml::Value::as_table)
        .expect("缺 [supplies.budget]（校验⑩ 分母，批N2）");
    assert_eq!(
        budget.get("not_applicable").and_then(toml::Value::as_bool),
        Some(true),
        "{what} 档 budget 合法不适用必须显式 true"
    );
    for num_key in [
        "task_stack_budget_bytes",
        "heap_total_bytes",
        "heap_reserved_bytes",
    ] {
        assert!(
            budget.get(num_key).is_none(),
            "host 档 not_applicable = true 与数字预算键 {num_key} 并存（自相矛盾）"
        );
    }
}

/// [enabled_slots] 对账（default/distro 装配单共用）：覆盖模块集合 == rock3-modules/ 在册，
/// 每模块格位集合 == manifest provides（normal 格），引用格位全部在表
pub(super) fn enabled_slots_check(
    v: &toml::Value,
    manifests: &std::collections::BTreeMap<String, toml::Value>,
    table: &rr_registry::Rr3SlotTable,
) {
    let enabled_slots = v
        .get("enabled_slots")
        .and_then(toml::Value::as_table)
        .expect("缺 [enabled_slots]");
    let mut face_modules: Vec<&String> = enabled_slots.keys().collect();
    face_modules.sort();
    let mut manifest_modules: Vec<&String> = manifests.keys().collect();
    manifest_modules.sort();
    assert_eq!(
        face_modules, manifest_modules,
        "[enabled_slots] 覆盖的模块集合与 rock3-modules/ 漂移"
    );
    for (module, face) in enabled_slots {
        let mut slots: Vec<String> = face
            .as_array()
            .expect("enabled_slots 值必须是数组")
            .iter()
            .filter_map(toml::Value::as_str)
            .map(String::from)
            .collect();
        slots.sort();
        // manifest provides 可能含 placeholder/retired 格（模块"能提供"≠"装配单启用"），
        // 装配面只启用 normal 格；此处对 caps 做同口径过滤再判等。
        let mut caps: Vec<String> = str_list(&manifests[module], "provides.capabilities")
            .into_iter()
            .filter(|c| {
                let s = table.rr3_slot_status(c).unwrap_or_default();
                s != "placeholder" && s != "retired"
            })
            .collect();
        caps.sort();
        assert_eq!(
            slots, caps,
            "{module} 的 [enabled_slots] 与 manifest provides（normal 格）漂移"
        );
        for s in &slots {
            assert!(
                table.rr3_slot_contains(s),
                "[enabled_slots] 引用表外格位 {s}"
            );
        }
    }
}

/// platform.chip 断言（同板多机型共用）：档位所配 chip 必须与平台表登记一致
pub(super) fn assert_chip(v: &toml::Value, chip: &str, what: &str) {
    assert_eq!(
        v.get("platform")
            .and_then(|p| p.get("chip"))
            .and_then(toml::Value::as_str),
        Some(chip),
        "{what} chip 漂移（平台表选 rock3-hardware/soc/{chip}.toml）"
    );
}

/// platform.tier 钉值断言（七处 profile 同款）：消息各自点名机型档位
pub(super) fn assert_tier(v: &toml::Value, want: &str, msg: &str) {
    assert_eq!(
        v.get("platform")
            .and_then(|p| p.get("tier"))
            .and_then(toml::Value::as_str),
        Some(want),
        "{msg}"
    );
}

/// S3 板侧十一键真值（esp32s3-mini 与 pi4b-host-esp32s3 两处装配单同源：
/// 与 board/pins_s3.rs、main.rs 具名装配三方同值，漂移即红）
pub(super) fn s3_hardware_keys(hardware: &toml::Table, what: &str, why: &str) {
    for (k, expected) in [
        ("i2c_sda", "8"),
        ("i2c_scl", "9"),
        ("adc_rail_pin", "1"),
        ("uart2_tx", "41"),
        ("uart2_rx", "42"),
        ("ledc_pan", "4"),
        ("ledc_tilt", "5"),
        ("i2s_bclk", "6"),
        ("i2s_sd", "15"),
        ("i2s_ws", "7"),
        ("cred_store", "nvs:rr3"),
    ] {
        assert_eq!(
            hardware.get(k).and_then(toml::Value::as_str),
            Some(expected),
            "{what} hardware.{k} 漂移（{why}）"
        );
    }
}

/// 生产格位全集：非 base 且非 placeholder/retired（[slots].present 对账与
/// 未绑格位检查两处同款 filter 链，一份判据一份真值）
pub(super) fn normal_slots(table: &rr_registry::Rr3SlotTable) -> Vec<String> {
    table
        .rr3_slot_names()
        .into_iter()
        .filter(|n| table.rr3_slot_layer(n).as_deref() != Some("base"))
        .filter(|n| {
            let s = table.rr3_slot_status(n).unwrap_or_default();
            s != "placeholder" && s != "retired"
        })
        .collect()
}

/// 装配单 [slots].present 的字符串集（缺段/缺键 expect 点名，不静默放空）
pub(super) fn present_of(v: &toml::Value) -> Vec<String> {
    v.get("slots")
        .and_then(|s| s.get("present"))
        .and_then(toml::Value::as_array)
        .expect("缺 [slots].present")
        .iter()
        .filter_map(toml::Value::as_str)
        .map(String::from)
        .collect()
}

/// [bindings] 逐项对账底座（default/distro 与 esp32-mini 两处装配单同款）：
/// provider 字符串化 + 格位在册 + 非基础层 + provider 确实 provides 该格位，
/// 返回 (格位, provider) 序列由调用方按各自形状对账
pub(super) fn bindings_walk<'a>(
    bindings: &'a toml::Table,
    table: &rr_registry::Rr3SlotTable,
    manifests: &std::collections::BTreeMap<String, toml::Value>,
) -> Vec<(&'a str, &'a str)> {
    let mut bound = Vec::new();
    for (slot, provider) in bindings {
        let provider = provider
            .as_str()
            .unwrap_or_else(|| panic!("bindings.{slot} 非字符串"));
        assert!(
            table.rr3_slot_contains(slot),
            "bindings 引用表外格位 {slot}"
        );
        assert_ne!(
            table.rr3_slot_layer(slot).unwrap(),
            "base",
            "基础层格位 {slot} 由基座内建承载，不得绑定模块"
        );
        if provider == "firmware" {
            bound.push((slot.as_str(), provider));
            continue;
        }
        let m = manifests
            .get(provider)
            .unwrap_or_else(|| panic!("bindings.{slot} 绑到不在册模块 {provider}"));
        assert!(
            str_list(m, "provides.capabilities")
                .iter()
                .any(|c| c == slot),
            "{provider} 的 manifest 未 provides 被绑格位 {slot}"
        );
        bound.push((slot.as_str(), provider));
    }
    bound
}

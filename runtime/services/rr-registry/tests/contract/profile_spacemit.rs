// SPDX-License-Identifier: Apache-2.0
//! K1/K3 数据面演练档（批919 + S31）：`rock3-profiles/reference/spacemit-{k1,k3}.toml`
//! 的形状钉。
//!
//! 命题：平台事实表 soc/spacemit-{k1,k3}.toml 由各档 [platform].chip 引用进装载门
//! （rrd spacemit_boot_drill / spacemit_k3_drill 为装载期侧，本文件为 CI 全集层侧）。
//! 演练实例口径：只走软件层（cognition 四格，brain 单模块）——真板末梢（act/audio/ui/net）
//! 如实不启用，不虚构引脚与链路真值。形状漂移即红。

use super::*;

/// 档基线：schema 5 / host 全承载 / 平台表 / distro 快路轨 / [runtime] 两键。
fn k_basics(v: &toml::Value, name: &str, chip: &str) {
    assert_eq!(
        v.get("schema_version").and_then(toml::Value::as_integer),
        Some(5),
        "{name} schema_version 漂移"
    );
    assert_tier(v, "host", &format!("{name} 档位漂移（Linux 底座 = host）"));
    assert_chip(v, chip, name);
    assert_eq!(
        v.get("os")
            .and_then(|o| o.get("route"))
            .and_then(toml::Value::as_str),
        Some("distro"),
        "{name} route 漂移（riscv64 运行镜像属发行版快路轨）"
    );
    let runtime = v
        .get("runtime")
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("{name} 缺 [runtime]（rrd 运行参数段，批N5 件二）"));
    assert_eq!(
        runtime
            .get("log_ring_cap")
            .and_then(toml::Value::as_integer),
        Some(512),
        "{name} 缺 [runtime].log_ring_cap 或漂移"
    );
    assert_eq!(
        runtime.get("hal_backend").and_then(toml::Value::as_str),
        Some("linux"),
        "{name} hal_backend 漂移（host 档全局 linux，P0-3 根因门）"
    );
}

/// 供给面：六安全键 + host 档 budget 显式不适用 + rail5v 单域演练位
/// （armed=false 未武装、evidence=none、绑定引用位显式 none）。
fn k_supplies(v: &toml::Value, name: &str) {
    let supplies = supplies_keys(v);
    assert_eq!(
        supplies
            .get("watchdog_feeder")
            .and_then(toml::Value::as_str),
        Some("rrd"),
        "{name} watchdog_feeder 漂移（host 档由 rrd 喂）"
    );
    pin_budget(supplies, name);
    let domains = supplies
        .get("domain")
        .and_then(toml::Value::as_array)
        .unwrap_or_else(|| panic!("{name} 缺 [[supplies.domain]]"));
    assert_eq!(
        domains.len(),
        1,
        "{name} 电力域应恰 rail5v 单域（最小事实集）"
    );
    let d = &domains[0];
    assert_eq!(
        d.get("name").and_then(toml::Value::as_str),
        Some("rail5v"),
        "{name} 电力域名漂移"
    );
    assert_eq!(
        d.get("armed").and_then(toml::Value::as_bool),
        Some(false),
        "{name} rail5v 未标定即不武装（演练实例，armed 必须为 false）"
    );
    for k in ["sense", "current_sense", "switch", "evidence"] {
        assert_eq!(
            d.get(k).and_then(toml::Value::as_str),
            Some("none"),
            "{name} rail5v.{k} 绑定引用位须显式 none（无测点/无开关）"
        );
    }
}

/// 绑定面：恰 cognition 四格 → rr3-brain；引用格 tier_scope 含 host（L-10）。
fn k_bindings(v: &toml::Value, table: &rr_registry::Rr3SlotTable, name: &str) {
    let bindings = v
        .get("bindings")
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("{name} 缺 [bindings]"));
    assert_eq!(bindings.len(), 4, "{name} 绑定面应恰 cognition 四格");
    for slot in [
        "cognition.dialog",
        "cognition.asr",
        "cognition.llm",
        "cognition.tts",
    ] {
        assert_eq!(
            bindings.get(slot).and_then(toml::Value::as_str),
            Some("rr3-brain"),
            "{name} bindings.{slot} 漂移"
        );
        let scope = table.rr3_slot_tier_scope(slot).unwrap_or_default();
        assert!(
            scope.iter().any(|t| t == "host"),
            "{name}（host 档）引用格 {slot} 的 tier_scope = {scope:?} 不含 host（L-10）"
        );
    }
}

/// 一致面：enabled_slots/present/bindings 三源一致（恰四格升序）+ 无末梢面
/// （无 [[pin]]、无 [hardware]——真板到货后扩充时随批改本断言）。
fn k_consistency(v: &toml::Value, table: &rr_registry::Rr3SlotTable, name: &str) {
    let enabled = v
        .get("enabled_slots")
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("{name} 缺 [enabled_slots]"));
    assert_eq!(
        enabled.keys().cloned().collect::<Vec<_>>(),
        vec!["rr3-brain".to_string()],
        "{name} enabled_slots 应恰 rr3-brain 单模块"
    );
    let present = present_of(v);
    assert_eq!(
        present,
        vec![
            "cognition.asr".to_string(),
            "cognition.dialog".to_string(),
            "cognition.llm".to_string(),
            "cognition.tts".to_string(),
        ],
        "{name} 在位声明漂移（恰 cognition 四格、升序）"
    );
    for s in &present {
        assert!(
            table.rr3_slot_contains(s) && table.rr3_slot_layer(s).as_deref() == Some("cognition"),
            "[slots].present 格位 {s} 必须在册且为 cognition 层"
        );
    }
    assert!(
        v.get("pin").is_none(),
        "{name} 不得出现 [[pin]]（演练实例无引脚末梢，真板到货随实录落册）"
    );
    assert!(
        v.get("hardware").is_none(),
        "{name} 不得出现 [hardware]（alsa/link 真值待真板实测，不虚构）"
    );
}

fn spacemit_shape(rel: &str, chip: &str) {
    let root = repo_root();
    let table = rr_registry::rr3_slot_parse(&slots_toml());
    let text = std::fs::read_to_string(root.join(rel))
        .unwrap_or_else(|_| panic!("{rel} 必须存在（批919/S31）"));
    let v: toml::Value = toml::from_str(&text).unwrap_or_else(|_| panic!("{rel} 必须可解析"));
    k_basics(&v, chip, chip);
    k_supplies(&v, chip);
    k_bindings(&v, &table, chip);
    k_consistency(&v, &table, chip);
}

#[test]
fn spacemit_k1_shape() {
    spacemit_shape("rock3-profiles/reference/spacemit-k1.toml", "spacemit-k1");
}

#[test]
fn spacemit_k3_shape() {
    spacemit_shape("rock3-profiles/reference/spacemit-k3.toml", "spacemit-k3");
}

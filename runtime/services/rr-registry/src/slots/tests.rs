// SPDX-License-Identifier: Apache-2.0
//! slots 单测（文件头：本文件只放测试，生产面在 `../slots.rs`）。
//!
//! 拆分动因（批891）：生产面 210 行、内联测试自 211 行起，按仓内同形
//! （file + 同名目录）搬出；include_str 相对基准随之多一级。

use super::*;

// include_str! 以本文件所在目录为基准：src/slots → src → rr-registry → runtime → base → 仓库根
const CONTRACT: &str = include_str!("../../../../../../rock3-contracts/capability/slots.toml");

/// 契约必须解析成 23 格，三层分布 7/12/4（与 contract.rs 的形状 pin 同源、彼此独立）
#[test]
fn contract_text_shape() {
    let table = rr3_slot_parse(CONTRACT);
    assert_eq!(table.slots.len(), 23, "契约格位数");
    assert!(!table.rr3_slot_is_empty());
    assert_eq!(table.rr3_slot_base().len(), 7, "基础层格数");
    assert!(table.rr3_slot_contains("audio.capture"));
    assert!(table.rr3_slot_contains("bus.rpc"));
    assert!(!table.rr3_slot_contains("audio"), "单段名不是格位");
    assert_eq!(
        table.rr3_slot_layer("cognition.dialog").as_deref(),
        Some("cognition")
    );
    // C17 三态轴：占位格显式标记，其余 18 格 normal
    assert_eq!(
        table.rr3_slot_status("sensor.env").as_deref(),
        Some("placeholder")
    );
    assert_eq!(
        table.rr3_slot_status("sensor.imu").as_deref(),
        Some("placeholder")
    );
    // MC-9 裁定 (a)：bt 骨架不 claim 射频，格台账同步记占位（数据位，非脚本豁免）
    assert_eq!(
        table.rr3_slot_status("net.bt").as_deref(),
        Some("placeholder")
    );
    assert_eq!(
        table.rr3_slot_status("act.servo").as_deref(),
        Some("normal")
    );
    // C17 适用性轴：base-bus 四格 bare 不适用（ADR-0012 增补注记），其余全档
    assert_eq!(
        table.rr3_slot_tier_scope("bus.publish"),
        Some(vec!["host".to_string(), "rtos".to_string()])
    );
    assert_eq!(
        table.rr3_slot_tier_scope("net.online"),
        Some(vec!["host".to_string(), "rtos".to_string()])
    );
    assert_eq!(
        table.rr3_slot_tier_scope("power.battery"),
        Some(vec![
            "host".to_string(),
            "rtos".to_string(),
            "bare".to_string()
        ])
    );
    // 批N2 件二（ADR-0021 裁定 2）：power.rail/power.budget 基础层 append，三档全在
    assert!(table.rr3_slot_contains("power.rail"));
    assert!(table.rr3_slot_contains("power.budget"));
    assert_eq!(
        table.rr3_slot_tier_scope("power.rail"),
        Some(vec![
            "host".to_string(),
            "rtos".to_string(),
            "bare".to_string()
        ])
    );
    assert_eq!(
        table.rr3_slot_tier_scope("power.budget"),
        Some(vec![
            "host".to_string(),
            "rtos".to_string(),
            "bare".to_string()
        ])
    );
    assert_eq!(
        table.rr3_slot_tier_scope("act.servo"),
        Some(vec![
            "host".to_string(),
            "rtos".to_string(),
            "bare".to_string()
        ])
    );
    assert!(
        table.rr3_slot_check().is_empty(),
        "{:?}",
        table.rr3_slot_check()
    );
}

/// 坏文本给空表，空表必须报错（fail-open 护栏）
#[test]
fn unparsable_not_port() {
    let table = rr3_slot_parse("this = is not = valid = toml");
    assert!(table.rr3_slot_is_empty());
    assert!(!table.rr3_slot_check().is_empty());
}

/// 形状检查复用 capability 规则函数：非法名与非法层都被同一条门抓出
#[test]
fn shape_check_rule() {
    let bad = rr3_slot_parse(
        r#"
[[slot]]
name = "Bus.Publish"
layer = "base"
status = "normal"
tier_scope = ["host"]
[[slot]]
name = "audio.capture"
layer = "telepathy"
status = "normal"
tier_scope = ["host"]
"#,
    );
    let errs = bad.rr3_slot_check();
    assert!(
        errs.iter().any(|e| e.contains("capability 非法")),
        "{errs:?}"
    );
    assert!(errs.iter().any(|e| e.contains("layer 非法")), "{errs:?}");
}

/// C17 新键的反向断言：缺 status / 非法 status / 缺 tier_scope / 非法档名逐条点名
#[test]
fn status_tier_named() {
    let bad = rr3_slot_parse(
        r#"
[[slot]]
name = "audio.capture"
layer = "body"
tier_scope = ["host"]
[[slot]]
name = "audio.vad"
layer = "body"
status = "deprecated"
tier_scope = ["host"]
[[slot]]
name = "act.servo"
layer = "body"
status = "normal"
[[slot]]
name = "act.led"
layer = "body"
status = "normal"
tier_scope = ["host", "quantum"]
"#,
    );
    let errs = bad.rr3_slot_check();
    assert!(
        errs.iter()
            .any(|e| e.contains("audio.capture 缺 status 登记")),
        "{errs:?}"
    );
    assert!(
        errs.iter().any(|e| e.contains("audio.vad 的 status 非法")),
        "{errs:?}"
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("act.servo 缺 tier_scope 登记")),
        "{errs:?}"
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("act.led 的 tier_scope 含非法档 quantum")),
        "{errs:?}"
    );
}

/// 批639 类型门：非字符串标量与非数组/含非串项的 tier_scope 都点名，
/// 不静默折成缺省、不冒充"缺登记"、也不静默丢弃。
#[test]
fn scope_typed() {
    let bad = rr3_slot_parse(
        r#"
[[slot]]
name = "audio.capture"
layer = "body"
status = "normal"
tier_scope = "host"
[[slot]]
name = "audio.vad"
layer = "body"
status = "normal"
tier_scope = ["host", 1]
[[slot]]
name = "audio.playback"
layer = 7
status = 3
tier_scope = ["host"]
"#,
    );
    let errs = bad.rr3_slot_check();
    let named = |s: &str| errs.iter().any(|e| e.contains(s));
    assert!(
        named("audio.capture 的 tier_scope 形状非法: \"host\""),
        "{errs:?}"
    );
    assert!(named("audio.vad 的 tier_scope 形状非法: 1"), "{errs:?}");
    assert!(named("audio.playback 的 layer 非法: 7"), "{errs:?}");
    assert!(named("audio.playback 的 status 非法: 3"), "{errs:?}");
    assert!(
        !named("缺 tier_scope 登记") && !named("缺 status 登记"),
        "类型错不得冒充缺登记: {errs:?}"
    );
}

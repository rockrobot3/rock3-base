// SPDX-License-Identifier: Apache-2.0
//! devices 单测（文件头：本文件只放测试，生产面在 `devices.rs`）。
//!
//! 拆分动因（批779）：`devices.rs` 440 行逼近 500 行门；纯移位，判据不变。
//! `include_str!` 路径按本文件所在目录（`src/devices/`）比原文件多一层。

use super::*;

// include_str! 以本文件所在目录为基准：src/devices → src → rr-registry → runtime → base → 仓库根
const CONTRACT: &str = include_str!("../../../../../../rock3-contracts/capability/devices.toml");

/// 契约必须解析成 6 条器件，逐条点名断言（与 contract.rs 的形状 pin 同源、彼此独立）
#[test]
fn contract_text_shape() {
    let table = rr3_dev_parse(CONTRACT);
    assert_eq!(
        table.devices.len(),
        6,
        "契约器件数（批N3 件八起 SHTC3/ICM-42688 演练行，现役六条）"
    );
    assert_eq!(
        table.rr3_dev_names(),
        vec!["ICM-42688", "INA219", "MAX7219", "SG90", "SHTC3", "SSD1306"]
    );
    assert!(table.rr3_dev_contains("SSD1306"));
    assert!(!table.rr3_dev_contains("INMP441"), "bus 词表未扩，不在册");
    // mate 集（⑦-d 判定集）：INA219 直连缺省不进集
    let mates = table.rr3_dev_mates();
    assert_eq!(mates.len(), 3, "{mates:?}");
    assert!(mates.contains("SG90-3P"));
    assert!(mates.contains("0.96in-OLED-FPC"));
    assert!(mates.contains("MAX7219-DIP24"));
    assert!(!mates.contains("none"));
    // peak_ma 与 id_reg（⑨ 的事实源 / L-14 的数据源）
    assert_eq!(table.rr3_dev_peak_ma("SG90"), Some(700));
    assert_eq!(table.rr3_dev_peak_ma("INA219"), Some(1));
    // mate → peak 索引（⑦-c1 额定加总的峰值事实源，批N5 件五）：三 mate 对
    // 三器件；INA219 直连缺省不进索引
    let peak_by_mate = table.rr3_dev_peak_by_mate();
    assert_eq!(peak_by_mate.len(), 3, "{peak_by_mate:?}");
    assert_eq!(peak_by_mate.get("SG90-3P"), Some(&700));
    assert_eq!(peak_by_mate.get("0.96in-OLED-FPC"), Some(&20));
    assert_eq!(peak_by_mate.get("MAX7219-DIP24"), Some(&330));
    assert!(!peak_by_mate.contains_key("none"));
    // 契约形状自检：真契约必须全绿
    assert!(table.rr3_dev_check().is_empty());
}

/// 解析失败给空表，空表是契约事故——check 点名不静默放行
#[test]
fn unparsable_fatal() {
    assert!(rr3_dev_parse("not [ toml").devices.is_empty());
    let errs = rr3_dev_parse("").rr3_dev_check();
    assert_eq!(errs.len(), 1);
    assert!(errs[0].contains("器件表为空"), "{errs:?}");
}

/// 形状反例：bus 越域 / I2C 缺地址集 / baud_ok 缺 / peak_ma ≤ 0 逐条点名
#[test]
fn shape_errors_named() {
    let table = rr3_dev_parse(
        r#"
[[device]]
model = "X1"
bus = "i2s"
peak_ma = 10
baud_ok = [1]

[[device]]
model = "X2"
bus = "i2c"
baud_ok = [100000]
peak_ma = 10

[[device]]
model = "X3"
bus = "spi"
addrs = ["0x40"]
baud_ok = [1]
peak_ma = 0

[[device]]
model = "X4"
bus = "spi"
peak_ma = 10
"#,
    );
    let errs = table.rr3_dev_check();
    assert_eq!(errs.len(), 4, "{errs:?}");
    assert!(errs
        .iter()
        .any(|e| e.contains("X1") && e.contains("bus 非法")));
    assert!(errs
        .iter()
        .any(|e| e.contains("X2") && e.contains("addrs 为空")));
    assert!(errs
        .iter()
        .any(|e| e.contains("X3") && e.contains("peak_ma")));
    assert!(errs
        .iter()
        .any(|e| e.contains("X4") && e.contains("baud_ok 为空")));
}

/// 批640 类型门：非字符串/非整数与数组项坏形都点名，不静默丢弃、
/// 不冒充"为空/缺失"（与格位表/主题 status 同一口径）。
#[test]
fn device_typed() {
    let table = rr3_dev_parse(
        r#"
[[device]]
model = "X1"
bus = 5
addrs = "0x40"
baud_ok = [100000, "400000"]
peak_ma = "700"

[[device]]
model = "X2"
bus = "i2c"
addrs = [64]
baud_ok = [100000]
peak_ma = 10
"#,
    );
    let errs = table.rr3_dev_check();
    let named = |s: &str| errs.iter().any(|e| e.contains(s));
    assert!(named("device X1 的 bus 非法: 5"), "{errs:?}");
    assert!(
        named("device X1 的 addrs 应为字符串数组（实为 \"0x40\"）"),
        "{errs:?}"
    );
    assert!(
        named("device X1 的 baud_ok 含非整数项 \"400000\""),
        "{errs:?}"
    );
    assert!(
        named("device X1 的 peak_ma 应为整数（实为 \"700\"）"),
        "{errs:?}"
    );
    assert!(named("device X2 的 addrs 含非字符串项 64"), "{errs:?}");
    assert!(
        !named("addrs 为空") && !named("baud_ok 为空") && !named("peak_ma 缺失或 ≤ 0"),
        "类型错不得冒充为空/缺失: {errs:?}"
    );
}

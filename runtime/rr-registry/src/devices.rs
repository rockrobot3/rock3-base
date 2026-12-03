// SPDX-License-Identifier: Apache-2.0
//! 器件型号词表（增补轮六 §4.1b）：`contracts/devices.toml` 的集合视图。
//!
//! 生产真相只有 `contracts/devices.toml`。本文件实现它的装载与形状检查：
//! `wire.mate` 对账（校验⑦-d 的 mate 集判定源）、`peak_ma` 与件 demands 互校
//! （校验⑨，批N2）、器件级在位探测的 `id_reg` 数据源（§12.1/L-14）都查这张表。
//! 装载期不认具体器件型号（D10a）不与本章冲突：装载期只查 mate 外键闭合，
//! 型号能力（addrs/baud_ok）在探测期与出厂自检消费。空器件表是契约事故，
//! 不是放行许可证。
//!
//! 与 roles.rs 同型：解析失败给空表（`rr3_dev_check` 点名"表为空"）；
//! 跨表判等不在此处（⑦-d 的另一侧真值是 rrd 装载链手里的 wiring 数据，
//! 由调用方携带判定）。

use std::collections::{BTreeMap, BTreeSet};
use toml::Value;

/// 合法 bus 词域（devices.toml 字段语义列，封闭集；I2S 不在其列——INMP441 等
/// 板侧拾音器件待 bus 词表扩（契约级变更）再收）
pub const RR3_DEVICE_BUSES: [&str; 6] = ["i2c", "spi", "vspi", "1wire", "adc", "pwm"];

/// 一条器件的登记面
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3DeviceEntry {
    bus: String,
    addrs: Vec<String>,
    baud_ok: Vec<i64>,
    /// 器件级在位探测寄存器 (地址, 期望读回值)；缺省 = 无 ID 寄存器，
    /// 探测面只允许 {reachable, absent}（不得冒充"在位"，devices.toml 注记）。
    /// 解析失败（缺 addr/expect 或类型不合）按缺省收——探测面退化到
    /// reachable/absent 是安全方向（永不假报"在位"），形状真相由 CI 契约
    /// 测试的 id_reg pin 钉住。
    id_reg: Option<(i64, i64)>,
    peak_ma: i64,
    mate: String,
    /// 条目内类型/形状缺陷（非数组、含非字符串/非整数项的原值渲染）；
    /// 空 = 形状合法。形状错不冒充"为空/缺失"，由 `rr3_dev_check` 逐条点名。
    shape: Vec<String>,
}

/// 一册器件表（不可变快照）：型号名 → 登记面
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rr3DeviceTable {
    devices: BTreeMap<String, Rr3DeviceEntry>,
}

/// 解析一份器件表文本（生产契约与测试叠加同构，共用同一解析器，不写第二套）。
/// 解析失败给空表（`rr3_dev_check` 会点名"表为空"，fail-closed 护栏同 roles）。
pub fn rr3_dev_parse(text: &str) -> Rr3DeviceTable {
    let Ok(root) = toml::from_str::<Value>(text) else {
        return Rr3DeviceTable::default();
    };
    let mut table = Rr3DeviceTable::default();
    for d in root
        .get("device")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_table)
    {
        let Some((model, entry)) = rr3_dev_one(d) else {
            continue;
        };
        table.devices.insert(model.to_string(), entry);
    }
    table
}

/// 单条 `[[device]]`：model 必填（缺省整条不收），其余键按各自缺省收；
/// 类型/形状缺陷记入 `shape` 交 `rr3_dev_check` 点名（不静默折缺省）。
fn rr3_dev_one(d: &toml::Table) -> Option<(&str, Rr3DeviceEntry)> {
    let model = d.get("model").and_then(Value::as_str)?;
    let (addrs, addr_shape) = rr3_dev_str_items(d, "addrs");
    let (baud_ok, baud_shape) = rr3_dev_int_items(d, "baud_ok");
    let (peak_ma, peak_shape) = rr3_dev_peak(d);
    let entry = Rr3DeviceEntry {
        bus: rr3_dev_text(d, "bus"),
        addrs,
        baud_ok,
        id_reg: rr3_dev_id_reg(d),
        peak_ma,
        mate: rr3_dev_text(d, "mate"),
        shape: [addr_shape, baud_shape, peak_shape]
            .into_iter()
            .flatten()
            .collect(),
    };
    Some((model, entry))
}

/// 取标量键文本：缺键给空串；非字符串按 TOML 原值渲染（值域门按同一文本点名）。
fn rr3_dev_text(d: &toml::Table, key: &str) -> String {
    d.get(key)
        .map(crate::validate::rr3_toml_text)
        .unwrap_or_default()
}

/// 字符串数组键：缺键/空数组给空集；非数组/含非字符串项记形状缺陷（不静默丢弃）。
fn rr3_dev_str_items(d: &toml::Table, key: &str) -> (Vec<String>, Option<String>) {
    let Some(v) = d.get(key) else {
        return (Vec::new(), None);
    };
    let Some(items) = v.as_array() else {
        return (
            Vec::new(),
            Some(format!("{key} 应为字符串数组（实为 {v}）")),
        );
    };
    let good = items.iter().filter_map(Value::as_str).map(str::to_string);
    let bad: Vec<String> = items
        .iter()
        .filter(|i| i.as_str().is_none())
        .map(ToString::to_string)
        .collect();
    let shape = (!bad.is_empty()).then(|| format!("{key} 含非字符串项 {}", bad.join("/")));
    (good.collect(), shape)
}

/// 整数数组键（baud_ok）：非数组/含非整数项记形状缺陷（不静默丢弃）。
fn rr3_dev_int_items(d: &toml::Table, key: &str) -> (Vec<i64>, Option<String>) {
    let Some(v) = d.get(key) else {
        return (Vec::new(), None);
    };
    let Some(items) = v.as_array() else {
        return (Vec::new(), Some(format!("{key} 应为整数数组（实为 {v}）")));
    };
    let good = items.iter().filter_map(Value::as_integer);
    let bad: Vec<String> = items
        .iter()
        .filter(|i| i.as_integer().is_none())
        .map(ToString::to_string)
        .collect();
    let shape = (!bad.is_empty()).then(|| format!("{key} 含非整数项 {}", bad.join("/")));
    (good.collect(), shape)
}

/// peak_ma：非整数按 0 收并记形状缺陷；缺键不记（交由 `≤ 0` 判据点名"缺失"）。
fn rr3_dev_peak(d: &toml::Table) -> (i64, Option<String>) {
    let Some(v) = d.get("peak_ma") else {
        return (0, None);
    };
    match v.as_integer() {
        Some(n) => (n, None),
        None => (0, Some(format!("peak_ma 应为整数（实为 {v}）"))),
    }
}

/// 器件级在位探测寄存器 `id_reg = { addr, expect }`：缺键/类型不合按缺省收。
fn rr3_dev_id_reg(d: &toml::Table) -> Option<(i64, i64)> {
    d.get("id_reg").and_then(Value::as_table).and_then(|t| {
        t.get("addr")
            .and_then(Value::as_integer)
            .zip(t.get("expect").and_then(Value::as_integer))
    })
}

impl Rr3DeviceTable {
    pub fn rr3_dev_is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// 查册：型号是否在册（门 o 的判定入口，§8 待建）
    pub fn rr3_dev_contains(&self, model: &str) -> bool {
        self.devices.contains_key(model)
    }

    pub fn rr3_dev_names(&self) -> Vec<String> {
        self.devices.keys().cloned().collect()
    }

    /// 器件峰值电流（校验⑨ 与件 demands.peak_ma 互校的分母侧事实源，批N2 消费）
    pub fn rr3_dev_peak_ma(&self, model: &str) -> Option<i64> {
        self.devices.get(model).map(|e| e.peak_ma)
    }

    /// 全表 mate 集（校验⑦-d 的判定集）：wire.mate 必须落在其中，"none" 是
    /// 直连无对端的合法显式值（由调用方先剥）。空 mate（INA219 排针直连类
    /// 缺省）不进集——它不是可对账的对端型号。
    pub fn rr3_dev_mates(&self) -> BTreeSet<String> {
        self.devices
            .iter()
            .filter(|(_, e)| !e.mate.is_empty())
            .map(|(_, e)| e.mate.clone())
            .collect()
    }

    /// 全表 mate → peak_ma 索引（校验⑦-c1 额定加总的峰值事实源——自检时点判，
    /// 批N5 件五）：按对端连接器型号查器件峰值。同一 mate 多器件在册取最大值
    /// （连接器口径的保守取法——对端可能接其中任一器件）；空 mate（直连缺省类）
    /// 不进索引，与 [`Self::rr3_dev_mates`] 同一收账口径。映射自同一份
    /// 装载表，非第二真值点。
    pub fn rr3_dev_peak_by_mate(&self) -> BTreeMap<String, i64> {
        let mut out: BTreeMap<String, i64> = BTreeMap::new();
        for e in self.devices.values() {
            if e.mate.is_empty() {
                continue;
            }
            out.entry(e.mate.clone())
                .and_modify(|p| *p = (*p).max(e.peak_ma))
                .or_insert(e.peak_ma);
        }
        out
    }

    /// 自身形状检查：非空 + bus 词域封闭 + I2C 类必带地址集 + baud_ok/peak_ma
    /// 必填（峰值 0 会让校验⑨ 恒过 = 假账）。mate 可缺省（直连类器件）。
    /// addrs/baud_ok 的**取值域**（地址是否合法、速率是否可达）是探测期与
    /// 出厂自检的判据（坑 7：装载期不认），本检查只管形状。
    pub fn rr3_dev_check(&self) -> Vec<String> {
        if self.rr3_dev_is_empty() {
            return vec!["器件表为空：必须至少登记一个 [[device]]（增补轮六 §4.1b）".to_string()];
        }
        let mut errs = Vec::new();
        for (model, e) in &self.devices {
            rr3_dev_entry_errs(model, e, &mut errs);
        }
        errs
    }
}

/// 单条器件的形状错误（逐条点名，文案与判据次序不变）。
fn rr3_dev_entry_errs(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    for s in &e.shape {
        errs.push(format!("device {model} 的 {s}"));
    }
    rr3_dev_id_errs(model, e, errs);
    rr3_dev_addr_errs(model, e, errs);
    rr3_dev_baud_err(model, e, errs);
    rr3_dev_peak_err(model, e, errs);
}

impl Rr3DeviceEntry {
    /// 该键是否已有形状缺陷点名（形状错不再冒充"为空/缺失"）。
    fn rr3_dev_shape_named(&self, key: &str) -> bool {
        self.shape.iter().any(|s| s.starts_with(key))
    }
}

/// model 非空 + bus 在册。
fn rr3_dev_id_errs(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    if model.is_empty() {
        errs.push("device 的 model 缺失或为空".to_string());
    }
    rr3_dev_bus_err(model, e, errs);
}

/// bus 在册（封闭词域）。
fn rr3_dev_bus_err(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    if !RR3_DEVICE_BUSES.contains(&e.bus.as_str()) {
        errs.push(format!(
            "device {model} 的 bus 非法: {}（封闭词域 {RR3_DEVICE_BUSES:?}）",
            e.bus
        ));
    }
}

/// I2C 类地址集必填 + 地址项非空（形状错不冒充"为空"）。
fn rr3_dev_addr_errs(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    if rr3_dev_bus_blank(e) && !e.rr3_dev_shape_named("addrs") {
        errs.push(format!(
            "device {model} 是 I2C 类但 addrs 为空（合法地址集必填——装机写集外地址即红）"
        ));
    }
    rr3_dev_addrs_each(model, e, errs);
}

/// 地址集逐项非空。
fn rr3_dev_addrs_each(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    for a in &e.addrs {
        if a.is_empty() {
            errs.push(format!("device {model} 的 addrs 含空串"));
        }
    }
}

/// I2C 类却无地址集（地址集必填的判据前件）。
fn rr3_dev_bus_blank(e: &Rr3DeviceEntry) -> bool {
    e.bus == "i2c" && e.addrs.is_empty()
}

/// baud_ok 非空（形状错不冒充"为空"）。
fn rr3_dev_baud_err(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    if e.baud_ok.is_empty() && !e.rr3_dev_shape_named("baud_ok") {
        errs.push(format!(
            "device {model} 的 baud_ok 为空（速率取值域必填——坑 7 的落点，不在册即拒 boot）"
        ));
    }
}

/// peak_ma 为正（类型错不冒充"缺失或 ≤ 0"）。
fn rr3_dev_peak_err(model: &str, e: &Rr3DeviceEntry, errs: &mut Vec<String>) {
    if e.peak_ma <= 0 && !e.rr3_dev_shape_named("peak_ma") {
        errs.push(format!(
            "device {model} 的 peak_ma 缺失或 ≤ 0（校验⑨ 预算分母的事实源，0 会让预算恒过）"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // include_str! 以本文件所在目录为基准：src → rr-registry → runtime → base → 仓库根
    const CONTRACT: &str = include_str!("../../../../contracts/devices.toml");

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
}

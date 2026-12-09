// SPDX-License-Identifier: Apache-2.0
//! 装机接线档 `rock3-hardware/machines/<machine>.toml`：机器可查、人照它插线。
//!
//! 接线是可检查的数据（面板出图、自检点名、`rated_a` 与件 `demands.peak_ma` 互校）。
//! 它拦不住插错线（物理原因），但每条线组有判据可点。九字段全必填：`connector`/
//! `hdr_pin`/`signal`/`net`/`feeds`/`mate`/`keyed`/`rated_a`/`gnd_common`；合法不适用
//! 显式写——`feeds` 无下游写 `[]`，`mate`/`net`/`gnd_common` 写 `"none"`；`keyed`/
//! `rated_a` 缺即红。
//! 装载期判据（后果=拒）：⑦-a `signal ⊆ pin_id ∪ {vcc,gnd}`（除供电/地一律写 `[pins]`
//! 的 pin_id）；⑦-b `net ⊆ domains`（`"none"` = 纯信号/地）；⑦-d `mate ∈ devices.toml`；
//! 闭合面：`feeds` 指向同档其他线组的 `connector`，位号闭合、不得自环、重复声明即红。
//! ⑦-c 额定加总不在装载期预支（器件侧与件侧各自随链）。
//! `hdr_pin[k] ↔ signal[k]` 按位序对应（丝印序即信号序）；同一 pin_id 占多导体（如 I2C
//! SDA/SCL）按导体数重复写。路径推导 [`rr3_wiring_path`]：由 `--profile` 上两级得
//! modules-root，接线档在 `<root>/hardware/machines/<机>.toml`（ADR-0033 扁平机型册）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

mod check;

/// 一条线组（§4.3 九字段，不可变快照）
#[derive(Debug, Clone, PartialEq)]
pub struct Rr3Wire {
    /// 板上连接器位号（一连接器一组线，本档内唯一）
    pub connector: String,
    /// 排针物理序号（与 hdr 丝印一致），与 signal 位序对应
    pub hdr_pin: Vec<i64>,
    /// 每个导体的信号名：`vcc`/`gnd` 或 [pins] 的 pin_id
    pub signal: Vec<String>,
    /// 电力网络 → domains 外键（`"none"` = 纯信号/地线组的合法显式值）
    pub net: String,
    /// 本线承载的下游线组位号（F-10 的修法：额定电流按加总判，不按单角色判；
    /// 无下游显式写 []）
    pub feeds: Vec<String>,
    /// 对端连接器型号 → devices.toml 的 mate 外键（`"none"` = 排针/焊线直连）
    pub mate: String,
    /// 有无物理防呆（缺失即红，§5 缺失语义列）
    pub keyed: bool,
    /// 线材额定电流 A（校验⑦-c 的判据面，批N2 消费）
    pub rated_a: f64,
    /// 共地点标识（"单点共地铁律"的数据位；无地导体显式写 "none"）
    pub gnd_common: String,
}

/// 一份接线档（不可变快照）。声明序 = TOML 序，不携带顺序语义。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rr3Wiring {
    pub wires: Vec<Rr3Wire>,
}

/// 解析最终 machine 并给出接线档路径（与 modules-root 同一布局纪律，见模块
/// 头注释）：`<root>/hardware/machines/<machine>.toml`。machine 缺省读装配单顶层
/// `machine` 键（缺键即明确报错，不回落文件名 stem），`Some` 为 `--machine` 覆盖。
/// 返回 (路径, 最终 machine)——boot 与自检要的正是这两件，单点解析不各自重读
/// 装配单造第二真值点。
pub fn rr3_wiring_locate(
    profile: &std::path::Path,
    machine: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let abs = crate::profile::rr3_profile_abs(profile)?;
    let machine = machine
        .map(str::to_string)
        .map_or_else(|| crate::profile::rr3_profile_machine(&abs), Ok)?;
    if !crate::profile::rr3_machine_ok(&machine) {
        return Err(format!(
            "machine 值「{machine}」非法（须为字母数字与 -_，不得含路径分隔符）"
        ));
    }
    let root = crate::profile::rr3_profiles_root(&abs)?;
    let path = crate::profile::rr3_layout_dir(root, "hardware")
        .join("machines")
        .join(format!("{machine}.toml"));
    Ok((path, machine))
}

/// 由装配单路径推导接线档路径（不看 `--machine` 覆盖）。
pub fn rr3_wiring_path(profile: &std::path::Path) -> Result<PathBuf, String> {
    rr3_wiring_locate(profile, None).map(|(path, _)| path)
}

/// 指定最终 machine 的接线档路径（`--machine` 覆盖入口）。
pub fn rr3_wiring_path_for(profile: &std::path::Path, machine: &str) -> Result<PathBuf, String> {
    rr3_wiring_locate(profile, Some(machine)).map(|(path, _)| path)
}

/// [[wire]] 九字段词表（§4.3 定形）：全键必填，未知键点名
const RR3_WIRE_KEYS: [&str; 9] = [
    "connector",
    "hdr_pin",
    "signal",
    "net",
    "feeds",
    "mate",
    "keyed",
    "rated_a",
    "gnd_common",
];

/// 解析接线档文本。形状错误全部收集完才返回（运维一次改对），逐条点名、
/// 不静默放行。空表（无 [[wire]]）是装配事故——接线闭合是校验⑦的前提，
/// 没有"无线的机器"。
pub fn rr3_wiring_from_text(text: &str) -> Result<Rr3Wiring, Vec<String>> {
    let root: toml::Value = match toml::from_str(text) {
        Ok(v) => v,
        Err(e) => return Err(vec![format!("接线档 TOML 解析失败: {e}")]),
    };
    let mut errs = Vec::new();
    let Some(entries) = root.get("wire").and_then(toml::Value::as_array) else {
        return Err(vec![
            "缺少 [[wire]]：接线档必须至少声明一条线组（接线闭合是校验⑦的前提）".to_string(),
        ]);
    };
    if entries.is_empty() {
        return Err(vec![
            "接线档为空（无 [[wire]] 条目）：必须至少声明一条线组".to_string()
        ]);
    }
    let mut wires: Vec<Rr3Wire> = Vec::new();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    rr3_wire_collect(entries, &mut wires, &mut seen, &mut errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    // 闭合面：feeds 指向同文件其他线组的位号（位号集在本档内闭合），自环即红。
    // 一般环（A→B→A）的检测随批N2 ⑦-c 的闭包计算同链落，本批不预支。
    rr3_wire_close(&wires, &mut errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    Ok(Rr3Wiring { wires })
}

/// 逐条 [[wire]]：非表项点名，表项走未知键/身份/字段三段。
fn rr3_wire_collect<'a>(
    entries: &'a [toml::Value],
    wires: &mut Vec<Rr3Wire>,
    seen: &mut BTreeMap<&'a str, usize>,
    errs: &mut Vec<String>,
) {
    for (i, item) in entries.iter().enumerate() {
        let Some(t) = item.as_table() else {
            errs.push(format!("wire #{i} 必须是 TOML 表（[[wire]]）"));
            continue;
        };
        rr3_wire_unknown(i, t, errs);
        let connector = rr3_wire_ident(i, t, seen, errs);
        wires.push(rr3_wire_fields(i, t, connector, errs));
    }
}

/// 未知键门：九字段封闭（§4.3），表内多一个键即点名
fn rr3_wire_unknown(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) {
    for k in t.keys() {
        if !RR3_WIRE_KEYS.contains(&k.as_str()) {
            errs.push(format!("wire #{i} 未知键 {k}（九字段封闭，§4.3）"));
        }
    }
}

/// connector 身份门：非空 + 位号唯一（一连接器一组线，feeds 引用以位号为键）
fn rr3_wire_ident<'a>(
    i: usize,
    t: &'a toml::value::Table,
    seen: &mut BTreeMap<&'a str, usize>,
    errs: &mut Vec<String>,
) -> &'a str {
    let connector = t
        .get("connector")
        .and_then(toml::Value::as_str)
        .unwrap_or("");
    if connector.is_empty() {
        errs.push(format!("wire #{i}.connector 缺失或为空"));
    } else if let Some(prev) = seen.get(connector) {
        errs.push(format!(
            "wire #{i} 位号 {connector} 与 wire #{prev} 重复（一连接器一组线，feeds 引用以位号为键）"
        ));
    } else {
        seen.insert(connector, i);
    }
    connector
}

/// 位序对应破：两边都非空且长度不等（hdr_pin[k] ↔ signal[k]）。
fn rr3_wire_arity_bad(hdr_pin: &[i64], signal: &[String]) -> bool {
    !hdr_pin.is_empty() && !signal.is_empty() && hdr_pin.len() != signal.len()
}

/// 导体面：hdr_pin 非空整数数组 + signal 非空字符串数组 + 位序对应（等长）
fn rr3_wire_conductors(
    i: usize,
    t: &toml::value::Table,
    errs: &mut Vec<String>,
) -> (Vec<i64>, Vec<String>) {
    let hdr_pin = rr3_wire_pins(i, t, errs);
    let signal = rr3_wire_signals(i, t, errs);
    // 位序对应：hdr_pin[k] ↔ signal[k]（丝印序即信号序）
    if rr3_wire_arity_bad(&hdr_pin, &signal) {
        errs.push(format!(
            "wire #{i} 的 hdr_pin（{} 个）与 signal（{} 个）数目不等（位序对应：hdr_pin[k] ↔ signal[k]）",
            hdr_pin.len(),
            signal.len()
        ));
    }
    (hdr_pin, signal)
}

/// `hdr_pin`：非空整数数组；非整数项逐条点名（不静默跳过，否则位序判据会失真）。
fn rr3_wire_pins(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) -> Vec<i64> {
    let Some(items) = t.get("hdr_pin").and_then(toml::Value::as_array) else {
        errs.push(format!("wire #{i}.hdr_pin 必须是非空整数数组"));
        return Vec::new();
    };
    let shape = rr3_wire_bad_pins(i, items, errs);
    let pins: Vec<i64> = items.iter().filter_map(toml::Value::as_integer).collect();
    if pins.is_empty() && !shape {
        errs.push(format!("wire #{i}.hdr_pin 必须是非空整数数组"));
    }
    pins
}

/// `signal`：非空字符串数组；非串项逐条点名（不静默跳过）。
fn rr3_wire_signals(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) -> Vec<String> {
    let Some(items) = t.get("signal").and_then(toml::Value::as_array) else {
        errs.push(format!("wire #{i}.signal 必须是非空字符串数组"));
        return Vec::new();
    };
    let shape = rr3_wire_bad_strs(i, "signal", items, errs);
    let signal: Vec<String> = items
        .iter()
        .filter_map(toml::Value::as_str)
        .map(str::to_string)
        .collect();
    if signal.is_empty() && !shape {
        errs.push(format!("wire #{i}.signal 必须是非空字符串数组"));
    }
    signal
}

/// hdr_pin 非整数项原值点名（返回是否有点名项）。
fn rr3_wire_bad_pins(i: usize, items: &[toml::Value], errs: &mut Vec<String>) -> bool {
    let bad: Vec<String> = items
        .iter()
        .filter(|v| v.as_integer().is_none())
        .map(ToString::to_string)
        .collect();
    if bad.is_empty() {
        return false;
    }
    errs.push(format!("wire #{i}.hdr_pin 含非整数项 {}", bad.join("/")));
    true
}

/// 字符串数组非串项原值点名（返回是否有点名项）。
fn rr3_wire_bad_strs(i: usize, key: &str, items: &[toml::Value], errs: &mut Vec<String>) -> bool {
    let bad: Vec<String> = items
        .iter()
        .filter(|v| v.as_str().is_none())
        .map(ToString::to_string)
        .collect();
    if bad.is_empty() {
        return false;
    }
    errs.push(format!("wire #{i}.{key} 含非字符串项 {}", bad.join("/")));
    true
}

/// 单条线组的八字段解析（connector 已由身份门给出）；形状错逐条点名、不静默
fn rr3_wire_fields(
    i: usize,
    t: &toml::value::Table,
    connector: &str,
    errs: &mut Vec<String>,
) -> Rr3Wire {
    let (hdr_pin, signal) = rr3_wire_conductors(i, t, errs);
    // 判据按字段序执行，错误顺序与文案逐字保持（net → feeds → mate → keyed →
    // rated_a → gnd_common）。
    let net = rr3_wire_req_str(
        i,
        t,
        "net",
        "\"none\" 是纯信号/地线组的合法显式值，留空即红",
        errs,
    );
    let feeds = rr3_wire_feeds(i, t, errs);
    let mate = rr3_wire_req_str(
        i,
        t,
        "mate",
        "\"none\" 是排针/焊线直连的合法显式值，留空即红",
        errs,
    );
    let keyed = rr3_wire_keyed(i, t, errs);
    let rated_a = rr3_wire_rated(i, t, errs);
    let gnd_common = rr3_wire_req_str(
        i,
        t,
        "gnd_common",
        "共地点标识，\"none\" 是无地导体线组的合法显式值",
        errs,
    );
    Rr3Wire {
        connector: connector.to_string(),
        hdr_pin,
        signal,
        net,
        feeds,
        mate,
        keyed,
        rated_a,
        gnd_common,
    }
}

/// 必填字符串字段（net/mate/gnd_common）：缺失、非串、空串同一文案点名。
fn rr3_wire_req_str(
    i: usize,
    t: &toml::value::Table,
    key: &str,
    hint: &str,
    errs: &mut Vec<String>,
) -> String {
    let v = t.get(key).and_then(toml::Value::as_str).unwrap_or("");
    if v.is_empty() {
        errs.push(format!("wire #{i}.{key} 缺失或为空（{hint}）"));
    }
    v.to_string()
}

/// feeds：无下游线组显式写 []（缺失/非数组 → 红；数组内非串项逐条点名）。
fn rr3_wire_feeds(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) -> Vec<String> {
    let Some(items) = t.get("feeds").and_then(toml::Value::as_array) else {
        errs.push(format!(
            "wire #{i}.feeds 缺失或不是字符串数组（无下游线组显式写 []，留空即红——§5 缺失语义列）"
        ));
        return Vec::new();
    };
    rr3_wire_bad_strs(i, "feeds", items, errs);
    items
        .iter()
        .filter_map(toml::Value::as_str)
        .map(str::to_string)
        .collect()
}

/// keyed：有无物理防呆必须显式声明（缺 → 红）。
fn rr3_wire_keyed(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) -> bool {
    match t.get("keyed").and_then(toml::Value::as_bool) {
        Some(b) => b,
        None => {
            errs.push(format!(
                "wire #{i}.keyed 缺失或不是布尔（有无物理防呆必须显式声明——§5 缺失语义列）"
            ));
            false
        }
    }
}

/// rated_a：有限正数（0 额定线不存在；`inf` 会让 ⑦-c1 加总恒过、`nan` 比较恒假）。
/// 区间下界取最小正规数：0、负数、`inf`、`nan` 一次排除。
fn rr3_wire_rated(i: usize, t: &toml::value::Table, errs: &mut Vec<String>) -> f64 {
    match rr3_rated_parse(t) {
        Some(a) if (f64::MIN_POSITIVE..f64::INFINITY).contains(&a) => a,
        _ => {
            errs.push(format!(
                "wire #{i}.rated_a 缺失或不是正数（须为有限正数；inf/nan 会让额定加总恒过——§5 缺失语义列）"
            ));
            0.0
        }
    }
}

/// rated_a 取值（浮点或整数皆收）：缺失或非数值 = None，域判归调用方。
fn rr3_rated_parse(t: &toml::value::Table) -> Option<f64> {
    t.get("rated_a")
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
}

/// 闭合面：feeds 必须指向本档其他线组位号（自环即红）
fn rr3_wire_close(wires: &[Rr3Wire], errs: &mut Vec<String>) {
    let connectors: BTreeSet<&str> = wires.iter().map(|w| w.connector.as_str()).collect();
    for w in wires {
        rr3_close_wire(w, &connectors, errs);
    }
}

fn rr3_close_wire(w: &Rr3Wire, connectors: &BTreeSet<&str>, errs: &mut Vec<String>) {
    for f in &w.feeds {
        rr3_close_one(w, f, connectors, errs);
    }
}

/// 单条 feeds 两判：自环 / 不在本档位号集。
fn rr3_close_one(w: &Rr3Wire, f: &str, connectors: &BTreeSet<&str>, errs: &mut Vec<String>) {
    if f == w.connector.as_str() {
        errs.push(format!(
            "wiring[{}].feeds 自环（本线组不能承载自己）",
            w.connector
        ));
    } else if !connectors.contains(&f) {
        errs.push(format!(
            "wiring[{}].feeds = {f} 未在本接线档的位号集（接线闭合：feeds 指向同文件其他线组的位号）",
            w.connector
        ));
    }
}

impl Rr3Wiring {
    pub fn rr3_wiring_is_empty(&self) -> bool {
        self.wires.is_empty()
    }
}

#[cfg(test)]
mod tests;

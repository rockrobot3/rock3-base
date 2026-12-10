// SPDX-License-Identifier: Apache-2.0
//! 能力格坐标系（ADR-0012 裁定 1）：`rock3-contracts/capability/slots.toml` 的集合视图与查册门真值。
//!
//! 生产真相只有 `rock3-contracts/capability/slots.toml`。查册门（ADR-0012 裁定 5②）只在本文件实现一次：
//! manifest 能力引用与 profile `[bindings]` 双侧都查同一张表；基础层与
//! `base_capabilities` 钉死等价（等价断言在 `tests/contract.rs` 的 CI 全集层），
//! 依赖仲裁（ADR-0009）与格位查册因此共用同一份 base 真值，不允许第二处。
//! 空格位表是契约事故，不是放行许可证。
//!
//! 格状态与档位适用性（0.0.5 批J C17 裁定 (a)，schema_version 2）：每格另带
//! `status`（正常/占位/retired 三态——三态说这张格有没有件）与 `tier_scope`
//! （host/rtos/bare 的子集——适用性说这档要不要这张格，ADR-0012 增补注记的
//! base-supply/base-bus 分族即 base 层的 tier_scope 真值）。两个轴分判，不混判。

use std::collections::BTreeMap;
use toml::Value;

/// 合法层名（裁定 1：三层坐标系；层集变更 = 破坏性变更 = 升 schema_version）
const RR3_SLOT_LAYERS: [&str; 3] = ["base", "body", "cognition"];

/// 合法格状态（C17 裁定 (a) 三态标记；状态集变更 = 破坏性变更 = 升 schema_version）
const RR3_SLOT_STATUS: [&str; 3] = ["normal", "placeholder", "retired"];

/// 合法承载档（ADR-0018 修订 1 三档；`tier_scope` 是这三者的非空子集）
const RR3_SLOT_TIERS: [&str; 3] = ["host", "rtos", "bare"];

/// 一格的登记面：层 + 状态 + 档位适用集
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3SlotEntry {
    layer: String,
    status: String,
    tier_scope: Vec<String>,
    /// `tier_scope` 形状缺陷（非数组/含非字符串项的原值渲染）；None = 形状合法
    tier_shape: Option<String>,
}

/// 一册格位表（不可变快照）：slot 名 → 登记面
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rr3SlotTable {
    slots: BTreeMap<String, Rr3SlotEntry>,
}

/// 解析一份格位文本（生产契约与测试叠加同构，共用同一解析器，不写第二套）
pub fn rr3_slot_parse(text: &str) -> Rr3SlotTable {
    let Ok(root) = toml::from_str::<Value>(text) else {
        return Rr3SlotTable::default();
    };
    let mut table = Rr3SlotTable::default();
    for s in root
        .get("slot")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_table)
    {
        rr3_slot_add(&mut table, s);
    }
    table
}

/// 单条入册：缺 name 的条目整条不收（其余键按各自缺省收）。
fn rr3_slot_add(table: &mut Rr3SlotTable, s: &toml::Table) {
    let Some(name) = s.get("name").and_then(Value::as_str) else {
        return;
    };
    table.slots.insert(name.to_string(), rr3_slot_row(s));
}

/// 单条 `[[slot]]` 的登记面：缺键按空串/空集收；非字符串值按原值入册，
/// 交值域门点名（不静默折成"未登记"）。
fn rr3_slot_row(s: &toml::Table) -> Rr3SlotEntry {
    let (tier_scope, tier_shape) = rr3_slot_scope(s.get("tier_scope"));
    Rr3SlotEntry {
        layer: rr3_slot_text(s, "layer"),
        status: rr3_slot_text(s, "status"),
        tier_scope,
        tier_shape,
    }
}

/// 取标量键文本：缺键给空串；非字符串按 TOML 原值渲染（值域门按同一文本点名）。
fn rr3_slot_text(s: &toml::Table, key: &str) -> String {
    s.get(key)
        .map(crate::validate::rr3_toml_text)
        .unwrap_or_default()
}

/// `tier_scope` 解析：缺键为空集；数组逐项取文本；非数组整值入册，
/// 数组内非字符串项单独记形状缺陷（两者都交门点名，不静默丢弃）。
fn rr3_slot_scope(v: Option<&Value>) -> (Vec<String>, Option<String>) {
    let Some(v) = v else {
        return (Vec::new(), None);
    };
    let Some(items) = v.as_array() else {
        return (Vec::new(), Some(v.to_string()));
    };
    let good = items.iter().filter_map(Value::as_str).map(str::to_string);
    let bad = items
        .iter()
        .filter(|i| i.as_str().is_none())
        .map(ToString::to_string);
    let shape = bad.collect::<Vec<_>>();
    let shape = (!shape.is_empty()).then(|| shape.join("/"));
    (good.collect(), shape)
}

impl Rr3SlotTable {
    pub fn rr3_slot_is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// 查册：能力名是否为表内格位（查册门的唯一判定入口）
    pub fn rr3_slot_contains(&self, slot: &str) -> bool {
        self.slots.contains_key(slot)
    }

    /// 该格位所在层（不在册 = None）
    pub fn rr3_slot_layer(&self, slot: &str) -> Option<String> {
        self.slots.get(slot).map(|e| e.layer.clone())
    }

    /// 该格位的状态（不在册 = None；schema_version=2 起在册必非空）
    pub fn rr3_slot_status(&self, slot: &str) -> Option<String> {
        self.slots.get(slot).map(|e| e.status.clone())
    }

    /// 该格位适用的承载档（不在册 = None）
    pub fn rr3_slot_tier_scope(&self, slot: &str) -> Option<Vec<String>> {
        self.slots.get(slot).map(|e| e.tier_scope.clone())
    }

    pub fn rr3_slot_names(&self) -> Vec<String> {
        self.slots.keys().cloned().collect()
    }

    /// 基础层格位（升序）。查册门把本列表与 `base_capabilities` 钉死等价。
    pub fn rr3_slot_base(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter(|(_, e)| e.layer.as_str() == "base")
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// 自身形状检查：非空 + 每格能力名过同一规则函数（`rr3_registry_check`）
    /// + 层名在册 + status 在册（schema_version=2 起必有）+ tier_scope 非空且档名在册
    pub fn rr3_slot_check(&self) -> Vec<String> {
        if self.rr3_slot_is_empty() {
            return vec!["格位表为空：必须至少登记一个 [[slot]]（ADR-0012 裁定 1）".to_string()];
        }
        let mut errs = Vec::new();
        for (name, entry) in &self.slots {
            rr3_slot_entry(name, entry, &mut errs);
        }
        errs
    }
}

/// 单格判据：能力名规则 + layer/status/tier_scope 三域（空值与非册值分别点名）。
fn rr3_slot_entry(name: &str, entry: &Rr3SlotEntry, errs: &mut Vec<String>) {
    errs.extend(crate::validate::rr3_registry_check("capability", name));
    if !RR3_SLOT_LAYERS.contains(&entry.layer.as_str()) {
        errs.push(format!(
            "slot {name} 的 layer 非法: {}（只允许 {RR3_SLOT_LAYERS:?}）",
            entry.layer
        ));
    }
    rr3_slot_status_err(name, entry, errs);
    rr3_slot_tier_err(name, entry, errs);
}

/// status 域：空值（缺登记）与越册值分别点名。
fn rr3_slot_status_err(name: &str, entry: &Rr3SlotEntry, errs: &mut Vec<String>) {
    if entry.status.is_empty() {
        errs.push(format!(
            "slot {name} 缺 status 登记（schema_version=2 起必有: {RR3_SLOT_STATUS:?}）"
        ));
    } else if !RR3_SLOT_STATUS.contains(&entry.status.as_str()) {
        errs.push(format!(
            "slot {name} 的 status 非法: {}（只允许 {RR3_SLOT_STATUS:?}）",
            entry.status
        ));
    }
}

/// tier_scope 域：形状缺陷、空集与逐项越册值分别点名（形状错不冒充"缺登记"）。
fn rr3_slot_tier_err(name: &str, entry: &Rr3SlotEntry, errs: &mut Vec<String>) {
    if let Some(shape) = &entry.tier_shape {
        errs.push(format!(
            "slot {name} 的 tier_scope 形状非法: {shape}（只接受档名数组: {RR3_SLOT_TIERS:?}）"
        ));
    } else if entry.tier_scope.is_empty() {
        errs.push(format!(
            "slot {name} 缺 tier_scope 登记（至少覆盖一个承载档: {RR3_SLOT_TIERS:?}）"
        ));
    }
    rr3_slot_tier_bad(name, entry, errs);
}

/// tier_scope 逐项越册值点名（档名须在 [`RR3_SLOT_TIERS`] 内）。
fn rr3_slot_tier_bad(name: &str, entry: &Rr3SlotEntry, errs: &mut Vec<String>) {
    for t in &entry.tier_scope {
        if !RR3_SLOT_TIERS.contains(&t.as_str()) {
            errs.push(format!(
                "slot {name} 的 tier_scope 含非法档 {t}（只允许 {RR3_SLOT_TIERS:?}）"
            ));
        }
    }
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! manifest 未知字段反向断言（自 `manifest.rs` 抽出，判据不变）：从字段规格重建
//! 允许键树，对 manifest 逐层对账；atom 与 module 两侧共用本实现。

use std::collections::{BTreeMap, BTreeSet};

use toml::Value;

use crate::schema::Rr3FieldSpec;

/// 允许键树：段 → 键集（批878 收类型别名——两层容器原样写进签名会触发
/// `clippy::type_complexity`；别名让签名自解释，两条豁免随之退役）。
type Rr3AllowTree<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;
/// 键集：顶层标量键与段内键同形（同一别名，避免逐处展开）。
type Rr3KeySet<'a> = BTreeSet<&'a str>;

/// manifest 未知字段反向断言（0.0.5 收口批 E'，fail-closed）：schema 正向遍历只查
/// "必填在位、类型与规则合法"，manifest 里多出来的键（typo 如 `uses.slost`）无人看，
/// 静默放行等于契约外私开载荷面、依赖静默丢失。本函数从字段规格重建允许键树
/// （path 一律两段式：段 → 键集，schema 测试已钉首段形状），对 manifest 逐层对账——
/// 顶层段集、段内键集双对账，多一个键即红。atom 与 module 两侧共用，不建第二份实现。
pub fn rr3_no_unknown_keys(
    root: &Value,
    specs: &[crate::schema::Rr3FieldSpec],
    what: &str,
) -> Vec<String> {
    let mut errs = Vec::new();
    let (allow, top_scalars) = rr3_allow_tree(specs);
    let Some(table) = root.as_table() else {
        errs.push(format!("{what} 顶层必须是表（[段] 结构），实际为 {root:?}"));
        return errs;
    };
    rr3_top_scan(table, &allow, &top_scalars, what, &mut errs);
    errs
}

/// 顶层逐段对账：在册段进段内核，顶层标量键放行，其余未登记段即红。
fn rr3_top_scan(
    table: &toml::Table,
    allow: &Rr3AllowTree<'_>,
    top_scalars: &Rr3KeySet<'_>,
    what: &str,
    errs: &mut Vec<String>,
) {
    for (name, value) in table {
        if let Some(keys) = allow.get(name.as_str()) {
            rr3_chk_section(name, value, keys, what, errs);
        } else {
            rr3_top_unknown(name, top_scalars, what, errs);
        }
    }
}

/// 未进段树的顶层键：在册标量键放行，其余未登记段即红。
fn rr3_top_unknown(name: &str, top_scalars: &Rr3KeySet<'_>, what: &str, errs: &mut Vec<String>) {
    // 顶层标量键（契约登记在案）不做段内对账，其余未登记段即红
    if top_scalars.contains(name) {
        return;
    }
    errs.push(format!(
        "{what} 含未登记段 [{name}]（schema_version 契约无此段——typo 或契约未演进）"
    ));
}

/// 从字段规格重建允许键树：段 → 键集；一段式 path = 顶层标量键
/// （如 atom manifest 的 schema_version），不进段树单独放行。
fn rr3_allow_tree(specs: &[crate::schema::Rr3FieldSpec]) -> (Rr3AllowTree<'_>, Rr3KeySet<'_>) {
    let mut allow: Rr3AllowTree<'_> = Default::default();
    let mut top_scalars: Rr3KeySet<'_> = Default::default();
    for s in specs {
        rr3_allow_one(s, &mut allow, &mut top_scalars);
    }
    (allow, top_scalars)
}

/// 单条字段规格入树：两段式 path 进段键集，一段式进顶层标量集。
fn rr3_allow_one<'a>(
    s: &'a Rr3FieldSpec,
    allow: &mut Rr3AllowTree<'a>,
    top_scalars: &mut Rr3KeySet<'a>,
) {
    match s.path.split_once('.') {
        Some((section, key)) => {
            allow.entry(section).or_default().insert(key);
        }
        None => {
            top_scalars.insert(s.path.as_str());
        }
    }
}

/// 单个段的形状与段内键对账（段必须是表，键必须在规格树内）。
fn rr3_chk_section(
    name: &str,
    value: &Value,
    keys: &Rr3KeySet<'_>,
    what: &str,
    errs: &mut Vec<String>,
) {
    let Some(section) = value.as_table() else {
        errs.push(format!("{what} 段 [{name}] 必须是表，实际为 {value:?}"));
        return;
    };
    for k in section.keys() {
        rr3_section_key_err(name, k, keys, what, errs);
    }
}

/// 段内单个键对账：规格树外点名（typo 或契约未演进）。
fn rr3_section_key_err(
    name: &str,
    k: &str,
    keys: &Rr3KeySet<'_>,
    what: &str,
    errs: &mut Vec<String>,
) {
    if !keys.contains(k) {
        errs.push(format!(
            "{what} 含未登记字段 {name}.{k}（typo 或契约未演进——未知字段不报错即静默丢语义）"
        ));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! # rr-registry
//!
//! [SC] 契约层的消费方：manifest 字段契约（`module.schema.toml`）与
//! 主题所有权（`rock3-contracts/messaging/topics.toml`）的校验实现，以及依赖仲裁
//! 与装配链契约表（`depends` / `assemble` / `platform` / `devices` / `roles` / `slots`）。
//! 调用方：`rock3-tools/cli/rr3-mkmod`（生成自检）、本 crate 的契约测试
//! （`tests/contract.rs`，由 `ci/check.sh` ②/③ 点名）与 rrd 运行时（注册握手
//! `rr3_manifest_chk`、发布归属 `Rr3TopicSet`、boot 序 `rr3_plan_boot`、装配链契约表装载；
//! architecture.md §6.3、§7）。

pub mod assemble;
pub mod atom;
pub mod composite;
pub mod depends;
pub mod devices;
pub mod platform;
mod read;
pub mod roles;
pub mod schema;
pub mod slots;
pub mod topics;
pub mod validate;

use std::path::{Path, PathBuf};

/// 契约文件定位单点：从 manifest 向上找第一个含 `rel` 的仓根；找不到落相对路径。
pub(crate) fn rr3_contract_file(manifest: &Path, rel: &str) -> PathBuf {
    manifest
        .ancestors()
        .find(|a| a.join(rel).is_file())
        .map(|root| root.join(rel))
        .unwrap_or_else(|| PathBuf::from(rel))
}

/// TOML 根表解析单点：失败按 `label` 点名入 `errs` 并回 `None`。
pub(crate) fn rr3_toml_root(
    text: &str,
    errs: &mut Vec<String>,
    label: &str,
) -> Option<toml::Value> {
    let parsed = toml::from_str(text);
    if let Err(e) = &parsed {
        errs.push(format!("{label} TOML 解析失败: {e}"));
    }
    parsed.ok()
}

/// 事实收口单点：无错回 `Ok(facts)`，有错整册拒 `Err(errs)`。
pub(crate) fn rr3_finish<T>(facts: T, errs: Vec<String>) -> Result<T, Vec<String>> {
    if errs.is_empty() {
        Ok(facts)
    } else {
        Err(errs)
    }
}

/// 形状键命中单点：`shape` 里任一申报键以 `key` 为前缀即命中（roles/devices 共用）。
pub(crate) fn rr3_shape_named(shape: &[String], key: &str) -> bool {
    shape.iter().any(|s| s.starts_with(key))
}

pub use assemble::{
    rr3_assemble_parse, rr3_injection_gaps, Rr3AssembleDemand, Rr3AssembleFacts, Rr3AssembleHandle,
    Rr3AssembleOp, RR3_ASSEMBLE_DESC_KEYS, RR3_ASSEMBLE_HANDLE_TRAITS, RR3_ASSEMBLE_SCHEMA_VERSION,
};
pub use atom::{
    rr3_atom_chk, rr3_atom_field_specs, rr3_atom_gate, rr3_board_free_chk, RR3_ATOM_SCHEMA_VERSION,
};
pub use composite::{rr3_composite_parse, Rr3CompositeFacts, RR3_COMPOSITE_SCHEMA_VERSION};
pub use depends::{rr3_boot_order, rr3_depends_parse, rr3_plan_boot, Rr3BootPlan, Rr3DependsFacts};
pub use devices::{rr3_dev_parse, Rr3DeviceTable};
pub use platform::{
    rr3_plat_parse, Rr3ConflictEntry, Rr3PlatformTable, RR3_CONTRACT_PLATFORM_PATH,
    RR3_PLATFORM_KINDS, RR3_PLATFORM_OUTPUT_RULES,
};
pub use roles::{rr3_role_parse, Rr3RoleTable};
pub use schema::{
    rr3_field_specs, rr3_get_by_path, rr3_rule_list, Rr3FieldSpec, RR3_MANIFEST_SCHEMA_VERSION,
};
pub use slots::{rr3_slot_parse, Rr3SlotTable};
pub use topics::{
    rr3_topic_parse, Rr3TopicSet, RR3_CONTRACT_REQUEST_COUNT, RR3_CONTRACT_TOPIC_COUNT,
};
pub use validate::{
    rr3_manifest_chk, rr3_manifest_gate, rr3_registry_check, rr3_topics_chk, rr3_topics_names,
    rr3_topics_owners, Rr3ValidationReport,
};

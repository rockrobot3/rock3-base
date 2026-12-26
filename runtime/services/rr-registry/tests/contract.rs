// SPDX-License-Identifier: Apache-2.0
//! 契约册形状的对拍用例：slots/roles/devices/topics/platform/wiring 的成员与判据。
//!
//! 判据源一律取仓内真册（`rock3-contracts/`、`rock3-profiles/`、`rock3-hardware/`），不手抄第二份；
//! 每个用例钉一类跨表判等（如 tier↔tier_scope、pin↔角色、平台词表），改了契约
//! 册或解析器都会在这里显形。

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR 已是 rock3-base/runtime/services/rr-registry -> runtime -> base -> repo root
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn topics_toml() -> String {
    std::fs::read_to_string(repo_root().join("rock3-contracts/messaging/topics.toml"))
        .expect("rock3-contracts/messaging/topics.toml 必须存在（Task 4 产物）")
}

// 集成测试目标是 crate root，子模块按 tests/ 解析（而非 contract/），故显式给路径。
#[path = "contract/assemble.rs"]
mod assemble;
#[path = "contract/depends.rs"]
mod depends;
#[path = "contract/desc_keys.rs"]
mod desc_keys;
#[path = "contract/failopen.rs"]
mod failopen;
#[path = "contract/manifest.rs"]
mod manifest;
#[path = "contract/profile_board.rs"]
mod profile_board;
#[path = "contract/profile_default.rs"]
mod profile_default;
#[path = "contract/profile_esp32.rs"]
mod profile_esp32;
#[path = "contract/profile_pi4b.rs"]
mod profile_pi4b;
#[path = "contract/profile_pi4b_solo.rs"]
mod profile_pi4b_solo;
#[path = "contract/profile_spacemit.rs"]
mod profile_spacemit;
#[path = "contract/root_cases.rs"]
mod root_cases;
#[path = "contract/shape.rs"]
mod shape;
#[path = "contract/slots.rs"]
mod slots;
#[path = "contract/support.rs"]
mod support;
#[path = "contract/topics.rs"]
mod topics;

// 夹具读取/临时根布置的唯一一份：子模块经 `use super::*` 取用（manifest/failopen/shape 共用）
use support::{fixture_text, staged};

// 装配单/档位档形状判据的唯一一份（从根按职责拆出，见 contract/root_cases.rs 模块头）
use root_cases::{
    assert_chip, assert_tier, bindings_walk, enabled_slots_check, normal_slots, pin_budget,
    present_of, s3_hardware_keys, supplies_keys,
};

/// 仲裁只吃 name / provides / depends.required / start_priority 四样事实，
/// 夹具因此只写这四样——其余字段的语法归单件校验，不在本节重复
fn depends_manifest(name: &str, provides: &[&str], requires: &[&str], prio: i64) -> String {
    let list = |v: &[&str]| {
        v.iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "[manifest]\nname = \"{name}\"\n\
         [provides]\ncapabilities = [{}]\n\
         [depends]\nrequired = [{}]\n\
         [resources]\nstart_priority = {prio}\n",
        list(provides),
        list(requires)
    )
}

fn facts_of(texts: &[String]) -> Vec<rr_registry::Rr3DependsFacts> {
    texts
        .iter()
        .map(|t| rr_registry::rr3_depends_parse(t).expect("夹具事实提取不该失败"))
        .collect()
}

// ---------- 能力格查册门（ADR-0012 裁定 5②）：manifest 与 profile 双侧对 slots.toml 查册 ----------

fn slots_toml() -> String {
    std::fs::read_to_string(repo_root().join("rock3-contracts/capability/slots.toml"))
        .expect("rock3-contracts/capability/slots.toml 必须存在（ADR-0012 裁定 1 产物）")
}

/// rock3-modules/ 六模块的 (模块名, manifest 根 Value)，按名字升序
fn module_manifest_values() -> Vec<(String, toml::Value)> {
    let modules = repo_root().join("rock3-modules");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&modules)
        .expect("读不到 rock3-modules/ 目录")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
    {
        let m = entry.join("module.toml");
        if m.is_file() {
            let v: toml::Value = toml::from_str(&std::fs::read_to_string(&m).unwrap())
                .expect("module.toml 必须可解析");
            let name = v
                .get("manifest")
                .and_then(|m| m.get("name"))
                .and_then(toml::Value::as_str)
                .expect("manifest 缺 name")
                .to_string();
            out.push((name, v));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn str_list(v: &toml::Value, path: &str) -> Vec<String> {
    let Some(node) = path.split('.').try_fold(v, |acc, seg| acc.get(seg)) else {
        return vec![];
    };
    node.as_array()
        .map(|a| {
            a.iter()
                .filter_map(toml::Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// schema 3 [pins] 与 roles.toml 的对账 pin（增补轮六批N1，§4.2 + 校验①的 CI 全集
/// 层同判）：[[pin]] 的 role 外键查册、direction 与角色一致、instance 有无与
/// per_instance 相符；[hardware] 不得出现八物理键（门 n 稳态判据的 CI 侧 pin——
/// 运行期判在 rrd 装载，两轴缺一即带病；spi_device 批N3 件六随 SPI 词形进表）。
/// 读 rock3-contracts/capability/roles.toml（角色册真值）。
fn load_roles(root: &std::path::Path) -> rr_registry::Rr3RoleTable {
    rr_registry::rr3_role_parse(
        &std::fs::read_to_string(root.join("rock3-contracts/capability/roles.toml"))
            .expect("读 rock3-contracts/capability/roles.toml"),
    )
}

/// [[pin]] 角色全集的排序对账。
fn pin_roles_of(pins: &[toml::Value], expect_pin_roles: &[&str]) {
    let mut pin_roles: Vec<String> = pins
        .iter()
        .map(|p| {
            p.get("role")
                .and_then(toml::Value::as_str)
                .expect("pin 缺 role")
                .to_string()
        })
        .collect();
    pin_roles.sort();
    assert_eq!(
        pin_roles.iter().map(String::as_str).collect::<Vec<_>>(),
        expect_pin_roles,
        "[[pin]] 角色集漂移"
    );
}

/// 单枚 pin：角色在册、direction 与角色一致、instance 有无与 per_instance 相符。
fn assert_pin_role(p: &toml::Value, roles: &rr_registry::Rr3RoleTable) {
    let role = p.get("role").and_then(toml::Value::as_str).unwrap();
    assert!(
        roles.rr3_role_contains(role),
        "[[pin]] 角色 {role} 未在 roles.toml 在册（校验①-a）"
    );
    if let (Some(pd), Some(rd)) = (
        p.get("direction").and_then(toml::Value::as_str),
        roles.rr3_role_direction(role),
    ) {
        assert_eq!(pd, rd, "pin {role} direction 与角色不一致（校验①）");
    }
    let per = roles.rr3_role_per_inst(role).unwrap_or(false);
    let has_inst = p
        .get("instance")
        .and_then(toml::Value::as_str)
        .is_some_and(|s| !s.is_empty());
    assert_eq!(
        has_inst, per,
        "pin {role} instance 有无与 per_instance = {per} 不符（校验①-b）"
    );
}

/// [hardware] 不得出现八物理键（门 n：schema 3 起唯一来源 = [pins] 派生）。
fn assert_hardware_derived(v: &toml::Value) {
    if let Some(hardware) = v.get("hardware").and_then(toml::Value::as_table) {
        for k in [
            "pwm_chip",
            "pwm_channel",
            "gpio_chip",
            "gpio_led_line",
            "gpio_relay_line",
            "i2c_bus",
            "ina219_addr",
            "spi_device",
        ] {
            assert!(
                !hardware.contains_key(k),
                "[hardware] 出现物理键 {k}（门 n：schema 3 起唯一来源 = [pins] 派生）"
            );
        }
    }
}

/// 域 pin（校验⑥ CI 侧静态面）：域名非空不重复；[pins].rail ∈ 域名集 ∪ {"none"}。
fn assert_domain_rails(v: &toml::Value, pins: &[toml::Value]) {
    let mut domains: Vec<String> = Vec::new();
    for d in v
        .get("supplies")
        .and_then(|s| s.get("domain"))
        .and_then(toml::Value::as_array)
        .expect("缺 [[supplies.domain]]（第七供给位，schema 3 起必填）")
    {
        let name = d
            .get("name")
            .and_then(toml::Value::as_str)
            .expect("域条目缺 name");
        assert!(!name.is_empty(), "域名不得为空");
        assert!(!domains.contains(&name.to_string()), "域名 {name} 重复声明");
        domains.push(name.to_string());
    }
    for p in pins {
        if let Some(rail) = p.get("rail").and_then(toml::Value::as_str) {
            if rail != "none" {
                assert!(
                    domains.contains(&rail.to_string()),
                    "pin {} rail = {rail} 未在 [[supplies.domain]] 在册（校验⑥-a）",
                    p.get("role").and_then(toml::Value::as_str).unwrap_or("?")
                );
            }
        }
    }
}

/// schema 3 [pins] 与 roles.toml 的对账 pin（解析面）：角色集、方向、instance、域轨。
fn assert_profile_pins_schema3(v: &toml::Value, root: &std::path::Path, expect_pin_roles: &[&str]) {
    let roles = load_roles(root);
    let pins = v
        .get("pin")
        .and_then(toml::Value::as_array)
        .expect("缺 [[pin]]（schema 3 物理绑定真值点，§4.2）");
    pin_roles_of(pins, expect_pin_roles);
    for p in pins {
        assert_pin_role(p, &roles);
    }
    assert_hardware_derived(v);
    assert_domain_rails(v, pins);
}

/// manifest schema 版本闸（批1003 补执法缺口）：模块面 `[manifest].schema_version`
/// 与原子件面 `schema_version` 必须逐字等于契约常量——"破坏性变更须升
/// schema_version 并同步 rr-registry 测试"由本测试兑现；注入不存在版本
/// （如 99）此前全绿（常量定义并导出却无人消费，负例注入实锤缺口）。
#[test]
fn manifest_schema_version_pinned() {
    // 模块面：manifest.schema_version ↔ RR3_MANIFEST_SCHEMA_VERSION
    for (name, v) in module_manifest_values() {
        let got = v
            .get("manifest")
            .and_then(|m| m.get("schema_version"))
            .and_then(toml::Value::as_integer)
            .unwrap_or_else(|| panic!("{name} 缺 manifest.schema_version 或非整数"));
        assert_eq!(
            got as u32,
            rr_registry::RR3_MANIFEST_SCHEMA_VERSION,
            "{name} manifest.schema_version = {got}，契约 = {}（升版本须同批改 \
             RR3_MANIFEST_SCHEMA_VERSION 并过契约级评审）",
            rr_registry::RR3_MANIFEST_SCHEMA_VERSION
        );
    }
    // 原子件面：schema_version ↔ RR3_ATOM_SCHEMA_VERSION
    let modules = repo_root().join("rock3-modules");
    for entry in std::fs::read_dir(&modules)
        .expect("读不到 rock3-modules/ 目录")
        .filter_map(|e| e.ok())
    {
        let atoms = entry.path().join("atoms");
        if !atoms.is_dir() {
            continue;
        }
        for a in std::fs::read_dir(&atoms)
            .expect("读 atoms/ 目录失败")
            .filter_map(|e| e.ok())
        {
            let f = a.path().join("atom.toml");
            if !f.is_file() {
                continue;
            }
            let v: toml::Value = toml::from_str(&std::fs::read_to_string(&f).unwrap())
                .expect("atom.toml 必须可解析");
            let got = v
                .get("schema_version")
                .and_then(toml::Value::as_integer)
                .unwrap_or_else(|| panic!("{} 缺 schema_version 或非整数", f.display()));
            assert_eq!(
                got as u32,
                rr_registry::RR3_ATOM_SCHEMA_VERSION,
                "{} schema_version = {got}，契约 = {}（升版本须同批改 \
                 RR3_ATOM_SCHEMA_VERSION 并过契约级评审）",
                f.display(),
                rr_registry::RR3_ATOM_SCHEMA_VERSION
            );
        }
    }
}

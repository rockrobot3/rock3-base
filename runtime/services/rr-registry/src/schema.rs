// SPDX-License-Identifier: Apache-2.0
//! 加载 `module.schema.toml` 字段契约。schema 与代码同仓，编译期即随二进制内嵌。

use toml::Value;

/// manifest 契约 schema 版本（对应 `module.schema.toml` 的 `schema_version` 键；
/// 与信封契约的 `x-schema-version` 是两套键，见 `rock3-contracts/README.md` 演进规则 2）
pub const RR3_MANIFEST_SCHEMA_VERSION: u32 = 1;

const RR3_MODULE_SCHEMA_TOML: &str = include_str!("module.schema.toml");

/// 单个 manifest 字段的契约描述
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3FieldSpec {
    pub path: String,
    pub kind: String,
    pub required: bool,
    pub rule: Option<String>,
}

fn rr3_str_field(table: &toml::Table, key: &str) -> Option<String> {
    table.get(key).and_then(Value::as_str).map(str::to_string)
}

/// 解析内嵌 `[[field]]` 契约（module/atom 两份同构，共用本实现）。
/// 两份文本都是编译期常量：解析失败即构建期契约缺陷，启动即点名，不静默降级。
pub fn rr3_fields_parse(label: &str, text: &str) -> Vec<Rr3FieldSpec> {
    let root: Value = toml::from_str(text).unwrap_or_else(|e| panic!("{label} 解析失败: {e}"));
    let fields = root
        .get("field")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("{label} 缺少 [[field]] 数组"));
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| rr3_field_spec(label, i, f))
        .collect()
}

/// 单个 `[[field]]` 条目转规格：形制坏/缺必填一律点名（label ＋ 序号），
/// 不把非表条目静默丢弃——丢一条就等于契约少一个字段，装载面却毫无信号。
fn rr3_field_spec(label: &str, i: usize, value: &Value) -> Rr3FieldSpec {
    let f = value
        .as_table()
        .unwrap_or_else(|| panic!("{label} 第 {i} 个 [[field]] 不是表（形制坏，不静默降级）"));
    Rr3FieldSpec {
        path: rr3_str_field(f, "path")
            .unwrap_or_else(|| panic!("{label} 第 {i} 个 [[field]] 缺 path（必填）")),
        kind: rr3_str_field(f, "kind")
            .unwrap_or_else(|| panic!("{label} 第 {i} 个 [[field]] 缺 kind（必填）")),
        required: f.get("required").and_then(Value::as_bool).unwrap_or(false),
        rule: rr3_str_field(f, "rule"),
    }
}

/// 解析内嵌 schema，返回字段规格列表（顺序与契约文件一致）
pub fn rr3_field_specs() -> Vec<Rr3FieldSpec> {
    rr3_fields_parse("module.schema.toml", RR3_MODULE_SCHEMA_TOML)
}

/// schema 的 `[rules]` 表（字符串列表类规则）
pub fn rr3_rule_list(name: &str) -> Option<Vec<String>> {
    let root: Value = toml::from_str(RR3_MODULE_SCHEMA_TOML).ok()?;
    let arr = root
        .get("rules")
        .and_then(|r| r.get(name))
        .and_then(Value::as_array)?;
    Some(
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

/// 按点分路径取 manifest 值（`"events.publishes"` → 两级 table 遍历）
pub fn rr3_get_by_path<'a>(root: &'a Value, dotted: &str) -> Option<&'a Value> {
    dotted.split('.').try_fold(root, |cur, seg| cur.get(seg))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 形制坏不静默丢弃（批438）：非表条目/缺必填都在解析处点名，且带条目序号。
    #[test]
    #[should_panic(expected = "第 0 个 [[field]] 不是表")]
    fn schema_field_non_table() {
        rr3_fields_parse("t", "field = [\"x\"]\n");
    }

    #[test]
    #[should_panic(expected = "第 0 个 [[field]] 缺 path")]
    fn schema_field_missing_path() {
        rr3_fields_parse("t", "[[field]]\nkind = \"str\"\n");
    }

    #[test]
    #[should_panic(expected = "第 0 个 [[field]] 缺 kind")]
    fn schema_field_missing_kind() {
        rr3_fields_parse("t", "[[field]]\npath = \"manifest.name\"\n");
    }

    #[test]
    fn schema_get_list() {
        let v: Value =
            toml::from_str("[events]\npublishes = [\"rr3-sense/audio/vad_start\"]\n").unwrap();
        let got = rr3_get_by_path(&v, "events.publishes").expect("嵌套路径必须解析到");
        assert_eq!(got.as_array().unwrap().len(), 1);
    }

    #[test]
    fn schema_rej_segment() {
        let v: Value = toml::from_str("[manifest]\nname = \"rr3-x\"\n").unwrap();
        assert!(rr3_get_by_path(&v, "manifest.nope").is_none());
        assert!(rr3_get_by_path(&v, "nope.deep.deeper").is_none());
    }

    #[test]
    fn schema_rule_present() {
        assert_eq!(rr3_rule_list("type").unwrap(), ["module", "brain"]);
        assert_eq!(rr3_rule_list("lang").unwrap(), ["rust"]);
        assert_eq!(rr3_rule_list("restart_policy").unwrap().len(), 3);
        assert!(rr3_rule_list("base_capabilities")
            .unwrap()
            .contains(&"bus.publish".to_string()));
        assert!(rr3_rule_list("nonexistent_rule").is_none());
    }

    #[test]
    fn schema_field_section() {
        let specs = rr3_field_specs();
        let mut seen: Vec<&str> = specs.iter().map(|s| s.path.as_str()).collect();
        let before = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), before, "字段路径不得重复");
        let sections = [
            "manifest",
            "provides",
            "depends",
            "events",
            "rpc",
            "resources",
            "health",
            "upgrades",
        ];
        for s in &specs {
            let head = s.path.split('.').next().unwrap();
            assert!(sections.contains(&head), "未知段 {} in {}", head, s.path);
        }
    }
}

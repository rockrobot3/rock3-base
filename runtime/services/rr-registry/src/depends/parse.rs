// SPDX-License-Identifier: Apache-2.0
//! manifest 事实抽取面：把仲裁要用的字段（名字/provides/required/优先级）从
//! TOML 文本里取出并逐项点名坏形状；拓扑与可满足性仲裁留在父文件 `depends.rs`。

use toml::Value;

use crate::schema::rr3_get_by_path;

/// 单个模块参与仲裁所需的事实（从 manifest 文本提取；不做规则校验，
/// 语法归 `validate.rs` 的单件层）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3DependsFacts {
    pub name: String,
    pub provides: Vec<String>,
    pub depends_required: Vec<String>,
    pub start_priority: i64,
}

fn string_list(root: &Value, path: &str, errs: &mut Vec<String>) -> Vec<String> {
    let mut cur = root;
    for seg in path.split('.') {
        let Some(next) = cur.as_table().and_then(|t| t.get(seg)) else {
            if cur.as_table().is_none() {
                errs.push(format!("{path} 的上级应为表，实际为 {cur:?}"));
            }
            return vec![];
        };
        cur = next;
    }
    let Some(arr) = cur.as_array() else {
        errs.push(format!("{path} 应为字符串数组，实际为 {cur:?}"));
        return vec![];
    };
    rr3_str_items(arr, path, errs)
}

/// 数组项逐条收为字符串：非字符串项必须报告，不许被 filter_map 静默吞掉（fail-open）。
fn rr3_str_items(arr: &[Value], path: &str, errs: &mut Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        rr3_str_item(item, idx, path, &mut out, errs);
    }
    out
}

/// 单个数组项：串入列，非串必须点名（不许静默吞掉，fail-open）。
fn rr3_str_item(
    item: &Value,
    idx: usize,
    path: &str,
    out: &mut Vec<String>,
    errs: &mut Vec<String>,
) {
    let Some(s) = item.as_str() else {
        errs.push(format!(
            "{path} 第 {} 项应为字符串，实际为 {item:?}",
            idx + 1
        ));
        return;
    };
    out.push(s.to_string());
}
/// 从 manifest 文本提取仲裁事实。`start_priority` 缺省 100（与 rrd 侧
/// `manifest.rs` 同一缺省）。名字缺失是硬错误——仲裁按名字建边与报错。
pub fn rr3_depends_parse(text: &str) -> Result<Rr3DependsFacts, Vec<String>> {
    let root: Value =
        toml::from_str(text).map_err(|e| vec![format!("manifest TOML 解析失败: {e}")])?;
    let mut errs = Vec::new();
    let name = rr3_dep_name(&root, &mut errs);
    let provides = string_list(&root, "provides.capabilities", &mut errs);
    let depends_required = string_list(&root, "depends.required", &mut errs);
    let start_priority = rr3_dep_prio(&root, &mut errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    Ok(Rr3DependsFacts {
        name,
        provides,
        depends_required,
        start_priority,
    })
}

/// `manifest.name`：空串与缺键分别点名，均回空串（调用方按 errs 非空拒绝）。
fn rr3_dep_name(root: &Value, errs: &mut Vec<String>) -> String {
    let Some(s) = rr3_get_by_path(root, "manifest.name").and_then(Value::as_str) else {
        errs.push("缺少 manifest.name（依赖仲裁按名字建边）".to_string());
        return String::new();
    };
    if s.is_empty() {
        errs.push("manifest.name 不得为空字符串（依赖仲裁按名字建边）".to_string());
        return String::new();
    }
    s.to_string()
}

/// `resources.start_priority`：缺省 100（与 rrd 侧 `manifest.rs` 同口径）；给了就必须是
/// 整数——类型错静默折缺省会让"优先级写错"伪装成"没写"，仲裁序与意图不一致且无痕
/// （schema 的 int 规则只覆盖线上注册面，本解析面直接读文本，须自己 fail-closed，批636）。
fn rr3_dep_prio(root: &Value, errs: &mut Vec<String>) -> i64 {
    let Some(res) = root.get("resources") else {
        return 100;
    };
    let Some(t) = res.as_table() else {
        errs.push(format!("resources 应为表，实际为 {res:?}"));
        return 100;
    };
    let Some(v) = t.get("start_priority") else {
        return 100;
    };
    match v.as_integer() {
        Some(n) => n,
        None => {
            errs.push("resources.start_priority 应为整数".to_string());
            100
        }
    }
}

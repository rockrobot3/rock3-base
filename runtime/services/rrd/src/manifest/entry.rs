// SPDX-License-Identifier: Apache-2.0
//! manifest 的 entry 行改写（批880 自 `manifest.rs` 按职责拆出）：解析事实留在父
//! 模块，这里只做"文本里那一行"的定位与改写——旧值对账、引号外零差异、改后重解析
//! 复核三步都在本件。调用方路径仍是 `crate::manifest::rr3_manifest_rewrite`
//! （父模块再导出，拆件不改可见性）。

use super::*;

/// entry 行定位（单点）：全文本内恰一条 `entry = "…"`，返回（行号, 值区间）。
/// 引号内无值、多条、零条都是契约事故，逐类点名拒绝。
fn rr3_entry_span(text: &str, module: &str) -> Result<(usize, usize, usize), String> {
    let hits = rr3_entry_hits(text, module)?;
    rr3_entry_single(module, &hits)
}

/// 全文扫 entry 行：逐行收集（行号, 值区间）。
fn rr3_entry_hits(text: &str, module: &str) -> Result<Vec<(usize, usize, usize)>, String> {
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if let Some((a, b)) = rr3_entry_row(line, module)? {
            hits.push((idx, a, b));
        }
    }
    Ok(hits)
}

/// entry 行数裁定：恰一条返回位置，零条 / 多条逐类点名。
fn rr3_entry_single(
    module: &str,
    hits: &[(usize, usize, usize)],
) -> Result<(usize, usize, usize), String> {
    if let [one] = hits {
        return Ok(*one);
    }
    if hits.is_empty() {
        return Err(format!(
            "模块 {module} 的 manifest 无 entry 行（schema 违约，打包/装机拒绝）"
        ));
    }
    Err(format!(
        "模块 {module} 的 manifest 有 {} 行 entry（须恰一条；歧义，打包/装机拒绝）",
        hits.len()
    ))
}

/// 单行 entry 定位：非 entry 行回 None；entry 行回引号内的值区间（行内偏移）。
fn rr3_entry_row(line: &str, module: &str) -> Result<Option<(usize, usize)>, String> {
    if !rr3_entry_head(line) {
        return Ok(None);
    }
    let (a, b) = rr3_entry_bounds(line, module)?;
    Ok(Some((a + 1, b)))
}

fn rr3_entry_head(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("entry")
        && t["entry".len()..].starts_with(|c: char| c.is_whitespace() || c == '=')
}

fn rr3_entry_bounds(line: &str, module: &str) -> Result<(usize, usize), String> {
    let (Some(a), Some(b)) = (line.find('"'), line.rfind('"')) else {
        return Err(format!(
            "模块 {module} 的 entry 行不是双引号字符串（schema 违约）: {line}"
        ));
    };
    if b <= a + 1 {
        return Err(format!(
            "模块 {module} 的 entry 行引号内无值（schema 违约）: {line}"
        ));
    }
    Ok((a, b))
}

/// 装机的 entry 值形制门（单点）：POSIX 绝对路径且不含 `.`/`..` 段——装机布局的
/// 入口直接进"是否可装机"判据，相对路径会让起进程方由 CWD 决定起哪个二进制。
fn rr3_entry_target(installed: &str, module: &str) -> Result<(), String> {
    if !rr3_manifest_abs(installed) || rr3_entry_dotty(installed) {
        return Err(format!(
            "模块 {module} 的装机 entry 不可装机（{installed}：须 POSIX 绝对路径且无 . / .. 段）"
        ));
    }
    Ok(())
}

/// 路径含 `.` / `..` 段（装机布局禁止）。
fn rr3_entry_dotty(installed: &str) -> bool {
    installed.split('/').any(|s| s == "." || s == "..")
}

/// manifest 的 entry 装机改写（**单点**：打包与演练布局共用同一实现，防两侧
/// 判据漂移）：形制门 → 恰一条 → 旧值对账解析事实 → 引号外零差异改写 →
/// 重解析复核新值已生效。不整文件重序列化（那会重排/丢注释，违反"只动一个值"）。
pub fn rr3_manifest_rewrite(
    text: &str,
    installed_entry: &str,
    facts_entry: &str,
    module: &str,
) -> Result<String, String> {
    rr3_entry_target(installed_entry, module)?;
    let (idx, a, b) = rr3_entry_span(text, module)?;
    let out = rr3_entry_swap(text, (idx, a, b), installed_entry, facts_entry, module)?;
    let re = rr3_manifest_parse(&out)
        .map_err(|errs| format!("模块 {module} 改写后不可解析: {errs:?}"))?;
    if re.entry != installed_entry {
        return Err(format!(
            "模块 {module} 改写复核不一致（得 {:?}，want {installed_entry:?}）",
            re.entry
        ));
    }
    Ok(out)
}

/// 只改目标行引号内的值：其余字节原样；旧值对账失败即拒。
fn rr3_entry_swap(
    text: &str,
    span: (usize, usize, usize),
    installed_entry: &str,
    facts_entry: &str,
    module: &str,
) -> Result<String, String> {
    let (idx, a, b) = span;
    let mut out = String::with_capacity(text.len() + installed_entry.len());
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i != idx {
            out.push_str(line);
            continue;
        }
        let old = &line[a..b];
        if old != facts_entry {
            return Err(format!(
                "模块 {module} 的 entry 旧值 {old:?} 与解析事实 {facts_entry:?} 不一致（疑似同名键，拒绝改写）"
            ));
        }
        out.push_str(&line[..a]);
        out.push_str(installed_entry);
        out.push_str(&line[b..]);
    }
    Ok(out)
}

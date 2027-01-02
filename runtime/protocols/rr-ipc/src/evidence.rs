// SPDX-License-Identifier: Apache-2.0
//! 证据引用校验：真板对拍/实测证据的唯一形制真值（§18 F-24）。
//!
//! D11 的 `armed=true` 界面门与 `severe_mv`/`current_ceil_ma` 两个安全写都要求
//! 引用一条真板证据；要可执法，先把"一条证据长什么样、住哪儿、怎么被引用"做成
//! 机制事实。本模块只持引用合法性的四道判据：形制 → 存在 → frontmatter 六键齐
//! → `form` 与形态目录名一致，全过才算可引用。
//!
//! 命名空间与编号规则的策略原文住 conventions §6.1（本模块不复制）；"哪些写必须
//! 带引用"是策略，归各写面——机制与策略分离。校验器唯一实现住本 crate：面板写面
//! （rr3-interact）与装载期（rrd）经依赖面纪律只剩这条共同可达路径。

use std::format;
use std::path::Path;
use std::string::{String, ToString};
use std::vec::Vec;

/// frontmatter 六必填键（语义映射：形态/格或角色/观测方法/结论/日期/取证人，
/// 规则原文住 conventions §6.1）。解析面只认这六键：未知键红、缺一红。
const RR3_EVIDENCE_KEYS: [&str; 6] = [
    "form",
    "slot_or_role",
    "method",
    "conclusion",
    "date",
    "recorder",
];

/// 证据引用形制判定：`<形态>/<编号>`——形态段非空、无空白、且是单段目录名
/// （不是 `.`/`..`，不含 Windows 分隔符）；编号段恰好四位十进制数字（0001 起，
/// 四位零填充）。形制不合的引用在任何消费面直接拒，不到"查文件"那一步。
pub fn rr3_evidence_ref_ok(reference: &str) -> bool {
    let Some((form, num)) = reference.split_once('/') else {
        return false;
    };
    // 形态段：单段目录名（判据在 rr3_ref_form_ok；斜杠不可能出现在本段——
    // split_once 只切第一个 '/'）
    if !rr3_ref_form_ok(form) {
        return false;
    }
    // 编号段：恰好四位数字（同时天然排除第二个 '/' 与字母）
    rr3_ref_num_ok(num)
}

/// 编号段合法：恰好四位十进制数字且从 0001 起（四位零填充，0000 不占号）。
fn rr3_ref_num_ok(num: &str) -> bool {
    num.len() == 4 && num != "0000" && num.bytes().all(|b| b.is_ascii_digit())
}

/// 形态段合法：非空、无空白、是证据根下的**单段目录名**——`..`/`.` 不是目录名
/// （`..` 会把引用路径放大到证据容器之外），`\\` 在 Windows 是分隔符，`:` 会带出盘符前缀；
/// 双引号与控制字符拒（引用原样嵌入装配单双引号串，须可往返 TOML）。
fn rr3_ref_form_ok(form: &str) -> bool {
    let bad_char = form.chars().any(|c| {
        [c.is_whitespace(), c.is_control(), c == '"']
            .iter()
            .any(|x| *x)
    });
    let checks = [
        !form.is_empty(),
        !matches!(form, "." | ".."),
        !bad_char,
        !form.contains(['\\', ':']),
    ];
    checks.iter().all(|ok| *ok)
}

/// 证据引用完整校验：`root`＝证据容器根（仓内上下文为 `rock3-docs/evidence`），
/// `reference`＝`<形态>/<编号>`。四道判据全过才返回 `Ok(())`：
///
/// 1. 形制（[`rr3_evidence_ref_ok`]）；
/// 2. 文件存在且可读（`<root>/<形态>/<编号>.md`）；
/// 3. frontmatter 合法（`+++` 定界、六键齐、无未知键、值为一行双引号文本）；
/// 4. `form` 值与引用中的形态目录名一致（文件搬家不改 form = 立刻红）。
///
/// fail-closed：任一道不过即点名拒绝，无豁免通道——与"缺键即红"同列语义
/// （B-15 ②）。
pub fn rr3_evidence_verify(root: &Path, reference: &str) -> Result<(), String> {
    let (form, path) = rr3_ev_ref(root, reference)?;
    rr3_ev_check(&path, &form)
}

/// 形制门 + 落盘路径（形制不合在查文件之前就拒）。
fn rr3_ev_ref(root: &Path, reference: &str) -> Result<(String, std::path::PathBuf), String> {
    if !rr3_evidence_ref_ok(reference) {
        return Err(format!(
            "证据引用 {reference:?} 形制不合法（应为 <形态>/<四位编号>，形态段不含空白/引号/控制字符）"
        ));
    }
    let Some((form, _)) = reference.split_once('/') else {
        return Err(format!("证据引用 {reference:?} 形制不合法（缺 '/'）"));
    };
    Ok((form.to_string(), root.join(format!("{reference}.md"))))
}

/// 文件存在 + frontmatter 合法 + form 与形态目录一致（三道路径判据）。
fn rr3_ev_check(path: &Path, form: &str) -> Result<(), String> {
    let text = rr3_ev_read(path)?;
    let fields = rr3_evidence_head(&text)
        .map_err(|e| format!("证据文件 {} frontmatter 不合法: {e}", path.display()))?;
    let Some(declared) = fields.iter().find(|(k, _)| *k == "form").map(|(_, v)| *v) else {
        return Err(format!(
            "证据文件 {} frontmatter 缺 form（frontmatter 校验未拦住，属内部矛盾）",
            path.display()
        ));
    };
    rr3_ev_declared_chk(path, declared, form)
}

/// 证据头块读取上界（8 KiB，批820）：校验面只要 frontmatter（六键各一行），
/// 正文（报告/日志摘录）不参与——正文体量不得决定守护/面板内存。
const RR3_EVIDENCE_HEAD_MAX: u64 = 8 * 1024;

/// 读证据头块（最多 [`RR3_EVIDENCE_HEAD_MAX`] 字节，按行边界截断）；读不到即点名路径。
fn rr3_ev_read(path: &Path) -> Result<String, String> {
    let mut bytes = rr3_ev_bytes(path)?;
    rr3_ev_cut(&mut bytes);
    String::from_utf8(bytes).map_err(|e| format!("证据文件 {} 非 UTF-8: {e}", path.display()))
}

/// 带帽读尽头块（多读 1 字节仅为判定截断；机制在 [`crate::read::rr3_head_read`]，
/// 批835 收口——本文件不再自持 open/take/read 一段）。
fn rr3_ev_bytes(path: &Path) -> Result<Vec<u8>, String> {
    crate::read::rr3_head_read(path, RR3_EVIDENCE_HEAD_MAX)
        .map_err(|e| format!("证据文件读不到（{}）: {e}", path.display()))
}

/// 头块按上界截断并回退到最后一个换行；无换行时回退到合法 UTF-8 边界
/// （`valid_up_to`），避免把多字节字符切半误报"非 UTF-8"——此时应报缺收界。
fn rr3_ev_cut(bytes: &mut Vec<u8>) {
    if bytes.len() as u64 <= RR3_EVIDENCE_HEAD_MAX {
        return;
    }
    bytes.truncate(RR3_EVIDENCE_HEAD_MAX as usize);
    if let Some(pos) = bytes.iter().rposition(|b| *b == b'\n') {
        bytes.truncate(pos + 1);
        return;
    }
    if let Err(e) = std::str::from_utf8(bytes) {
        if e.error_len().is_none() {
            bytes.truncate(e.valid_up_to());
        }
    }
}

/// 声明值与引用形态目录一致（文件搬家不改 form = 立刻红）。
fn rr3_ev_declared_chk(path: &Path, declared: &str, form: &str) -> Result<(), String> {
    if declared != form {
        return Err(format!(
            "证据文件 {} 的 form = {declared:?} 与引用形态目录 {form:?} 不一致",
            path.display()
        ));
    }
    Ok(())
}

/// frontmatter 解析（TOML 子集，手切零依赖——本 crate 主依赖保持为零）：
/// 首行 `+++` 开、下一行 `+++` 收，之间每行 `key = "value"`；key 须在册、
/// value 为一行双引号文本（内部不许出现双引号）；六键齐、缺一红、未知键红。
fn rr3_evidence_head(text: &str) -> Result<Vec<(&str, &str)>, String> {
    let mut lines = text.lines();
    let fields = rr3_ev_open(lines.next()).and_then(|()| rr3_ev_fields(lines))?;
    rr3_ev_required(&fields)?;
    Ok(fields)
}

/// 首行定界：必须是 `+++`。
fn rr3_ev_open(first: Option<&str>) -> Result<(), String> {
    if first.is_some_and(|l| l.trim() == "+++") {
        return Ok(());
    }
    Err("首行必须是 +++（frontmatter 定界）".to_string())
}

/// 收界前逐行取字段（空行跳过，收界 `+++` 即返回）；缺收界即红。
fn rr3_ev_fields<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> Result<Vec<(&'a str, &'a str)>, String> {
    let mut fields: Vec<(&str, &str)> = Vec::new();
    for raw in lines {
        let line = raw.trim();
        if rr3_ev_close(line) {
            return Ok(fields);
        }
        rr3_ev_line(line, &mut fields)?;
    }
    Err("frontmatter 缺收界 +++".to_string())
}

/// 收界行：`+++` 即 frontmatter 结束。
fn rr3_ev_close(line: &str) -> bool {
    line == "+++"
}

/// 非收界行：空行跳过，其余取一条字段（键值形状交给 `rr3_ev_field`；重复键红）。
fn rr3_ev_line<'a>(line: &'a str, fields: &mut Vec<(&'a str, &'a str)>) -> Result<(), String> {
    if line.is_empty() {
        return Ok(());
    }
    let (key, value) = rr3_ev_field(line)?;
    if fields.iter().any(|(k, _)| *k == key) {
        return Err(format!("重复键 {key:?}（同键只许声明一次）"));
    }
    fields.push((key, value));
    Ok(())
}

/// 单字段行：`key = "一行文本"`——键在册、值双引号包一行、值内不许再出现双引号
fn rr3_ev_field(line: &str) -> Result<(&str, &str), String> {
    let Some((key, value)) = line.split_once('=') else {
        return Err(format!("字段行缺少 '=': {line:?}"));
    };
    let key = key.trim();
    let value = value.trim();
    rr3_ev_key_chk(key)?;
    let inner = rr3_ev_quoted(key, value)?;
    Ok((key, inner))
}

/// 键在册（词表外即拒，不猜）。
fn rr3_ev_key_chk(key: &str) -> Result<(), String> {
    if RR3_EVIDENCE_KEYS.contains(&key) {
        return Ok(());
    }
    Err(format!(
        "未知键 {key:?}（只认 {}）",
        RR3_EVIDENCE_KEYS.join("/")
    ))
}

/// 双引号值：剥离首尾引号，值内不许再出现双引号（一行文本的形制）。
fn rr3_ev_quoted<'a>(key: &str, value: &'a str) -> Result<&'a str, String> {
    let inner = rr3_quoted_inner(key, value)?;
    if inner.contains('"') {
        return Err(format!("{key} 的值内不许出现双引号: {value:?}"));
    }
    Ok(inner)
}

/// 剥离首尾双引号；不成对即点名。
fn rr3_quoted_inner<'a>(key: &str, value: &'a str) -> Result<&'a str, String> {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .ok_or_else(|| format!("{key} 的值必须是一行双引号文本: {value:?}"))
}

/// 必填键核对：字段集必须覆盖 [`RR3_EVIDENCE_KEYS`] 全集
fn rr3_ev_required(fields: &[(&str, &str)]) -> Result<(), String> {
    RR3_EVIDENCE_KEYS
        .iter()
        .find(|key| !fields.iter().any(|(k, _)| k == *key))
        .map_or(Ok(()), |key| Err(format!("缺必填键 {key:?}")))
}

#[cfg(test)]
mod tests;

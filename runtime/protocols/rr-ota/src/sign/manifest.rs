// SPDX-License-Identifier: Apache-2.0
//! manifest 严格解析与渲染：字段顺序固定、ASCII、LF 结尾，任一形制漂移 fail-closed 拒。

use std::fmt::Write as _;

use super::hex::{rr3_hex_decode, rr3_hex_encode};
use super::version::rr3_version_parse;
use super::{Rr3OtaManifest, RR3_OTA_KIND_ROOTFS, RR3_OTA_MANIFEST_HEADER, RR3_OTA_MANIFEST_MAX};

/// manifest 的五个字符串字段（顺序与文法绑定）。
struct Rr3Meta<'a> {
    kind: &'a str,
    platform: &'a str,
    board: &'a str,
    version: &'a str,
    image: &'a str,
}

/// 取五个字符串字段并做值域校验（kind 封闭词 / 词形 / 版本 / 文件名）。
fn rr3_meta_fields<'a>(lines: &[&'a str]) -> Result<Rr3Meta<'a>, String> {
    let kind = rr3_field(lines[1], "kind")?;
    let platform = rr3_field(lines[2], "platform")?;
    let board = rr3_field(lines[3], "board")?;
    let version = rr3_field(lines[4], "version")?;
    let image = rr3_field(lines[5], "image")?;
    rr3_manifest_meta(kind, platform, board, version, image)?;
    Ok(Rr3Meta {
        kind,
        platform,
        board,
        version,
        image,
    })
}

/// 解析 manifest：首行 + 八个固定字段，顺序不可变。
pub fn rr3_manifest_parse(bytes: &[u8]) -> Result<Rr3OtaManifest<'_>, String> {
    let lines = rr3_manifest_lines(bytes)?;
    let meta = rr3_meta_fields(&lines)?;
    let (bytes, sha256, key_id) = rr3_manifest_ids(
        rr3_field(lines[6], "bytes")?,
        rr3_field(lines[7], "sha256")?,
        rr3_field(lines[8], "key_id")?,
    )?;
    Ok(Rr3OtaManifest {
        kind: meta.kind,
        platform: meta.platform,
        board: meta.board,
        version: meta.version,
        image: meta.image,
        bytes,
        sha256,
        key_id,
    })
}

/// 数值/摘要字段：字节数、镜像 SHA-256、签发 key_id。
fn rr3_manifest_ids(
    bytes: &str,
    sha256: &str,
    key_id: &str,
) -> Result<(u64, [u8; 32], [u8; 8]), String> {
    Ok((
        rr3_u64_parse(bytes, "bytes")?,
        rr3_hex_decode(sha256, "sha256")?,
        rr3_hex_decode(key_id, "key_id")?,
    ))
}

/// 文本字面形制：ASCII / CR/NUL / 其他控制字符（单趟判定，逐因点名）。
fn rr3_text_shape(text: &str, what: &str) -> Result<(), String> {
    let fails = [
        (text.is_ascii(), "只允许 ASCII"),
        (
            !text.chars().any(|c| matches!(c, '\r' | '\0')),
            "不得含 CR/NUL（统一 LF 结尾）",
        ),
        (
            !text
                .bytes()
                .any(|b| matches!(b, 0..=0x09 | 0x0b..=0x1f | 0x7f)),
            "不得含控制字符",
        ),
    ];
    if let Some((_, why)) = fails.iter().find(|(ok, _)| !*ok) {
        return Err(format!("{what} {why}"));
    }
    Ok(())
}

/// 行式文本公共形制：上限、UTF-8/ASCII、控制字符、LF 结尾、末尾无空行。
pub(crate) fn rr3_lf_body<'a>(bytes: &'a [u8], max: usize, what: &str) -> Result<&'a str, String> {
    if bytes.len() > max {
        return Err(format!("{what} 过长（{} 字节 > 上限 {max}）", bytes.len()));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{what} 不是 UTF-8: {e}"))?;
    rr3_text_shape(text, what)?;
    let body = text
        .strip_suffix('\n')
        .ok_or_else(|| format!("{what} 必须以 LF 结尾"))?;
    if body.ends_with('\n') {
        return Err(format!("{what} 末尾不得有空行"));
    }
    Ok(body)
}

/// manifest 字节层形制（公共 LF 形制 + manifest 上限与措辞）。
fn rr3_manifest_body(bytes: &[u8]) -> Result<&str, String> {
    rr3_lf_body(bytes, RR3_OTA_MANIFEST_MAX, "manifest")
}

/// 形制面：九行与首行（正文由 [`rr3_manifest_body`] 定型）。
fn rr3_manifest_lines(bytes: &[u8]) -> Result<Vec<&str>, String> {
    let body = rr3_manifest_body(bytes)?;
    let lines: Vec<&str> = body.split('\n').collect();
    if lines.len() != 9 {
        return Err(format!(
            "manifest 行数应为 9（首行 + 8 字段），实得 {}",
            lines.len()
        ));
    }
    if lines[0] != RR3_OTA_MANIFEST_HEADER {
        return Err(format!(
            "manifest 首行非法（期望 {RR3_OTA_MANIFEST_HEADER:?}，实得 {:?}）",
            lines[0]
        ));
    }
    Ok(lines)
}

/// 字段值域：kind 封闭词、平台/板型词形、版本三段、image 单路径分量。
fn rr3_manifest_meta(
    kind: &str,
    platform: &str,
    board: &str,
    version: &str,
    image: &str,
) -> Result<(), String> {
    if kind != RR3_OTA_KIND_ROOTFS {
        return Err(format!(
            "kind={kind:?} 不在本版支持面（只认 {RR3_OTA_KIND_ROOTFS:?}）"
        ));
    }
    rr3_token_check(platform, 32, "platform")?;
    rr3_token_check(board, 32, "board")?;
    rr3_version_parse(version)?;
    rr3_image_name_check(image)
}

/// 按固定字段序渲染 manifest（以 LF 结尾，签名就签这份字节）。
pub fn rr3_manifest_render(m: &Rr3OtaManifest<'_>) -> String {
    let mut out = String::with_capacity(320);
    let _ = writeln!(out, "{RR3_OTA_MANIFEST_HEADER}");
    let _ = writeln!(out, "kind={}", m.kind);
    let _ = writeln!(out, "platform={}", m.platform);
    let _ = writeln!(out, "board={}", m.board);
    let _ = writeln!(out, "version={}", m.version);
    let _ = writeln!(out, "image={}", m.image);
    let _ = writeln!(out, "bytes={}", m.bytes);
    let _ = writeln!(out, "sha256={}", rr3_hex_encode(&m.sha256));
    let _ = writeln!(out, "key_id={}", rr3_hex_encode(&m.key_id));
    out
}

fn rr3_field<'a>(line: &'a str, want: &str) -> Result<&'a str, String> {
    let (k, v) = line
        .split_once('=')
        .ok_or_else(|| format!("字段行缺 '='：{line:?}"))?;
    if k != want {
        return Err(format!(
            "字段顺序/名称不符：期望 {want:?}，实得 {k:?}（缺字段、重复或未知字段）"
        ));
    }
    if v.is_empty() {
        return Err(format!("字段 {want} 不得为空"));
    }
    if v.contains('=') {
        return Err(format!("字段 {want} 含多余 '='"));
    }
    Ok(v)
}

/// 词形字节：小写字母/数字/'-'/'_'。
fn rr3_token_byte(b: u8) -> bool {
    b.is_ascii_lowercase() | b.is_ascii_digit() | (b == b'-') | (b == b'_')
}

/// 词形 token 门（platform/board 等单路径分量字段共用真值；跨 crate 单点复用）。
pub fn rr3_token_check(s: &str, max: usize, what: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{what} 不得为空"));
    }
    if s.len() > max {
        return Err(format!("{what} 过长（{} > {max}）", s.len()));
    }
    let first = s.as_bytes()[0];
    let last = s.as_bytes()[s.len() - 1];
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return Err(format!("{what} 必须以字母/数字开头和结尾: {s:?}"));
    }
    if !s.bytes().all(rr3_token_byte) {
        return Err(format!("{what} 只允许小写字母/数字/'-'/'_'（实得 {s:?}）"));
    }
    Ok(())
}

/// 镜像名允许字节：字母/数字/'.'/'-'/'_'（单一路径分量）。
fn rr3_image_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() | matches!(b, b'.' | b'_' | b'-')
}

fn rr3_image_name_check(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("image 不得为空".into());
    }
    if s.len() > 128 {
        return Err(format!("image 名过长（{} > 128）", s.len()));
    }
    let bad = |what: &str| format!("image {what}: {s:?}");
    let first = s.as_bytes()[0];
    if !first.is_ascii_alphanumeric() {
        return Err(bad("必须以字母/数字开头"));
    }
    if s == "." || s.contains("..") {
        return Err(bad("不得含 '..'（路径穿越）"));
    }
    if !s.bytes().all(rr3_image_byte) {
        return Err(bad("只允许单一路径分量（字母/数字/'.'/'-'/'_'）"));
    }
    Ok(())
}

pub(crate) fn rr3_u64_parse(s: &str, what: &str) -> Result<u64, String> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{what} 只收十进制无符号整数（实得 {s:?}）"));
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(format!("{what} 不得有前导零（实得 {s:?}）"));
    }
    s.parse::<u64>()
        .map_err(|e| format!("{what} 解析失败（{s:?}）: {e}"))
}

// SPDX-License-Identifier: Apache-2.0
//! 系统更新索引 v1（U1）：行式严格文法、受信镜像主机、Ed25519 验签与
//! 按通道 serial 防回滚模型。签名对象是索引原始字节；解析、验签与状态判定
//! 均纯函数，主机与板侧共用同一判据。

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use crate::sign::{
    rr3_hex_encode, rr3_keyid_parse, rr3_lf_body, rr3_sign, rr3_token_check, rr3_u64_parse,
    rr3_verify_raw, rr3_version_parse,
};

/// 索引首行（与签名 manifest 同风格的显式版本头）。
pub const RR3_INDEX_HEADER: &str = "rock3-update-index v1";
/// 索引字节上限（防病态输入；正常索引远小于此）。
pub const RR3_INDEX_MAX: usize = 64 * 1024;
/// 当前唯一发布通道词表。
pub const RR3_INDEX_CHANNELS: [&str; 1] = ["stable"];

/// 一条目标当前版本行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3IndexTarget<'a> {
    pub platform: &'a str,
    pub board: &'a str,
    pub version: &'a str,
    pub base_url: &'a str,
}

/// 一条补充镜像 URL（同目标可多行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3IndexMirror<'a> {
    pub platform: &'a str,
    pub board: &'a str,
    pub url: &'a str,
}

/// 暂停某目标更新（带原因码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3IndexPause<'a> {
    pub platform: &'a str,
    pub board: &'a str,
    pub reason: &'a str,
}

/// 撤版某目标某版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3IndexWithdraw<'a> {
    pub platform: &'a str,
    pub board: &'a str,
    pub version: &'a str,
}

/// 解析后的更新索引（借用输入字节切片）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3UpdateIndex<'a> {
    pub channel: &'a str,
    pub serial: u64,
    pub generated_unix: u64,
    pub min_supported: &'a str,
    pub key_id: [u8; 8],
    pub targets: Vec<Rr3IndexTarget<'a>>,
    pub mirrors: Vec<Rr3IndexMirror<'a>>,
    pub pauses: Vec<Rr3IndexPause<'a>>,
    pub withdraws: Vec<Rr3IndexWithdraw<'a>>,
}

/// 索引 serial 防回滚状态（按通道独立保存）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3IndexState {
    pub serial: u64,
    pub sha256: [u8; 32],
}

struct Rr3IndexMeta<'a> {
    channel: &'a str,
    serial: u64,
    generated_unix: u64,
    min_supported: &'a str,
    key_id: [u8; 8],
}

fn rr3_kv<'a>(line: &'a str, want: &str) -> Result<&'a str, String> {
    let (k, v) = line
        .split_once('=')
        .ok_or_else(|| format!("索引元数据行缺 '=': {line:?}"))?;
    if k != want || v.is_empty() || v.contains('=') {
        return Err(format!("索引元数据字段非法：期望 {want:?}，实得 {line:?}"));
    }
    Ok(v)
}

fn rr3_meta_parse<'a>(lines: &[&'a str], want_channel: &str) -> Result<Rr3IndexMeta<'a>, String> {
    if lines.len() < 6 || lines[0] != RR3_INDEX_HEADER {
        return Err(format!("索引首行必须为 {RR3_INDEX_HEADER:?}"));
    }
    let channel = rr3_kv(lines[1], "channel")?;
    if !RR3_INDEX_CHANNELS.contains(&channel) || channel != want_channel {
        return Err(format!("索引 channel 不匹配或非法: {channel:?}"));
    }
    let serial = rr3_u64_parse(rr3_kv(lines[2], "serial")?, "serial")?;
    let generated_unix = rr3_u64_parse(rr3_kv(lines[3], "generated_unix")?, "generated_unix")?;
    let min_supported = rr3_kv(lines[4], "min_supported")?;
    rr3_version_parse(min_supported)?;
    let key_id = rr3_keyid_parse(rr3_kv(lines[5], "key_id")?)?;
    Ok(Rr3IndexMeta {
        channel,
        serial,
        generated_unix,
        min_supported,
        key_id,
    })
}

/// 取 URL 主机名：只收 https，拒绝 userinfo/端口/控制字符。
pub fn rr3_index_host(url: &str) -> Result<&str, String> {
    if url.is_empty() || url.len() > 512 || !url.is_ascii() {
        return Err("URL 必须为 1..=512 字节 ASCII".into());
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("URL 不得含空白或控制字符".into());
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("URL 必须为 https: {url:?}"))?;
    let end = rest.find('/').unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() || host.contains('@') || host.contains(':') || host.starts_with('.') {
        return Err(format!("URL 主机非法: {url:?}"));
    }
    Ok(host)
}

fn rr3_url_check(url: &str, hosts: &[&str]) -> Result<(), String> {
    let host = rr3_index_host(url)?;
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Err(format!("URL 主机 {host:?} 不在受信清单"));
    }
    Ok(())
}

fn rr3_args<'a>(line: &'a str, want: &str, n: usize) -> Result<Vec<&'a str>, String> {
    let parts: Vec<&str> = line.split(' ').collect();
    if parts.len() != n + 1 || parts[0] != want {
        return Err(format!("索引行非法（期望 {want} + {n} 字段）: {line:?}"));
    }
    if parts[1..].iter().any(|p| p.is_empty()) {
        return Err(format!("索引行含空字段: {line:?}"));
    }
    Ok(parts)
}

fn rr3_target_parse<'a>(line: &'a str, hosts: &[&str]) -> Result<Rr3IndexTarget<'a>, String> {
    let p = rr3_args(line, "target", 4)?;
    rr3_token_check(p[1], 32, "platform")?;
    rr3_token_check(p[2], 32, "board")?;
    rr3_version_parse(p[3])?;
    rr3_url_check(p[4], hosts)?;
    Ok(Rr3IndexTarget {
        platform: p[1],
        board: p[2],
        version: p[3],
        base_url: p[4],
    })
}

fn rr3_mirror_parse<'a>(line: &'a str, hosts: &[&str]) -> Result<Rr3IndexMirror<'a>, String> {
    let p = rr3_args(line, "mirror", 3)?;
    rr3_token_check(p[1], 32, "platform")?;
    rr3_token_check(p[2], 32, "board")?;
    rr3_url_check(p[3], hosts)?;
    Ok(Rr3IndexMirror {
        platform: p[1],
        board: p[2],
        url: p[3],
    })
}

fn rr3_pause_parse<'a>(line: &'a str) -> Result<Rr3IndexPause<'a>, String> {
    let p = rr3_args(line, "pause", 3)?;
    rr3_token_check(p[1], 32, "platform")?;
    rr3_token_check(p[2], 32, "board")?;
    rr3_token_check(p[3], 32, "reason")?;
    Ok(Rr3IndexPause {
        platform: p[1],
        board: p[2],
        reason: p[3],
    })
}

fn rr3_withdraw_parse<'a>(line: &'a str) -> Result<Rr3IndexWithdraw<'a>, String> {
    let p = rr3_args(line, "withdraw", 3)?;
    rr3_token_check(p[1], 32, "platform")?;
    rr3_token_check(p[2], 32, "board")?;
    rr3_version_parse(p[3])?;
    Ok(Rr3IndexWithdraw {
        platform: p[1],
        board: p[2],
        version: p[3],
    })
}

fn rr3_rank(prefix: &str) -> Option<u8> {
    match prefix {
        "target" => Some(0),
        "mirror" => Some(1),
        "pause" => Some(2),
        "withdraw" => Some(3),
        _ => None,
    }
}

fn rr3_target_dup(list: &[Rr3IndexTarget<'_>], t: &Rr3IndexTarget<'_>) -> bool {
    list.iter()
        .any(|x| x.platform == t.platform && x.board == t.board)
}

fn rr3_mirror_dup(list: &[Rr3IndexMirror<'_>], m: &Rr3IndexMirror<'_>) -> bool {
    list.iter()
        .any(|x| x.platform == m.platform && x.board == m.board && x.url == m.url)
}

fn rr3_pause_dup(list: &[Rr3IndexPause<'_>], p: &Rr3IndexPause<'_>) -> bool {
    list.iter()
        .any(|x| x.platform == p.platform && x.board == p.board)
}

fn rr3_withdraw_dup(list: &[Rr3IndexWithdraw<'_>], w: &Rr3IndexWithdraw<'_>) -> bool {
    list.iter()
        .any(|x| x.platform == w.platform && x.board == w.board && x.version == w.version)
}

fn rr3_withdrawn<'a>(id: &Rr3UpdateIndex<'a>, t: &Rr3IndexTarget<'a>) -> Result<(), String> {
    if id
        .withdraws
        .iter()
        .any(|w| w.platform == t.platform && w.board == t.board && w.version == t.version)
    {
        return Err(format!(
            "target 版本已被 withdraw 撤版：{} {} {}",
            t.platform, t.board, t.version
        ));
    }
    Ok(())
}

/// 严格解析更新索引：固定首行与元数据顺序、目标/镜像/暂停/撤版分节有序，
/// 目标版本与撤版冲突、重复项、未知行、非受信主机一律拒。
pub fn rr3_index_parse<'a>(
    bytes: &'a [u8],
    want_channel: &str,
    hosts: &[&str],
) -> Result<Rr3UpdateIndex<'a>, String> {
    let body = rr3_lf_body(bytes, RR3_INDEX_MAX, "索引")?;
    let lines: Vec<&'a str> = body.split('\n').collect();
    if lines.iter().any(|l| l.is_empty()) {
        return Err("索引不得含空行".into());
    }
    let meta = rr3_meta_parse(&lines, want_channel)?;
    let mut idx = Rr3UpdateIndex {
        channel: meta.channel,
        serial: meta.serial,
        generated_unix: meta.generated_unix,
        min_supported: meta.min_supported,
        key_id: meta.key_id,
        targets: Vec::new(),
        mirrors: Vec::new(),
        pauses: Vec::new(),
        withdraws: Vec::new(),
    };
    let mut last_rank = 0u8;
    for line in &lines[6..] {
        let (prefix, _) = line
            .split_once(' ')
            .ok_or_else(|| format!("未知索引行: {line:?}"))?;
        let rank = rr3_rank(prefix).ok_or_else(|| format!("未知索引行: {line:?}"))?;
        if rank < last_rank {
            return Err("索引分节顺序必须为 target/mirror/pause/withdraw".into());
        }
        last_rank = rank;
        match rank {
            0 => {
                let t = rr3_target_parse(line, hosts)?;
                if rr3_target_dup(&idx.targets, &t) {
                    return Err(format!("重复 target: {} {}", t.platform, t.board));
                }
                idx.targets.push(t);
            }
            1 => {
                let m = rr3_mirror_parse(line, hosts)?;
                if rr3_mirror_dup(&idx.mirrors, &m) {
                    return Err(format!("重复 mirror: {} {} {}", m.platform, m.board, m.url));
                }
                idx.mirrors.push(m);
            }
            2 => {
                let p = rr3_pause_parse(line)?;
                if rr3_pause_dup(&idx.pauses, &p) {
                    return Err(format!("重复 pause: {} {}", p.platform, p.board));
                }
                idx.pauses.push(p);
            }
            _ => {
                let w = rr3_withdraw_parse(line)?;
                if rr3_withdraw_dup(&idx.withdraws, &w) {
                    return Err(format!(
                        "重复 withdraw: {} {} {}",
                        w.platform, w.board, w.version
                    ));
                }
                idx.withdraws.push(w);
            }
        }
    }
    for t in &idx.targets {
        rr3_withdrawn(&idx, t)?;
    }
    Ok(idx)
}

/// 按固定分节顺序渲染索引（LF 结尾；签名对象即这份字节）。
pub fn rr3_index_render(idx: &Rr3UpdateIndex<'_>) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(out, "{RR3_INDEX_HEADER}");
    let _ = writeln!(out, "channel={}", idx.channel);
    let _ = writeln!(out, "serial={}", idx.serial);
    let _ = writeln!(out, "generated_unix={}", idx.generated_unix);
    let _ = writeln!(out, "min_supported={}", idx.min_supported);
    let _ = writeln!(out, "key_id={}", rr3_hex_encode(&idx.key_id));
    for t in &idx.targets {
        let _ = writeln!(
            out,
            "target {} {} {} {}",
            t.platform, t.board, t.version, t.base_url
        );
    }
    for m in &idx.mirrors {
        let _ = writeln!(out, "mirror {} {} {}", m.platform, m.board, m.url);
    }
    for p in &idx.pauses {
        let _ = writeln!(out, "pause {} {} {}", p.platform, p.board, p.reason);
    }
    for w in &idx.withdraws {
        let _ = writeln!(out, "withdraw {} {} {}", w.platform, w.board, w.version);
    }
    out
}

/// 对索引原始字节签名（Ed25519 分离式；key_id 取自签发公钥派生）。
pub fn rr3_index_sign(bytes: &[u8], seed: &[u8; 32]) -> [u8; 64] {
    rr3_sign(bytes, seed)
}

/// 解析 + 验签：先按文法验索引并取 key_id，再用公钥对原始字节严格验签。
pub fn rr3_index_verify<'a>(
    bytes: &'a [u8],
    sig_hex: &str,
    pubkey_hex: &str,
    want_channel: &str,
    hosts: &[&str],
) -> Result<Rr3UpdateIndex<'a>, String> {
    let idx = rr3_index_parse(bytes, want_channel, hosts)?;
    rr3_verify_raw(bytes, sig_hex, pubkey_hex, idx.key_id)?;
    Ok(idx)
}

/// 索引原始字节 SHA-256（防回滚状态记录用）。
pub fn rr3_index_digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// serial 防回滚：回退、同 serial 不同摘要一律拒；同 serial 同摘要可幂等接受。
pub fn rr3_index_accept(
    state: Option<&Rr3IndexState>,
    serial: u64,
    sha256: [u8; 32],
) -> Result<Rr3IndexState, String> {
    if let Some(s) = state {
        if serial < s.serial {
            return Err(format!(
                "索引 serial 回退（收到 {serial} < 已存 {}）",
                s.serial
            ));
        }
        if serial == s.serial && sha256 != s.sha256 {
            return Err(format!("同 serial {serial} 不同摘要（拒）"));
        }
    }
    Ok(Rr3IndexState { serial, sha256 })
}

/// 按平台/板型查当前目标行。
pub fn rr3_index_find<'a>(
    idx: &'a Rr3UpdateIndex<'a>,
    platform: &str,
    board: &str,
) -> Option<&'a Rr3IndexTarget<'a>> {
    idx.targets
        .iter()
        .find(|t| t.platform == platform && t.board == board)
}

#[cfg(test)]
mod tests;

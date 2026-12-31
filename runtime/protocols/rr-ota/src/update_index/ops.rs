// SPDX-License-Identifier: Apache-2.0
//! 更新索引副产物：渲染、签名/验签、摘要与状态比较。

use std::fmt::Write;

use sha2::{Digest, Sha256};

use super::{rr3_index_parse, Rr3IndexState, Rr3IndexTarget, Rr3UpdateIndex, RR3_INDEX_HEADER};
use crate::sign::{rr3_hex_encode, rr3_sign, rr3_verify_raw};

/// 按固定分节顺序渲染索引（LF 结尾；签名对象即这份字节）。
pub fn rr3_index_render(idx: &Rr3UpdateIndex<'_>) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(out, "{RR3_INDEX_HEADER}");
    let _ = writeln!(out, "channel {}", idx.channel);
    let _ = writeln!(out, "serial {}", idx.serial);
    let _ = writeln!(out, "generated_unix {}", idx.generated_unix);
    let _ = writeln!(out, "min_supported {}", idx.min_supported);
    let _ = writeln!(out, "key_id {}", rr3_hex_encode(&idx.key_id));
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

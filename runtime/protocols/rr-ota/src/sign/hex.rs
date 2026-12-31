// SPDX-License-Identifier: Apache-2.0
//! 十六进制编解码：小写十六进制是 manifest 与密钥文本的唯一外形。

use std::fmt::Write as _;

/// 小写十六进制编码。
pub fn rr3_hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// 32 字节种子 / 公钥的十六进制解析（必须 64 位小写十六进制）。
pub fn rr3_seed_parse(hex: &str) -> Result<[u8; 32], String> {
    rr3_hex_decode(hex, "seed")
}

/// 64 字节签名的十六进制解析（必须 128 位小写十六进制）。
pub fn rr3_signature_parse(hex: &str) -> Result<[u8; 64], String> {
    rr3_hex_decode(hex, "signature")
}

/// 公钥十六进制解析。
pub fn rr3_pubkey_parse(hex: &str) -> Result<[u8; 32], String> {
    rr3_hex_decode(hex, "pubkey")
}

/// 32 字节 SHA-256 摘要十六进制解析（必须 64 位小写十六进制）。
pub fn rr3_digest_parse(hex: &str) -> Result<[u8; 32], String> {
    rr3_hex_decode(hex, "sha256")
}

/// 8 字节 key_id 十六进制解析（16 位小写）。
pub fn rr3_keyid_parse(hex: &str) -> Result<[u8; 8], String> {
    rr3_hex_decode(hex, "key_id")
}

pub(super) fn rr3_hex_decode<const N: usize>(s: &str, what: &str) -> Result<[u8; N], String> {
    if s.len() != N * 2 {
        return Err(format!(
            "{what} 必须是 {} 位小写十六进制（实得 {} 位）",
            N * 2,
            s.len()
        ));
    }
    let mut out = [0u8; N];
    for (i, chunk) in s.as_bytes().chunks_exact(2).enumerate() {
        let hi = rr3_hex_nibble(chunk[0], what)?;
        let lo = rr3_hex_nibble(chunk[1], what)?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn rr3_hex_nibble(b: u8, what: &str) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(format!("{what} 只收小写十六进制（非法字节 0x{b:02x}）")),
    }
}

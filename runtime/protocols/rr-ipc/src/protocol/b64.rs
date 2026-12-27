// SPDX-License-Identifier: Apache-2.0
//! base64 编码（RFC 4648 标准字母表 + 填充）——线格式层的二进制承载原语。
//!
//! 0.0.5 批C① 自 rr3-sense 塌缩归一（方案 §12.3）：PCM 二进制进 JSON 的唯一通道
//! 属线格式（0.0.7 批B 字节层下沉的同层），sense 不该私带线格式工具。手写不引
//! 第三方编解码依赖，RFC 4648 §10 的权威向量钉死正确性。

// Vec/String 取自 alloc 而非 std——std 目标上两者是同一类型，零行为差异；
// 裸金属目标配 `-Z build-std=alloc,core` 即可编译（body.rs 同款）。
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

const RR3_B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// base64 解码失败原因（fail-closed：非法输入一律拒，不静默截断/补零）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3Base64Error {
    /// 长度不是 4 的倍数（RFC 4648 带填充的组宽）
    BadLength { got: usize },
    /// 出现字母表外的字符
    BadChar { at: usize, c: char },
    /// `=` 位置非法（非末组、非尾部，或填充后又接数据字符）
    BadPadding { at: usize },
    /// 末组填充位非零（RFC 4648 §3.5 要求未用位清零，非规范编码拒收）
    BadPadBits { at: usize },
}

/// ASCII → 6bit 反向查表；非字母表字符置 0xFF（哨兵）。
const fn rr3_b64_rev_table() -> [u8; 256] {
    let mut t = [0xFFu8; 256];
    let mut i = 0;
    while i < 64 {
        t[RR3_B64_ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    t
}

/// 反向查表实例（编译期生成）：解码热路径不再每帧重算 256 字节表。
const RR3_B64_REV: [u8; 256] = rr3_b64_rev_table();

/// base64 编码（带填充）。每组 3 字节 → 4 字符；尾部不足 3 字节以 `=` 补位。
pub fn rr3_base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(RR3_B64_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(RR3_B64_ALPHABET[(n >> 12) as usize & 63] as char);
        rr3_b64_tail(n, chunk.len(), &mut out);
    }
    out
}

/// 每组末两字符：数据不足则以 `=` 补位（`len` = 本组实际字节数）。
fn rr3_b64_tail(n: u32, len: usize, out: &mut String) {
    out.push(if len > 1 {
        RR3_B64_ALPHABET[(n >> 6) as usize & 63] as char
    } else {
        '='
    });
    out.push(if len > 2 {
        RR3_B64_ALPHABET[n as usize & 63] as char
    } else {
        '='
    });
}

/// 单个字符取值：`=` 回 `None`（仅末组末两位合法），非法填充/字符 fail-closed 回错。
fn rr3_b64_cell(
    c: u8,
    i: usize,
    last: bool,
    base: usize,
    table: &[u8; 256],
) -> Result<Option<u8>, Rr3Base64Error> {
    if c == b'=' {
        if !last || i < 2 {
            return Err(Rr3Base64Error::BadPadding { at: base + i });
        }
        return Ok(None);
    }
    let v = table[c as usize];
    if v == 0xFF {
        return Err(Rr3Base64Error::BadChar {
            at: base + i,
            c: c as char,
        });
    }
    Ok(Some(v))
}

/// 单组 4 字符 → 24bit 值与填充位数；非法填充/字符按 fail-closed 回错。
fn rr3_b64_group(
    grp: &[u8],
    last: bool,
    base: usize,
    table: &[u8; 256],
) -> Result<(u32, usize), Rr3Base64Error> {
    let mut vals = [0u8; 4];
    let mut pad = 0usize;
    for (i, &c) in grp.iter().enumerate() {
        let Some(v) = rr3_b64_cell(c, i, last, base, table)? else {
            pad += 1;
            continue;
        };
        if pad > 0 {
            return Err(Rr3Base64Error::BadPadding { at: base + i });
        }
        vals[i] = v;
    }
    rr3_b64_pad_bits(&vals, pad, base)?;
    let n = ((vals[0] as u32) << 18)
        | ((vals[1] as u32) << 12)
        | ((vals[2] as u32) << 6)
        | (vals[3] as u32);
    Ok((n, pad))
}

/// RFC 4648 §3.5：带填充末组未用位必须为 0（`==` 查第 2 字符低 4 位，
/// `=` 查第 3 字符低 2 位）；非零即非规范编码，fail-closed 拒收。
fn rr3_b64_pad_bits(vals: &[u8; 4], pad: usize, base: usize) -> Result<(), Rr3Base64Error> {
    let (idx, mask) = match pad {
        2 => (1, 0x0F),
        1 => (2, 0x03),
        _ => return Ok(()),
    };
    if vals[idx] & mask != 0 {
        return Err(Rr3Base64Error::BadPadBits { at: base + idx });
    }
    Ok(())
}

/// base64 解码（RFC 4648 标准字母表带填充）。非法输入一律 `Err`——
/// `=` 只许出现在末组尾部、字母表外字符即拒（fail-closed，不做"尽力而为"）。
pub fn rr3_base64_decode(s: &str) -> Result<Vec<u8>, Rr3Base64Error> {
    let bytes = s.as_bytes();
    rr3_b64_len_ok(bytes)?;
    let table = &RR3_B64_REV;
    let groups = bytes.len() / 4;
    let mut out = Vec::with_capacity(groups * 3);
    for g in 0..groups {
        let grp = &bytes[g * 4..g * 4 + 4];
        rr3_b64_decode_one(grp, g + 1 == groups, g * 4, table, &mut out)?;
    }
    Ok(out)
}

/// 单组解码落账：24bit 值按填充位落 1–3 字节。
fn rr3_b64_decode_one(
    grp: &[u8],
    last: bool,
    base: usize,
    table: &[u8; 256],
    out: &mut Vec<u8>,
) -> Result<(), Rr3Base64Error> {
    let (n, pad) = rr3_b64_group(grp, last, base, table)?;
    rr3_b64_push(n, pad, out);
    Ok(())
}

/// 组宽判据：带填充的 base64 长度必须是 4 的倍数。
fn rr3_b64_len_ok(bytes: &[u8]) -> Result<(), Rr3Base64Error> {
    if bytes.len() % 4 != 0 {
        return Err(Rr3Base64Error::BadLength { got: bytes.len() });
    }
    Ok(())
}

/// 一组 24 bit 按 padding 落 1–3 字节（pad=2 → 1B，pad=1 → 2B，否则 3B）。
fn rr3_b64_push(n: u32, pad: usize, out: &mut Vec<u8>) {
    out.push((n >> 16) as u8);
    if pad < 2 {
        out.push((n >> 8) as u8);
    }
    if pad < 1 {
        out.push(n as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4648 §10 的测试向量（权威字面量，不是实现回抄）
    #[test]
    fn base64_vectors() {
        let cases: [(&[u8], &str); 7] = [
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ];
        for (input, want) in cases {
            assert_eq!(rr3_base64_encode(input), want, "input={input:?}");
        }
    }

    /// 解码以同一份 RFC 4648 向量钉死，并证明 encode∘decode 是恒等
    #[test]
    fn base64_roundtrips() {
        let cases: [(&[u8], &str); 7] = [
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ];
        for (want, encoded) in cases {
            assert_eq!(
                rr3_base64_decode(encoded).unwrap(),
                want,
                "encoded={encoded}"
            );
            assert_eq!(rr3_base64_encode(want), encoded, "encoded={encoded}");
        }
    }

    /// 任意长度往返（覆盖 16bit 样点流的实际形态：640B 块 = 856 字符）
    #[test]
    fn base64_lengths() {
        for len in [1usize, 2, 3, 4, 5, 319, 320, 640, 960] {
            let raw: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let enc = rr3_base64_encode(&raw);
            assert_eq!(rr3_base64_decode(&enc).unwrap(), raw, "len={len}");
        }
    }

    /// fail-closed：非法长度 / 越界字符 / 错位填充一律拒
    #[test]
    fn base64_rej_input() {
        // 长度非 4 倍数
        assert_eq!(
            rr3_base64_decode("Zg="),
            Err(Rr3Base64Error::BadLength { got: 3 })
        );
        // 字母表外字符（`*` 在第 1 位）
        assert_eq!(
            rr3_base64_decode("Z*=="),
            Err(Rr3Base64Error::BadChar { at: 1, c: '*' })
        );
        // 非末组的填充
        assert_eq!(
            rr3_base64_decode("Zg==Zg=="),
            Err(Rr3Base64Error::BadPadding { at: 2 })
        );
        // 填充占据数据位（第 0 位 `=`）
        assert_eq!(
            rr3_base64_decode("=AAA"),
            Err(Rr3Base64Error::BadPadding { at: 0 })
        );
        // 填充之后又接数据字符
        assert_eq!(
            rr3_base64_decode("AA=A"),
            Err(Rr3Base64Error::BadPadding { at: 3 })
        );
        // 三位填充（`A===`）：首个填充即占数据位（i=1），位置约束使单组填充数
        // 结构上不可能超过两位
        assert_eq!(
            rr3_base64_decode("A==="),
            Err(Rr3Base64Error::BadPadding { at: 1 })
        );
    }

    /// RFC 4648 §3.5 严格化：末组填充位必须全 0；非规范等价编码拒收，
    /// 规范编码（编码器输出）照常通过。
    #[test]
    fn base64_rej_pad_bits() {
        assert_eq!(
            rr3_base64_decode("Zh=="),
            Err(Rr3Base64Error::BadPadBits { at: 1 })
        );
        assert_eq!(
            rr3_base64_decode("Zm9="),
            Err(Rr3Base64Error::BadPadBits { at: 2 })
        );
        assert_eq!(rr3_base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(rr3_base64_decode("Zm8=").unwrap(), b"fo");
        for raw in [b"f".as_slice(), b"fo".as_slice(), b"foo".as_slice()] {
            let enc = rr3_base64_encode(raw);
            assert_eq!(rr3_base64_decode(&enc).unwrap(), raw, "enc={enc}");
        }
    }
}

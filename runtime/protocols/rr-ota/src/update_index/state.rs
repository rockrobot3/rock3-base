// SPDX-License-Identifier: Apache-2.0
//! 索引 serial 防回滚状态的严格文本编解码（按通道独立落文件）。

use super::Rr3IndexState;
use crate::sign::{rr3_digest_parse, rr3_hex_encode, rr3_lf_body, rr3_u64_parse};

/// 状态文件首行（显式版本头）。
pub const RR3_STATE_HEADER: &str = "rock3-index-state v1";
/// 状态文件上界（正常不足 160 字节）。
pub const RR3_STATE_MAX: usize = 1024;

/// 渲染状态文件：固定四行 LF 结尾，签名/回读无须猜格式。
pub fn rr3_state_render(channel: &str, st: &Rr3IndexState) -> String {
    format!(
        "{RR3_STATE_HEADER}\nchannel {channel}\nserial {}\nsha256 {}\n",
        st.serial,
        rr3_hex_encode(&st.sha256)
    )
}

fn rr3_state_field<'a>(lines: &[&'a str], idx: usize, key: &str) -> Result<&'a str, String> {
    let line = lines.get(idx).copied().unwrap_or("");
    let val = line
        .strip_prefix(key)
        .and_then(|r| r.strip_prefix(' '))
        .filter(|v| !v.is_empty());
    val.ok_or_else(|| format!("索引状态字段非法（第 {} 行须为 {key} <值>）", idx + 1))
}

fn rr3_state_head(lines: &[&str]) -> Result<(), String> {
    let checks = [
        lines.len() == 4,
        lines.first().copied() == Some(RR3_STATE_HEADER),
    ];
    if checks.iter().any(|ok| !*ok) {
        return Err(format!(
            "索引状态形制非法：须为首行 {RR3_STATE_HEADER:?} 的四行文本"
        ));
    }
    Ok(())
}

fn rr3_state_u64(lines: &[&str]) -> Result<u64, String> {
    rr3_u64_parse(rr3_state_field(lines, 2, "serial")?, "索引状态 serial")
}

fn rr3_state_sha(lines: &[&str]) -> Result<[u8; 32], String> {
    rr3_digest_parse(rr3_state_field(lines, 3, "sha256")?)
}

fn rr3_state_meta(lines: &[&str], want_channel: &str) -> Result<Rr3IndexState, String> {
    let ch = rr3_state_field(lines, 1, "channel")?;
    if ch != want_channel {
        return Err(format!(
            "索引状态通道不符：文件 channel={ch:?}，期望 {want_channel:?}"
        ));
    }
    let serial = rr3_state_u64(lines)?;
    let sha256 = rr3_state_sha(lines)?;
    Ok(Rr3IndexState { serial, sha256 })
}

/// 解析状态文件：头、通道、serial、sha256 逐项校验，任何多余行/缺行即拒。
pub fn rr3_state_parse(bytes: &[u8], want_channel: &str) -> Result<Rr3IndexState, String> {
    let body = rr3_lf_body(bytes, RR3_STATE_MAX, "索引状态")?;
    let lines: Vec<&str> = body.split('\n').collect();
    rr3_state_head(&lines)?;
    rr3_state_meta(&lines, want_channel)
}

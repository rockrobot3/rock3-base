// SPDX-License-Identifier: Apache-2.0
//! WebSocket 单帧线格式：头解析、长度与掩码、有界编解码。

use super::Rr3WsErr;

pub const RR3_WS_MAX_PAYLOAD: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3WsH2 {
    pub fin: bool,
    pub op: u8,
    pub masked: bool,
    pub len7: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3WsFrame<'a> {
    pub op: u8,
    pub payload: &'a [u8],
}

pub fn rr3_ws_h2(b0: u8, b1: u8) -> Result<Rr3WsH2, Rr3WsErr> {
    if b0 & 0x70 != 0 {
        return Err(Rr3WsErr::BadFrame);
    }
    let op = b0 & 0x0F;
    if !rr3_op_ok(op) {
        return Err(Rr3WsErr::BadOp);
    }
    let fin = b0 & 0x80 != 0;
    let len7 = b1 & 0x7F;
    if rr3_is_ctrl(op) && (!fin || len7 > 125) {
        return Err(Rr3WsErr::BadFrame);
    }
    Ok(Rr3WsH2 {
        fin,
        op,
        masked: b1 & 0x80 != 0,
        len7,
    })
}

fn rr3_is_ctrl(op: u8) -> bool {
    op >= 0x8
}

fn rr3_op_ok(op: u8) -> bool {
    matches!(op, 0x0 | 0x1 | 0x2 | 0x8 | 0x9 | 0xA)
}

pub fn rr3_ws_ext_n(len7: u8) -> usize {
    match len7 {
        126 => 2,
        127 => 8,
        _ => 0,
    }
}

pub fn rr3_ws_len(len7: u8, ext: &[u8]) -> Result<usize, Rr3WsErr> {
    if len7 <= 125 {
        return Ok(usize::from(len7));
    }
    let n = rr3_ws_ext_n(len7);
    let raw = ext.get(..n).ok_or(Rr3WsErr::BadFrame)?;
    let v = raw.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b));
    rr3_len_check(len7, v)
}

fn rr3_len_check(len7: u8, v: u64) -> Result<usize, Rr3WsErr> {
    let min = if len7 == 126 { 126 } else { 65536 };
    if v < min {
        return Err(Rr3WsErr::BadFrame);
    }
    if v > RR3_WS_MAX_PAYLOAD as u64 {
        return Err(Rr3WsErr::TooLong);
    }
    Ok(v as usize)
}

pub fn rr3_ws_unmask(data: &mut [u8], mask: [u8; 4]) {
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
}

pub fn rr3_ws_frame_dec(raw: &mut [u8], from_cli: bool) -> Result<Rr3WsFrame<'_>, Rr3WsErr> {
    if raw.len() < 2 {
        return Err(Rr3WsErr::BadFrame);
    }
    let h = rr3_ws_h2(raw[0], raw[1])?;
    if h.masked != from_cli {
        return Err(Rr3WsErr::BadMask);
    }
    let ext_n = rr3_ws_ext_n(h.len7);
    let mpos = 2 + ext_n;
    let head_n = mpos + if h.masked { 4 } else { 0 };
    if raw.len() < head_n {
        return Err(Rr3WsErr::BadFrame);
    }
    let len = rr3_ws_len(h.len7, &raw[2..mpos])?;
    if raw.len() != head_n + len {
        return Err(Rr3WsErr::BadFrame);
    }
    let mask = rr3_take_mask(raw, h.masked, mpos, head_n)?;
    let payload = &mut raw[head_n..];
    if let Some(m) = mask {
        rr3_ws_unmask(payload, m);
    }
    if !h.fin || h.op == 0 {
        return Err(Rr3WsErr::Fragmented);
    }
    Ok(Rr3WsFrame {
        op: h.op,
        payload,
    })
}

fn rr3_take_mask(
    raw: &[u8],
    masked: bool,
    mpos: usize,
    head_n: usize,
) -> Result<Option<[u8; 4]>, Rr3WsErr> {
    if !masked {
        return Ok(None);
    }
    let s = raw.get(mpos..head_n).ok_or(Rr3WsErr::BadFrame)?;
    let mut m = [0u8; 4];
    m.copy_from_slice(s);
    Ok(Some(m))
}

pub fn rr3_ws_frame_put(
    op: u8,
    payload: &[u8],
    mask: Option<[u8; 4]>,
    out: &mut [u8],
) -> Result<usize, Rr3WsErr> {
    if !rr3_op_ok(op) || op == 0 || (rr3_is_ctrl(op) && payload.len() > 125) {
        return Err(Rr3WsErr::BadOp);
    }
    if payload.len() > RR3_WS_MAX_PAYLOAD {
        return Err(Rr3WsErr::TooLong);
    }
    let wide = payload.len() >= 126;
    let mbit = if mask.is_some() { 0x80 } else { 0 };
    let head_n = 2 + if wide { 2 } else { 0 } + if mask.is_some() { 4 } else { 0 };
    let total = head_n + payload.len();
    if out.len() < total {
        return Err(Rr3WsErr::OutSmall);
    }
    out[0] = 0x80 | op;
    if wide {
        out[1] = mbit | 126;
        out[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out[1] = mbit | payload.len() as u8;
    }
    let dpos = rr3_put_mask(out, mask, 2 + if wide { 2 } else { 0 });
    out[dpos..total].copy_from_slice(payload);
    if let Some(m) = mask {
        rr3_ws_unmask(&mut out[dpos..total], m);
    }
    Ok(total)
}

fn rr3_put_mask(out: &mut [u8], mask: Option<[u8; 4]>, pos: usize) -> usize {
    match mask {
        Some(m) => {
            out[pos..pos + 4].copy_from_slice(&m);
            pos + 4
        }
        None => pos,
    }
}

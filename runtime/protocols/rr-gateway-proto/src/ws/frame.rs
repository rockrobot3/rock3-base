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

const OP_OK: [bool; 16] = [
    true, true, true, false, false, false, false, false, true, true, true, false, false, false,
    false, false,
];
const OP_CTRL: [bool; 16] = [
    false, false, false, false, false, false, false, false, true, true, true, false, false, false,
    false, false,
];

pub fn rr3_ws_h2(b0: u8, b1: u8) -> Result<Rr3WsH2, Rr3WsErr> {
    let op = b0 & 0x0F;
    let len7 = b1 & 0x7F;
    let fin = b0 & 0x80 != 0;
    let ctrl_bad = OP_CTRL[op as usize] & (!fin | (len7 > 125));
    if (b0 & 0x70 != 0) | ctrl_bad {
        return Err(Rr3WsErr::BadFrame);
    }
    if !OP_OK[op as usize] {
        return Err(Rr3WsErr::BadOp);
    }
    Ok(Rr3WsH2 {
        fin,
        op,
        masked: b1 & 0x80 != 0,
        len7,
    })
}

pub fn rr3_ws_ext_n(len7: u8) -> usize {
    usize::from(len7 == 126) * 2 + usize::from(len7 == 127) * 8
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
    let min = 126 + (len7 as u64 - 126) * (65536 - 126);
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

struct Rr3WsHead {
    h: Rr3WsH2,
    head_n: usize,
    len: usize,
    mask: Option<[u8; 4]>,
}

pub fn rr3_ws_frame_dec(raw: &mut [u8], from_cli: bool) -> Result<Rr3WsFrame<'_>, Rr3WsErr> {
    let Rr3WsHead {
        h,
        head_n,
        len,
        mask,
    } = rr3_ws_frame_head(raw, from_cli)?;
    if raw.len() != head_n + len {
        return Err(Rr3WsErr::BadFrame);
    }
    if !h.fin | (h.op == 0) {
        return Err(Rr3WsErr::Fragmented);
    }
    let payload = &mut raw[head_n..];
    rr3_ws_unmask(payload, mask.unwrap_or([0; 4]));
    Ok(Rr3WsFrame { op: h.op, payload })
}

fn rr3_ws_frame_head(raw: &[u8], from_cli: bool) -> Result<Rr3WsHead, Rr3WsErr> {
    let h = rr3_ws_h2(
        raw.first().copied().unwrap_or(0),
        raw.get(1).copied().unwrap_or(0),
    )?;
    if h.masked != from_cli {
        return Err(Rr3WsErr::BadMask);
    }
    let mpos = 2 + rr3_ws_ext_n(h.len7);
    let head_n = mpos + usize::from(h.masked) * 4;
    if raw.len() < head_n {
        return Err(Rr3WsErr::BadFrame);
    }
    let len = rr3_ws_len(h.len7, &raw[2..mpos])?;
    let mask = h.masked.then(|| {
        let mut m = [0u8; 4];
        m.copy_from_slice(&raw[mpos..head_n]);
        m
    });
    Ok(Rr3WsHead {
        h,
        head_n,
        len,
        mask,
    })
}

fn rr3_put_ok(op: u8, len: usize) -> bool {
    matches!(op, 0x1 | 0x2 | 0x8 | 0x9 | 0xA) & ((op < 0x8) | (len <= 125))
}

pub fn rr3_ws_frame_put(
    op: u8,
    payload: &[u8],
    mask: Option<[u8; 4]>,
    out: &mut [u8],
) -> Result<usize, Rr3WsErr> {
    if !rr3_put_ok(op, payload.len()) {
        return Err(Rr3WsErr::BadOp);
    }
    let len = payload.len();
    if len > RR3_WS_MAX_PAYLOAD {
        return Err(Rr3WsErr::TooLong);
    }
    let wide = len >= 126;
    let ext_n = usize::from(wide) * 2;
    let mask_n = mask.map_or(0, |_| 4usize);
    let head_n = 2 + ext_n + mask_n;
    let total = head_n + len;
    if out.len() < total {
        return Err(Rr3WsErr::OutSmall);
    }
    let mbit = mask.map_or(0, |_| 0x80u8);
    out[0] = 0x80 | op;
    let len_code = (len as u8) * u8::from(len < 126) + 126 * u8::from(wide);
    out[1] = mbit | len_code;
    if wide {
        out[2..4].copy_from_slice(&(len as u16).to_be_bytes());
    }
    let dpos = rr3_put_mask(out, mask, 2 + ext_n);
    out[dpos..total].copy_from_slice(payload);
    rr3_ws_unmask(&mut out[dpos..total], mask.unwrap_or([0; 4]));
    Ok(total)
}

fn rr3_put_mask(out: &mut [u8], mask: Option<[u8; 4]>, pos: usize) -> usize {
    let Some(m) = mask else {
        return pos;
    };
    out[pos..pos + 4].copy_from_slice(&m);
    pos + 4
}

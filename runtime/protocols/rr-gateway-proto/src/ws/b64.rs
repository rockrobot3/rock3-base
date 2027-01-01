// SPDX-License-Identifier: Apache-2.0
//! Base64 标准字母表编码：固定输出缓冲，零堆分配。

use super::Rr3WsErr;

const TBL: &[u8; 65] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

pub const RR3_WS_ACCEPT_LEN: usize = 28;

pub fn rr3_b64(data: &[u8], out: &mut [u8]) -> Result<usize, Rr3WsErr> {
    let need = data.len().div_ceil(3) * 4;
    if out.len() < need {
        return Err(Rr3WsErr::OutSmall);
    }
    let mut n = 0;
    for ch in data.chunks(3) {
        let b0 = u32::from(ch[0]);
        let b1 = u32::from(ch.get(1).copied().unwrap_or(0));
        let b2 = u32::from(ch.get(2).copied().unwrap_or(0));
        let v = (b0 << 16) | (b1 << 8) | b2;
        out[n] = TBL[((v >> 18) & 63) as usize];
        out[n + 1] = TBL[((v >> 12) & 63) as usize];
        let k1 = usize::from(ch.len() > 1);
        let k2 = usize::from(ch.len() > 2);
        out[n + 2] = TBL[((v >> 6) & 63) as usize * k1 + 64 * (1 - k1)];
        out[n + 3] = TBL[(v & 63) as usize * k2 + 64 * (1 - k2)];
        n += 4;
    }
    Ok(n)
}

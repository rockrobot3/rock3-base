// SPDX-License-Identifier: Apache-2.0
//! BLE 配网控制面有界队列：分片重组（10 秒超时）→ CRC 整帧校验 → 请求 FIFO，
//! 以及最近一次应答整帧槽。纯 std 逻辑，不依赖 D-Bus，主机可单测。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rr_hal_api::{
    rr3_ble_chunk_parse, rr3_ble_frame_parse, Rr3BleChunk, Rr3ErrText, Rr3HalError,
    RR3_BLE_CHUNK_FIRST, RR3_BLE_CHUNK_LAST,
};

const RR3_BLE_ASM_TIMEOUT: Duration = Duration::from_secs(10);
const RR3_BLE_REQ_QUEUE_MAX: usize = 4;

fn rr3_ctl_bad(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

struct Rr3BleAsm {
    seq: u16,
    total: u16,
    buf: Vec<u8>,
    started: Instant,
}

pub(super) struct Rr3BleCtl {
    asm: Option<Rr3BleAsm>,
    reqs: VecDeque<Vec<u8>>,
    reply: Vec<u8>,
}

impl Rr3BleCtl {
    pub(super) fn rr3_new() -> Self {
        Self {
            asm: None,
            reqs: VecDeque::new(),
            reply: Vec::new(),
        }
    }

    fn rr3_push(&mut self, raw: &[u8]) -> Result<(), Rr3HalError> {
        rr3_ble_frame_parse(raw)?;
        if self.reqs.len() >= RR3_BLE_REQ_QUEUE_MAX {
            return Err(rr3_ctl_bad("BLE 请求队列已满"));
        }
        self.reqs.push_back(raw.to_vec());
        Ok(())
    }

    fn rr3_start(&mut self, c: &Rr3BleChunk, now: Instant) -> Result<(), Rr3HalError> {
        if c.data.len() == usize::from(c.total) {
            return self.rr3_push(c.data);
        }
        self.asm = Some(Rr3BleAsm {
            seq: c.seq,
            total: c.total,
            buf: c.data.to_vec(),
            started: now,
        });
        Ok(())
    }

    pub(super) fn rr3_chunk(&mut self, raw: &[u8], now: Instant) -> Result<(), Rr3HalError> {
        let c = rr3_ble_chunk_parse(raw)?;
        let stale = self
            .asm
            .as_ref()
            .is_some_and(|a| now.duration_since(a.started) > RR3_BLE_ASM_TIMEOUT);
        if stale {
            self.asm = None;
        }
        if c.flags & RR3_BLE_CHUNK_FIRST != 0 {
            self.asm = None;
            return self.rr3_start(&c, now);
        }
        let Some(mut asm) = self.asm.take() else {
            return Err(rr3_ctl_bad("BLE 分片缺首片或已超时"));
        };
        let same = matches!(
            (
                asm.seq == c.seq,
                asm.total == c.total,
                usize::from(c.offset) == asm.buf.len()
            ),
            (true, true, true)
        );
        if !same {
            return Err(rr3_ctl_bad("BLE 分片序号/总长/偏移不连续"));
        }
        asm.buf.extend_from_slice(c.data);
        if c.flags & RR3_BLE_CHUNK_LAST == 0 {
            self.asm = Some(asm);
            return Ok(());
        }
        if asm.buf.len() != usize::from(asm.total) {
            return Err(rr3_ctl_bad("BLE 分片重组长度不完整"));
        }
        self.rr3_push(&asm.buf)
    }

    pub(super) fn rr3_req(&mut self, out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        let Some(front) = self.reqs.front() else {
            return Ok(None);
        };
        let n = front.len();
        let Some(dst) = out.get_mut(..n) else {
            return Err(rr3_ctl_bad("BLE 请求取回缓冲不足"));
        };
        dst.copy_from_slice(front);
        self.reqs.pop_front();
        Ok(Some(n))
    }

    pub(super) fn rr3_reply_set(&mut self, frame: &[u8]) -> Result<(), Rr3HalError> {
        rr3_ble_frame_parse(frame)?;
        self.reply = frame.to_vec();
        Ok(())
    }

    pub(super) fn rr3_reply(&self) -> Vec<u8> {
        self.reply.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rr_hal_api::{rr3_ble_frame_encode, RR3_BLE_PROTO_VER, RR3_BLE_REQ_SCAN, RR3_BLE_RSP_ACK};

    fn frame_bytes() -> Vec<u8> {
        let mut out = [0u8; 64];
        let n = rr3_ble_frame_encode(RR3_BLE_REQ_SCAN, 9, &[1, 2, 3, 4], &mut out).unwrap();
        out[..n].to_vec()
    }

    fn chunk(flags: u8, seq: u16, total: u16, off: u16, data: &[u8]) -> Vec<u8> {
        let mut c = vec![0u8; 8];
        c[0] = RR3_BLE_PROTO_VER;
        c[1] = flags;
        c[2..4].copy_from_slice(&seq.to_be_bytes());
        c[4..6].copy_from_slice(&total.to_be_bytes());
        c[6..8].copy_from_slice(&off.to_be_bytes());
        c.extend_from_slice(data);
        c
    }

    #[test]
    fn reassembles_multi_chunk_request() {
        let f = frame_bytes();
        let total = f.len() as u16;
        let mut ctl = Rr3BleCtl::rr3_new();
        let now = Instant::now();
        ctl.rr3_chunk(&chunk(RR3_BLE_CHUNK_FIRST, 9, total, 0, &f[..6]), now)
            .unwrap();
        assert!(ctl.rr3_req(&mut [0u8; 64]).unwrap().is_none());
        ctl.rr3_chunk(&chunk(RR3_BLE_CHUNK_LAST, 9, total, 6, &f[6..]), now)
            .unwrap();
        let mut out = [0u8; 64];
        let n = ctl.rr3_req(&mut out).unwrap().unwrap();
        assert_eq!(&out[..n], f.as_slice());
        assert!(ctl.rr3_req(&mut out).unwrap().is_none());
    }

    #[test]
    fn rejects_bad_sequence_and_timeout() {
        let f = frame_bytes();
        let total = f.len() as u16;
        let mut ctl = Rr3BleCtl::rr3_new();
        let now = Instant::now();
        ctl.rr3_chunk(&chunk(RR3_BLE_CHUNK_FIRST, 9, total, 0, &f[..6]), now)
            .unwrap();
        let bad = chunk(RR3_BLE_CHUNK_LAST, 8, total, 6, &f[6..]);
        assert!(ctl.rr3_chunk(&bad, now).is_err());
        let late = now + RR3_BLE_ASM_TIMEOUT + Duration::from_secs(1);
        ctl.rr3_chunk(&chunk(RR3_BLE_CHUNK_FIRST, 9, total, 0, &f[..6]), now)
            .unwrap();
        assert!(ctl
            .rr3_chunk(&chunk(RR3_BLE_CHUNK_LAST, 9, total, 6, &f[6..]), late)
            .is_err());
    }

    #[test]
    fn reply_slot_validates_frame() {
        let mut ctl = Rr3BleCtl::rr3_new();
        let mut out = [0u8; 64];
        let bad = rr3_ble_frame_encode(RR3_BLE_RSP_ACK, 1, &[0, 0, 1, b'k'], &mut out).unwrap();
        ctl.rr3_reply_set(&out[..bad]).unwrap();
        assert_eq!(ctl.rr3_reply(), out[..bad].to_vec());
        assert!(ctl.rr3_reply_set(&out[..bad - 1]).is_err());
    }
}

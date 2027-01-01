// SPDX-License-Identifier: Apache-2.0
//! 有界持久日志环纯逻辑（U25）：固定槽位轮转、行截断、序号顺序与槽编解码。
//!
//! 槽编码（小端）：`seq(4B) + len(2B) + utf8(len)`；行超限按 UTF-8 字符边界截断，
//! 坏槽解码返回 `None`（fail-closed 不猜）。板侧只做存储适配（NVS/分区读写），
//! 容量、轮转、顺序与形制判定全在本件，宿主可单测。

pub const RR3_RING_SLOTS: usize = 16;
pub const RR3_RING_LINE_MAX: usize = 160;
const RR3_RING_HDR: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3RingSlot {
    pub seq: u32,
    pub line: String,
}

#[derive(Debug)]
pub struct Rr3LogRing {
    cap: usize,
    slots: Vec<Option<Rr3RingSlot>>,
}

impl Rr3LogRing {
    pub fn rr3_new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            cap,
            slots: vec![None; cap],
        }
    }

    pub fn rr3_cap(&self) -> usize {
        self.cap
    }

    pub fn rr3_len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    /// 下一个可用序号：空环从 0 起，否则为现存最大序号 + 1（饱和不回绕）。
    pub fn rr3_next_seq(&self) -> u32 {
        self.slots
            .iter()
            .flatten()
            .map(|s| s.seq)
            .max()
            .map_or(0, |m| m.saturating_add(1))
    }

    /// 按序号取槽位轮转：同槽旧记录被覆盖（容量有界）。
    pub fn rr3_put(&mut self, slot: Rr3RingSlot) -> usize {
        let idx = slot.seq as usize % self.cap;
        self.slots[idx] = Some(slot);
        idx
    }

    /// 推入一行：先截断再落槽，返回实际存储的行。
    pub fn rr3_push(&mut self, seq: u32, line: &str) -> String {
        let stored = rr3_line_cap(line);
        self.slots[seq as usize % self.cap] = Some(Rr3RingSlot {
            seq,
            line: stored.clone(),
        });
        stored
    }

    /// 按序号升序快照（旧 → 新）。
    pub fn rr3_slots(&self) -> Vec<Rr3RingSlot> {
        let mut out: Vec<Rr3RingSlot> = self.slots.iter().flatten().cloned().collect();
        out.sort_by_key(|s| s.seq);
        out
    }

    pub fn rr3_snapshot(&self) -> Vec<String> {
        self.rr3_slots().into_iter().map(|s| s.line).collect()
    }
}

/// 按 UTF-8 字符边界截断到上限（不 panic、不切半字符）。
pub fn rr3_line_cap(line: &str) -> String {
    if line.len() <= RR3_RING_LINE_MAX {
        return line.to_string();
    }
    let mut end = RR3_RING_LINE_MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

/// 槽编码：序号 + 长度 + UTF-8 行。
pub fn rr3_slot_put(seq: u32, line: &str) -> Vec<u8> {
    let capped = rr3_line_cap(line);
    let mut out = Vec::with_capacity(RR3_RING_HDR + capped.len());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(capped.len() as u16).to_le_bytes());
    out.extend_from_slice(capped.as_bytes());
    out
}

fn rr3_hdr_get(bytes: &[u8]) -> Option<(u32, usize)> {
    let seq = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let len = u16::from_le_bytes(bytes[4..6].try_into().ok()?) as usize;
    Some((seq, len))
}

fn rr3_len_ok(total: usize, len: usize) -> bool {
    (1..=RR3_RING_LINE_MAX).contains(&len) && total == RR3_RING_HDR + len
}

/// 槽解码：短头/长度越界/字节数不符/非 UTF-8 一律 `None`。
pub fn rr3_slot_get(bytes: &[u8]) -> Option<Rr3RingSlot> {
    if bytes.len() < RR3_RING_HDR {
        return None;
    }
    let (seq, len) = rr3_hdr_get(bytes)?;
    if !rr3_len_ok(bytes.len(), len) {
        return None;
    }
    let line = std::str::from_utf8(&bytes[RR3_RING_HDR..])
        .ok()?
        .to_string();
    Some(Rr3RingSlot { seq, line })
}

#[cfg(test)]
mod tests;

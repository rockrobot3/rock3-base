// SPDX-License-Identifier: Apache-2.0
// 有界日志环单测：容量轮转、序号顺序、字符截断、槽编解码与坏档拒绝。

use super::{rr3_line_cap, rr3_slot_get, rr3_slot_put, Rr3LogRing, Rr3RingSlot, RR3_RING_LINE_MAX};

#[test]
fn push_rotates_bounded() {
    let mut ring = Rr3LogRing::rr3_new(4);
    for seq in 0..10u32 {
        ring.rr3_push(seq, &format!("l{seq}"));
    }
    assert_eq!(ring.rr3_cap(), 4);
    assert_eq!(ring.rr3_len(), 4);
    assert_eq!(ring.rr3_snapshot(), vec!["l6", "l7", "l8", "l9"]);
    assert_eq!(ring.rr3_next_seq(), 10);
}

#[test]
fn snapshot_orders_by_seq() {
    let mut ring = Rr3LogRing::rr3_new(4);
    ring.rr3_put(Rr3RingSlot {
        seq: 9,
        line: "nine".into(),
    });
    ring.rr3_put(Rr3RingSlot {
        seq: 2,
        line: "two".into(),
    });
    assert_eq!(ring.rr3_snapshot(), vec!["two", "nine"]);
    assert_eq!(ring.rr3_next_seq(), 10);
}

#[test]
fn empty_ring_and_zero_cap() {
    let ring = Rr3LogRing::rr3_new(0);
    assert_eq!(ring.rr3_cap(), 1);
    assert_eq!(ring.rr3_len(), 0);
    assert_eq!(ring.rr3_next_seq(), 0);
    assert!(ring.rr3_snapshot().is_empty());
}

#[test]
fn line_cap_keeps_char_boundary() {
    let mut line = "a".repeat(RR3_RING_LINE_MAX - 1);
    line.push('中');
    let capped = rr3_line_cap(&line);
    assert_eq!(capped.len(), RR3_RING_LINE_MAX - 1);
    assert!(line.starts_with(&capped));
    assert_eq!(rr3_line_cap("short"), "short");
}

#[test]
fn slot_roundtrip() {
    let raw = rr3_slot_put(7, "INFO component=periph boot=abcd ok");
    let slot = rr3_slot_get(&raw).expect("好槽应可解");
    assert_eq!(slot.seq, 7);
    assert_eq!(slot.line, "INFO component=periph boot=abcd ok");
}

#[test]
fn slot_rejects_bad_bytes() {
    assert!(rr3_slot_get(&[0u8; 5]).is_none());
    let mut bad_len = rr3_slot_put(1, "x");
    bad_len[4] = 0xff;
    bad_len[5] = 0x00;
    assert!(rr3_slot_get(&bad_len).is_none());
    let mut trailing = rr3_slot_put(1, "x");
    trailing.push(b'z');
    assert!(rr3_slot_get(&trailing).is_none());
    let mut non_utf8 = rr3_slot_put(1, "x");
    let last = non_utf8.len() - 1;
    non_utf8[last] = 0xff;
    assert!(rr3_slot_get(&non_utf8).is_none());
    let oversized = vec![0u8; 6 + RR3_RING_LINE_MAX + 1];
    assert!(rr3_slot_get(&oversized).is_none());
    let mut empty_line = rr3_slot_put(1, "x");
    empty_line[4] = 0;
    empty_line[5] = 0;
    assert!(rr3_slot_get(&empty_line).is_none());
}

#[test]
fn empty_line_encode_never_roundtrips() {
    // 环不存空行：encode 对空行自然产出 len=0 blob，decode 侧 fail-closed 必拒；
    // 生产面行形制（ts/level/component 前缀）保证不产空行，此例钉住两端契约。
    let raw = rr3_slot_put(3, "");
    assert!(rr3_slot_get(&raw).is_none());
}

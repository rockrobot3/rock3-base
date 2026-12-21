// SPDX-License-Identifier: Apache-2.0
//! 整帧缓冲单测：封签/受检构造/读侧往返与 CRC/策略帽拒收（自 `buf.rs` 拆出）。

use super::*;
use crate::protocol::header::{rr3_crc32, Rr3HdrError, MAX_PAYLOAD_LEN, OFF_CRC32};
use std::io::Cursor;

fn hdr(payload_len: u32) -> Rr3Header {
    let mut h = Rr3Header::rr3_hdr_broadcast(crate::protocol::header::opcode::SEND, payload_len);
    h.trace_id = 0x1234_5678;
    h
}

/// seal 前头区全 0、payload 可写；seal 后头区与 `to_bytes` 逐字节一致（原地编头）
#[test]
fn buf_seal_place() {
    let mut buf = Rr3FrameBuf::rr3_new(hdr(3));
    assert_eq!(buf.bytes.len(), RR3_IPC_HDR_SIZE + 3);
    assert!(!buf.rr3_sealed());
    assert!(
        buf.rr3_as_sealed_bytes().is_err(),
        "未 seal 不得给出可发字节"
    );
    buf.rr3_payload_mut().copy_from_slice(b"abc");
    buf.rr3_seal();
    assert!(buf.rr3_sealed());
    let bytes = buf.rr3_as_sealed_bytes().unwrap().to_vec();
    // seal 把 CRC 按载荷算进头：期望头必须是"算过 CRC 的头"
    let mut want = hdr(3);
    want.payload_crc32 = rr3_crc32(b"abc");
    assert_ne!(want.payload_crc32, 0, "带载荷的头 CRC 必须非零");
    assert_eq!(&bytes[..RR3_IPC_HDR_SIZE], &want.to_bytes()[..]);
    assert_eq!(buf.rr3_header().payload_crc32, want.payload_crc32);
    assert_eq!(&bytes[RR3_IPC_HDR_SIZE..], b"abc");
    // seal 幂等
    buf.rr3_seal();
    assert_eq!(buf.rr3_as_sealed_bytes().unwrap(), &bytes[..]);
}

/// 变异即失效（批629）：seal 后拿 `payload_mut` 改动必须回到未 seal——旧实现
/// 继续给 Ok，发出去的头 CRC 与载荷不符（对端 CrcMismatch 才发现）。
#[test]
fn buf_mut_unseals() {
    let mut buf = Rr3FrameBuf::rr3_new(hdr(3));
    buf.rr3_payload_mut().copy_from_slice(b"abc");
    buf.rr3_seal();
    assert!(buf.rr3_sealed());
    buf.rr3_payload_mut()[0] = b'x';
    assert!(!buf.rr3_sealed(), "改动载荷后封签必须失效");
    assert!(
        buf.rr3_as_sealed_bytes().is_err(),
        "未 re-seal 不得给出可发字节"
    );
    buf.rr3_seal();
    assert_eq!(buf.rr3_payload(), b"xbc");
    assert!(buf.rr3_as_sealed_bytes().is_ok());
}

/// 批647 受检构造：头/实长不一致返回 LengthMismatch（旧 `From` 在此
/// `copy_from_slice` panic）。
#[test]
fn buf_from_rej_mismatch() {
    let f = Rr3Frame {
        header: hdr(5),
        payload: b"ab"[..].to_vec(),
    };
    assert_eq!(
        Rr3FrameBuf::try_from(&f),
        Err(Rr3FrameError::LengthMismatch {
            declares: 5,
            actual: 2
        })
    );
}

/// 批647 受检构造：超协议上限在**分配之前**拒（夹具用小实长，不真分配 64 MiB）。
#[test]
fn buf_new_rej_cap() {
    let e = Rr3FrameBuf::rr3_try_new(hdr(MAX_PAYLOAD_LEN + 1), 3);
    assert_eq!(
        e.err(),
        Some(Rr3FrameError::Header(Rr3HdrError::PayloadTooLarge {
            len: MAX_PAYLOAD_LEN + 1
        }))
    );
}

/// 值视图 ↔ 缓冲 双向往返不丢字段
#[test]
fn buf_frame_round_trip() {
    let mut f = Rr3Frame {
        header: hdr(5),
        payload: b"hello"[..].to_vec(),
    };
    f.header.payload_crc32 = rr3_crc32(&f.payload);
    let buf = Rr3FrameBuf::try_from(&f).expect("夹具帧须自洽");
    assert!(buf.rr3_sealed());
    let back = Rr3Frame::try_from(buf).unwrap();
    assert_eq!(back.header.payload_crc32, rr3_crc32(b"hello"));
    assert_eq!(back, f);
}

/// 未 seal 的缓冲拒转值视图
#[test]
fn buf_rej_frame_conv() {
    let buf = Rr3FrameBuf::rr3_new(hdr(0));
    assert_eq!(Rr3Frame::try_from(buf), Err(Rr3FrameError::Unsealed));
}

/// 读侧：seal 过的缓冲整块发出，读回同一帧（单块提交，读侧不可能看到两半）
#[test]
fn framebuf_read_trip() {
    let mut buf = Rr3FrameBuf::rr3_new(hdr(4));
    buf.rr3_payload_mut().copy_from_slice(b"wxyz");
    buf.rr3_seal();
    let sent = buf.rr3_as_sealed_bytes().unwrap().to_vec();
    // Cursor<Vec<u8>>（Read+Write 双全，经 adapter 进缝；Cursor<&[u8]> 无 Write）
    let back = rr3_framebuf_read(&mut Cursor::new(sent.clone())).unwrap();
    assert!(back.rr3_sealed());
    assert_eq!(back.rr3_payload(), b"wxyz");
    let mut want = hdr(4);
    want.payload_crc32 = rr3_crc32(b"wxyz");
    assert_eq!(*back.rr3_header(), want);
}

/// 读侧 CRC 单点：载荷被改一个字节 → `CrcMismatch { declared, actual }`，帧不得被消费。
#[test]
fn framebuf_mismatch() {
    let mut buf = Rr3FrameBuf::rr3_new(hdr(4));
    buf.rr3_payload_mut().copy_from_slice(b"wxyz");
    buf.rr3_seal();
    let mut sent = buf.rr3_as_sealed_bytes().unwrap().to_vec();
    let declared = u32::from_le_bytes(sent[OFF_CRC32..OFF_CRC32 + 4].try_into().unwrap());
    sent[RR3_IPC_HDR_SIZE] ^= 0x01; // 载荷首字节翻转，头保持原样
    let actual = rr3_crc32(&sent[RR3_IPC_HDR_SIZE..]);
    assert_ne!(declared, actual, "翻转载荷后实算 CRC 必须变");
    assert_eq!(
        rr3_framebuf_read(&mut Cursor::new(sent)),
        Err(Rr3FrameError::CrcMismatch { declared, actual })
    );
}

/// 读侧错误语义与帧层一致：干净关闭 / 半帧头 / 短 payload
#[test]
fn framebuf_semantics() {
    assert_eq!(
        rr3_framebuf_read(&mut Cursor::new(Vec::new())),
        Err(Rr3FrameError::Closed)
    );

    let mut torn = hdr(3).to_bytes().to_vec();
    torn.truncate(64);
    assert_eq!(
        rr3_framebuf_read(&mut Cursor::new(torn.clone())),
        Err(Rr3FrameError::TornHeader { got: 64 })
    );

    let mut short = hdr(10).to_bytes().to_vec();
    short.extend_from_slice(b"abc");
    assert_eq!(
        rr3_framebuf_read(&mut Cursor::new(short.clone())),
        Err(Rr3FrameError::TornPayload { want: 10, got: 3 })
    );
}

/// payload_len = 0 合法（心跳/应答形状），读回空 payload
#[test]
fn framebuf_payload() {
    let mut buf = Rr3FrameBuf::rr3_new(hdr(0));
    buf.rr3_seal();
    let sent = buf.rr3_as_sealed_bytes().unwrap().to_vec();
    let back = rr3_framebuf_read(&mut Cursor::new(sent.clone())).unwrap();
    assert!(back.rr3_payload().is_empty());
}

/// 策略帽反例：头声明超缺省帽（1MiB）→ 分配前拒收并点名 len/cap；
/// 显式小帽同径生效（合法帧也按帽拒）。
#[test]
fn framebuf_rej_cap() {
    let over = RR3_FRAMING_PLEN_CAP_DEFAULT as u32 + 1;
    let raw = hdr(over).to_bytes().to_vec();
    assert_eq!(
        rr3_framebuf_read(&mut Cursor::new(raw)),
        Err(Rr3FrameError::PayloadCap {
            len: over,
            cap: RR3_FRAMING_PLEN_CAP_DEFAULT
        })
    );
    let mut buf = Rr3FrameBuf::rr3_new(hdr(4));
    buf.rr3_payload_mut().copy_from_slice(b"wxyz");
    buf.rr3_seal();
    let sent = buf.rr3_as_sealed_bytes().unwrap().to_vec();
    assert_eq!(
        rr3_fbuf_read_cap(&mut Cursor::new(sent), 3),
        Err(Rr3FrameError::PayloadCap { len: 4, cap: 3 })
    );
}

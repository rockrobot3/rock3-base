// SPDX-License-Identifier: Apache-2.0
//! 所有权移交的整帧缓冲（ADR-0007 §裁定 3 的零拷贝形状）。
//!
//! 单块连续内存：`[0..RR3_IPC_HDR_SIZE)` 为头预留区（seal 前保持全 0），其余为 payload。
//! 用法：`rr3_new` 建缓冲 → `rr3_payload_mut` 直接往里填 payload（不再另配 payload Vec 再拷贝）
//! → `rr3_seal` 原地编头 → 交 [`Rr3TransportConn::rr3_send_buf`](crate::transport::Rr3TransportConn)
//! 消费整个缓冲、单次 write 提交。recv 侧由 [`rr3_framebuf_read`] 产出同一形状。
//! uds 实现整块读写（原 M5 shm 环形缓冲 grant 设想随 L-32 摘面撤销，0.0.8 批N19）。
//!
//! [`Rr3Frame`](crate::protocol::wire::Rr3Frame) 保留为纯值视图（测试与既有代码不动）；
//! 两个方向都提供与它的低成本互转。本文件批J G1 起为 **no_std 可达**（core+alloc）：
//! 计数读走窄缝的 [`rr3_stream_read_fill`](crate::transport::bytestream)，不再碰
//! std::io——裸金属目标上 conn blanket impl 的载体由此编译可得。

// no_std 显式化（0.0.7 批B 口径）：alloc 载体显式引入，std 目标上与 std::vec 同一实现
use alloc::vec;
use alloc::vec::Vec;

use crate::protocol::header::{Rr3Header, RR3_IPC_HDR_SIZE};
use crate::protocol::wire::{Rr3Frame, Rr3FrameError};
use crate::transport::bytestream::{rr3_stream_read_fill, Rr3ByteStream};

/// 整帧缓冲：`bytes` 的长度恒为 `RR3_IPC_HDR_SIZE + payload_len`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3FrameBuf {
    hdr: Rr3Header,
    bytes: Vec<u8>,
    sealed: bool,
}

impl Rr3FrameBuf {
    /// 由头建缓冲：按 `header.payload_len` 一次性分配 `128 + payload_len` 字节并清零。
    /// payload 尚未填写，缓冲未 seal。**调用方须先过 [`Self::rr3_try_new`] 的长度
    /// 判据**——外部构造一律走受检入口，不按未校验的声明长度分配。
    pub(crate) fn rr3_new(header: Rr3Header) -> Self {
        let len = RR3_IPC_HDR_SIZE + header.payload_len as usize;
        Self {
            hdr: header,
            bytes: vec![0u8; len],
            sealed: false,
        }
    }

    /// 受检构造（外部入口）：头声明先过写侧长度判据（协议上限 + 与实长对账），
    /// 不合格返回错误而不是按声明长度分配或让拷贝 panic。
    pub fn rr3_try_new(header: Rr3Header, actual: usize) -> Result<Self, Rr3FrameError> {
        crate::protocol::wire::rr3_frame_len_ok(header.payload_len, actual)
            .map(|()| Self::rr3_new(header))
    }

    /// 头字段（seal 时据此原地编头）
    pub fn rr3_header(&self) -> &Rr3Header {
        &self.hdr
    }

    /// payload 区（seal 前后都可见）
    pub fn rr3_payload(&self) -> &[u8] {
        &self.bytes[RR3_IPC_HDR_SIZE..]
    }

    /// payload 区可写视图：构造后、seal 前把体直接填进这块内存。
    /// **任何可变借用都令封签失效**（批629）：seal 后改载荷必须重新 [`Self::rr3_seal`]
    /// ——否则头里的 CRC 与载荷不符，发送侧拒发（[`Self::rr3_as_sealed_bytes`] 回
    /// `Unsealed`），而不是把坏帧交给对端（对端 CrcMismatch 才发现，定位更远）。
    pub fn rr3_payload_mut(&mut self) -> &mut [u8] {
        self.sealed = false;
        &mut self.bytes[RR3_IPC_HDR_SIZE..]
    }

    /// 是否已 seal
    pub fn rr3_sealed(&self) -> bool {
        self.sealed
    }

    /// 原地编头：把带 CRC 的头写进 `[0..128)` 预留区。幂等——重复 seal 落同一串字节。
    /// CRC 覆盖整段 payload（载荷字节可能被线面误码破坏，这是唯一的完整性判据）。
    pub fn rr3_seal(&mut self) {
        let mut h = self.hdr;
        h.payload_crc32 = crate::protocol::header::rr3_crc32(&self.bytes[RR3_IPC_HDR_SIZE..]);
        // 单一序列化点仍是 `to_bytes`（golden 对拍钉的就是它）
        self.bytes[..RR3_IPC_HDR_SIZE].copy_from_slice(&h.to_bytes());
        self.hdr = h;
        self.sealed = true;
    }

    /// 整帧字节视图。发送路径要求已 seal：未 seal 时头区还是全 0，发出去就是对端眼里的坏 magic。
    pub fn rr3_as_sealed_bytes(&self) -> Result<&[u8], Rr3FrameError> {
        if self.sealed {
            Ok(&self.bytes)
        } else {
            Err(Rr3FrameError::Unsealed)
        }
    }
}

impl TryFrom<&Rr3Frame> for Rr3FrameBuf {
    type Error = Rr3FrameError;

    /// 值视图 → 缓冲：先受检（上限 + 实长对账），再单块分配、填 payload、封签。
    /// 头与实长不一致返回 [`Rr3FrameError::LengthMismatch`]（旧 `From` 会在
    /// `copy_from_slice` 当场 panic）。
    fn try_from(f: &Rr3Frame) -> Result<Self, Self::Error> {
        let mut buf = Self::rr3_try_new(f.header, f.payload.len())?;
        buf.rr3_payload_mut().copy_from_slice(&f.payload);
        buf.rr3_seal();
        Ok(buf)
    }
}

impl TryFrom<Rr3FrameBuf> for Rr3Frame {
    type Error = Rr3FrameError;

    /// 缓冲 → 值视图。未 seal 时头区不可信，拒转。
    fn try_from(mut buf: Rr3FrameBuf) -> Result<Self, Self::Error> {
        let header = rr3_buf_open(&mut buf)?;
        Ok(Rr3Frame {
            header,
            payload: buf.bytes,
        })
    }
}

/// 缓冲 → 可信头（未 seal 拒转；头按 seal 后的线上字节回读），并剥掉头区。
fn rr3_buf_open(buf: &mut Rr3FrameBuf) -> Result<Rr3Header, Rr3FrameError> {
    if !buf.sealed {
        return Err(Rr3FrameError::Unsealed);
    }
    let header =
        Rr3Header::from_bytes(&buf.bytes[..RR3_IPC_HDR_SIZE]).map_err(Rr3FrameError::Header)?;
    // 头以 buf.hdr 为准编出，此处解析回读是防御：两者不一致说明 seal 后缓冲头区被外力改写。
    debug_assert_eq!(header, buf.hdr);
    buf.bytes.drain(..RR3_IPC_HDR_SIZE);
    Ok(header)
}

/// 读一帧进单块缓冲（阻塞至读满，或 EOF/坏帧报错）。计数走窄缝
/// [`Rr3ByteStream`](crate::transport::bytestream::Rr3ByteStream)（std 类型经
/// 单向 adapter 进缝，Cursor 等测试载体照旧）。错误语义与
/// [`rr3_frame_read`](crate::transport::frame::rr3_frame_read) 完全一致：
/// `Closed` / `TornHeader` / `TornPayload` / `Header(..)` / `CrcMismatch`。
pub fn rr3_framebuf_read<S: Rr3ByteStream>(s: &mut S) -> Result<Rr3FrameBuf, Rr3FrameError> {
    let (hdr, mut bytes) = rr3_buf_head(s)?;
    rr3_buf_payload(s, &mut bytes, hdr.payload_len as usize)?;
    rr3_verify_crc(&hdr, &bytes[RR3_IPC_HDR_SIZE..])?;
    Ok(Rr3FrameBuf {
        hdr,
        bytes,
        sealed: true,
    })
}

/// 读满 128B 定长头并还原（空读 = 关闭，半头 = TornHeader）。
fn rr3_buf_head<S: Rr3ByteStream>(s: &mut S) -> Result<(Rr3Header, Vec<u8>), Rr3FrameError> {
    let mut bytes = vec![0u8; RR3_IPC_HDR_SIZE];
    rr3_head_fill(s, &mut bytes)?;
    let hdr = Rr3Header::from_bytes(&bytes).map_err(Rr3FrameError::Header)?;
    Ok((hdr, bytes))
}

/// 读满定长头区：空读 = 关闭，半头 = TornHeader。
fn rr3_head_fill<S: Rr3ByteStream>(s: &mut S, bytes: &mut [u8]) -> Result<(), Rr3FrameError> {
    let got = rr3_stream_read_fill(s, bytes)?.ok_or(Rr3FrameError::Closed)?;
    if got < RR3_IPC_HDR_SIZE {
        return Err(Rr3FrameError::TornHeader { got });
    }
    Ok(())
}

/// 按头声明长度扩容并读满 payload（`want=0` 不扩容；半 payload 如实计数）。
fn rr3_buf_payload<S: Rr3ByteStream>(
    s: &mut S,
    bytes: &mut Vec<u8>,
    want: usize,
) -> Result<(), Rr3FrameError> {
    if want == 0 {
        return Ok(());
    }
    bytes.resize(RR3_IPC_HDR_SIZE + want, 0);
    rr3_payload_fill(s, &mut bytes[RR3_IPC_HDR_SIZE..], want)
}

/// 读满 payload 区：短读如实计数（`None` = 读侧关闭）。
fn rr3_payload_fill<S: Rr3ByteStream>(
    s: &mut S,
    bytes: &mut [u8],
    want: usize,
) -> Result<(), Rr3FrameError> {
    let got = rr3_stream_read_fill(s, bytes)?;
    if got == Some(want) {
        return Ok(());
    }
    Err(Rr3FrameError::TornPayload {
        want,
        got: got.unwrap_or(0),
    })
}

/// 载荷 CRC32 校验（收侧单点）：声明值与实算值不符即返回 [`Rr3FrameError::CrcMismatch`]。
///
/// **这是载荷完整性的唯一判据**——头部有 magic/保留区/长度护栏，但载荷本身（尤其是
/// 音频 b64）被改坏后仍能通过 JSON 门，只能靠 CRC 拦住。
pub fn rr3_verify_crc(hdr: &Rr3Header, payload: &[u8]) -> Result<(), Rr3FrameError> {
    let actual = crate::protocol::header::rr3_crc32(payload);
    if actual != hdr.payload_crc32 {
        return Err(Rr3FrameError::CrcMismatch {
            declared: hdr.payload_crc32,
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::header::{rr3_crc32, Rr3HdrError, MAX_PAYLOAD_LEN, OFF_CRC32};
    use std::io::Cursor;

    fn hdr(payload_len: u32) -> Rr3Header {
        let mut h =
            Rr3Header::rr3_hdr_broadcast(crate::protocol::header::opcode::SEND, payload_len);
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
}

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

use crate::framing::RR3_FRAMING_PLEN_CAP_DEFAULT;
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
/// 缺省策略帽 [`RR3_FRAMING_PLEN_CAP_DEFAULT`]（1MiB）：坏 plen 在分配前拒收。
pub fn rr3_framebuf_read<S: Rr3ByteStream>(s: &mut S) -> Result<Rr3FrameBuf, Rr3FrameError> {
    rr3_fbuf_read_cap(s, RR3_FRAMING_PLEN_CAP_DEFAULT)
}

/// 带策略帽的整帧读：`payload_len > cap` 在**分配之前**拒收（点名 len 与 cap）；
/// 帽内帧照常读满并校验 CRC。消费方按自身最大合法帧给帽（缺省见
/// [`rr3_framebuf_read`]）。
pub fn rr3_fbuf_read_cap<S: Rr3ByteStream>(
    s: &mut S,
    cap: usize,
) -> Result<Rr3FrameBuf, Rr3FrameError> {
    let (hdr, mut bytes) = rr3_buf_head(s)?;
    let want = hdr.payload_len as usize;
    if want > cap {
        return Err(Rr3FrameError::PayloadCap {
            len: hdr.payload_len,
            cap,
        });
    }
    rr3_buf_payload(s, &mut bytes, want)?;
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
mod tests;

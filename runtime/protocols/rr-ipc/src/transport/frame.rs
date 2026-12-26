// SPDX-License-Identifier: Apache-2.0
//! 帧收发：128B 定长头 + `payload_len` 字节 payload（事实源 `rock3-contracts/wire/envelope.schema.json`）。
//!
//! 只做"读满一帧 / 整帧一次提交"，不含任何 socket 语义，因此平台无关：
//! 单元测试用 `std::io::Cursor` 就能在本机（含 Windows）跑满。
//!
//! 帧的**数据形状**与整帧字节化（`Rr3Frame` / `Rr3FrameError` / `rr3_frame_to_bytes`）
//! 批D₁ 起落 `protocol::wire`（no_std 可达，机制核切片共用）；本模块 re-export
//! 保持 `crate::transport::frame::…` 与 lib 顶层两条既有路径逐字不变。

use std::io::{Read, Write};
// no_std 显式化（0.0.7 批B）：std prelude 不再随 `#![no_std]` 隐式注入
use std::format;
use std::string::ToString;
use std::vec;
use std::vec::Vec;

use crate::protocol::header::{Rr3Header, MAX_PAYLOAD_LEN, RR3_IPC_HDR_SIZE};
pub use crate::protocol::wire::{rr3_frame_to_bytes, Rr3Frame, Rr3FrameError};

/// 读满 `buf`。返回 `Ok(Some(已读字节数))`；`Ok(None)` = 第一个字节都没读到（对端关闭）。
/// 已读字节数必须由计数给出：payload 本身可以含任意 0 字节。
/// crate 内可见：`buf.rs` 的 `rr3_framebuf_read` 复用同一份计数语义，不另写第二份。
pub(crate) fn read_fill(r: &mut impl Read, buf: &mut [u8]) -> Result<Option<usize>, Rr3FrameError> {
    let mut done = 0usize;
    while done < buf.len() {
        let n = match r.read(&mut buf[done..]) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Rr3FrameError::Io(e.to_string())),
        };
        if n == 0 {
            return Ok(Some(done).filter(|d| *d > 0));
        }
        done += n;
    }
    Ok(Some(done))
}

/// 读一帧（阻塞至读满，或 EOF/坏帧报错）。分配上界＝协议规格 [`MAX_PAYLOAD_LEN`]。
/// 面向**不可信流**的读侧请走 [`rr3_frame_read_cap`] 带策略帽（0.0.8b 审计 B-7）。
pub fn rr3_frame_read(r: impl Read) -> Result<Rr3Frame, Rr3FrameError> {
    rr3_frame_read_cap(r, MAX_PAYLOAD_LEN as usize)
}

/// 带策略帽的读帧：`payload_len > cap` 在**分配之前**拒收（`PayloadCap` 点名
/// len 与 cap）。
/// 动机：坏 plen（撕裂帧/模块内存 bug 写错长度）会让读侧按声明值直接
/// `vec![0u8; want]`，协议规格 64MB 上界对守护进程仍是单连接可打穿的
/// 分配面；消费方按自身最大合法帧给策略帽（总线/面板 = 1MB 档）。
///
/// 读满后校验载荷 CRC32（ADR-0006 2026-10-30 扩展，批619）：`payload_crc32`
/// 是载荷完整性的唯一判据，此前只在流式拆帧（`rr3_framebuf_read` /
/// `FrameAssembler::pull`）接线，本入口（UDS 总线主路径）漏了——损坏载荷会穿过
/// JSON/结构门被消费。长度门已把帧边界固定（`want` 字节恰好吃掉），CRC 不符只拒
/// 这一帧，调用方按协议违规收尾（与 `Header(..)` 同路）。
pub fn rr3_frame_read_cap(mut r: impl Read, cap: usize) -> Result<Rr3Frame, Rr3FrameError> {
    let header = rr3_head_read(&mut r)?;
    let want = header.payload_len as usize;
    if want > cap {
        return Err(Rr3FrameError::PayloadCap {
            len: header.payload_len,
            cap,
        });
    }
    let payload = rr3_payload_read(&mut r, want)?;
    crate::transport::buf::rr3_verify_crc(&header, &payload)?;
    Ok(Rr3Frame { header, payload })
}

/// 读满 128B 定长头（空读 = 对端关闭；半头 = TornHeader）。
fn rr3_head_read(r: &mut impl Read) -> Result<Rr3Header, Rr3FrameError> {
    let mut head = [0u8; RR3_IPC_HDR_SIZE];
    let got = read_fill(r, &mut head)?.ok_or(Rr3FrameError::Closed)?;
    if got < head.len() {
        return Err(Rr3FrameError::TornHeader { got });
    }
    Rr3Header::from_bytes(&head).map_err(Rr3FrameError::Header)
}

/// 读满 payload（`want=0` 不分配；半 payload 报 TornPayload，已读计数如实）。
fn rr3_payload_read(r: &mut impl Read, want: usize) -> Result<Vec<u8>, Rr3FrameError> {
    if want == 0 {
        return Ok(Vec::new());
    }
    let mut payload = vec![0u8; want];
    let got = read_fill(r, &mut payload)?.ok_or(Rr3FrameError::TornPayload { want, got: 0 })?;
    if got != want {
        return Err(Rr3FrameError::TornPayload { want, got });
    }
    Ok(payload)
}

/// 写一帧
///
/// **整帧拼成连续字节后一次 `write_all`**：对"一帧一次、单写者"的低频面（CLI、
/// 安装期探针、测试夹具）这是最省心的形状——读侧任何时刻都只可能看到完整帧。
/// 高频广播面不要走这里：每个收件连接每帧都要付一次整帧复制，rrd 的写线程因此
/// 改用 [`rr3_frame_write_io`]（零拷贝、单次 `writev`）；板侧需要"所有权移交、
/// 不复制"时用 [`Rr3FrameBuf`](crate::transport::Rr3FrameBuf) 的 `rr3_send_buf`。
pub fn rr3_frame_write(w: &mut impl Write, f: &Rr3Frame) -> Result<(), Rr3FrameError> {
    let bytes = rr3_frame_to_bytes(f)?;
    w.write_all(&bytes)
        .map_err(|e| Rr3FrameError::Io(e.to_string()))?;
    w.flush().map_err(|e| Rr3FrameError::Io(e.to_string()))
}

/// 零拷贝写帧（std 面）：头 128B 栈缓冲 + payload 两段 iovec 一次 `write_vectored`
/// 提交，部分写在内部续投——**不复制整帧**，字节与 [`rr3_frame_write`] 逐字相同。
///
/// 语义约定（与 `rr3_frame_write` 的分工）：本函数只做字节面，**帧级原子性由调用方
/// 保证**——同一流上同一时刻只能有一个写者（rrd 用出向锁、模块客户端用 socket
/// 互斥），否则两帧的段可能在流上交错。错误原样上抛 `std::io::Error`，让调用方
/// 各自分类（rrd 要分"对端 5s 不收"与"通道坏了"，模块侧折成字符串）。
#[cfg(not(target_os = "none"))]
pub fn rr3_frame_write_io(w: &mut impl std::io::Write, f: &Rr3Frame) -> std::io::Result<()> {
    rr3_frame_wr_check(f)?;
    let hdr = crate::protocol::header::rr3_header_encode(&f.header, &f.payload);
    let mut bufs = [
        std::io::IoSlice::new(&hdr),
        std::io::IoSlice::new(&f.payload),
    ];
    let mut rest: &mut [std::io::IoSlice<'_>] = &mut bufs;
    while rest.iter().any(|b| !b.is_empty()) {
        match w.write_vectored(rest) {
            Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::WriteZero)),
            Ok(n) => std::io::IoSlice::advance_slices(&mut rest, n),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
    w.flush()
}

/// 零拷贝写侧前置判据：协议上限先于实长对账（与 `rr3_frame_to_bytes` 同一条
/// 判据）——超限帧对端读侧必拒，写侧也不许先把半个巨型帧投上线。
fn rr3_frame_wr_check(f: &Rr3Frame) -> std::io::Result<()> {
    rr3_frame_wr_cap(f.header.payload_len)?;
    if f.header.payload_len as usize != f.payload.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "头声明 payload_len={} 与实际 {} 不符",
                f.header.payload_len,
                f.payload.len()
            ),
        ));
    }
    Ok(())
}

/// 写侧协议上限（与读侧 [`MAX_PAYLOAD_LEN`] 同一条判据）：超限在源头拒。
fn rr3_frame_wr_cap(len: u32) -> std::io::Result<()> {
    if len > MAX_PAYLOAD_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("头声明 payload_len={len} 超协议上限 {MAX_PAYLOAD_LEN}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

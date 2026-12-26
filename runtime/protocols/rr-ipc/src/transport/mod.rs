// SPDX-License-Identifier: Apache-2.0
//! 传输层：trait 定型 + uds 唯一实现（ADR-0008）。
//!
//! 门下沉（ADR-0018）：`target_os = "none"` 也编译——窄缝 [`Rr3ByteStream`] 与帧
//! 缓冲（buf，alloc 面）no_std 可达；std::io 半边（frame/uds/uart、Listener/
//! Endpoint、std adapter）留门内，裸金属接总线＝实现两个 usize 方法。
//!
//! 三 trait 即接缝：`Rr3TransportConn` 所有权移交（send 消费整个帧缓冲，recv 返回
//! 新分配缓冲）；`Rr3TransportListener` 一次 accept 的 Err 只属那一次；
//! `Rr3TransportEndpoint` 清理残留→bind。不引 async：rrd 是"每连接 2 线程 + 阻塞
//! IO"，async 运行时只进模块侧（M3）。
//! 分层：uds（[`RR3_UDS_PATH_DEFAULT`]，可被 [`RR3_BUS_PATH_ENV`] 覆盖）/ tcp（多机
//! 协作，预留）/ uart（跨机点对点，conn 面 blanket impl 同源帧语义）。反射环永不
//! 进总线；shm 位已按 L-32 摘面，本模块无第二实现。

pub mod buf;
pub mod bytestream;
#[cfg(not(target_os = "none"))]
pub mod frame;
#[cfg(unix)]
pub mod uds;
// UART 第三实现位（0.0.7 批C，ADR-0008）：宿主侧 raw termios；点对点无监听语义，
// 只落 conn 面（Read+Write 经 std 单向 adapter 进窄缝、再由 blanket impl 覆盖），
// endpoint/listener 两 trait 不适用
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod uart;

// no_std 显式化（0.0.7 批B 口径）：std prelude 不随 `#![no_std]` 隐式注入
use alloc::format;
#[cfg(not(target_os = "none"))]
use alloc::string::{String, ToString};

use crate::protocol::wire::Rr3FrameError;
use crate::transport::buf::{rr3_framebuf_read, Rr3FrameBuf};
use crate::transport::bytestream::Rr3ByteStream;

/// 默认 UDS 路径（ADR-0006 §6，自有路径避免与同机真实 Airymax 运行时冲突）
pub const RR3_UDS_PATH_DEFAULT: &str = "/var/run/rock3-ipc.sock";

/// 覆盖 UDS 路径的环境变量键（naming.md：`RR3_` 大写前缀）
pub const RR3_BUS_PATH_ENV: &str = "RR3_BUS_PATH";

/// `RR3_BUS_PATH` 裁决（全仓单一读点）：未设 → `Ok(None)`（调用方走缺省端点）；
/// 已设但空/全空白/非 UTF-8 → `Err` 点名（禁止静默回落缺省总线：错连别处或
/// 审计落错目录）。合法值返回 trim 后的串。
#[cfg(not(target_os = "none"))]
pub fn rr3_bus_env(raw: Option<std::ffi::OsString>) -> Result<Option<String>, String> {
    let Some(os) = raw else {
        return Ok(None);
    };
    let Some(s) = os.to_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(format!(
            "环境变量 {RR3_BUS_PATH_ENV} 已设置但为空或非 UTF-8（拒绝回落缺省总线路径）"
        ));
    };
    Ok(Some(s.to_string()))
}

/// 连接侧：同步阻塞、所有权移交（ADR-0007 §裁定 3 / ADR-0008）。
///
/// - `rr3_send_buf`：**消费**整个缓冲；未 seal 时先幂等 seal 再发送，整帧单次提交，
///   读侧不可能看到两半。
/// - `rr3_recv_buf`：阻塞至读满一帧；缓冲所有权随返回值移交。
///   错误语义与帧层一致（`Closed` / `TornHeader` / `TornPayload` / `Header` / `Io`）。
pub trait Rr3TransportConn: Send {
    fn rr3_send_buf(&mut self, buf: Rr3FrameBuf) -> Result<(), Rr3FrameError>;
    fn rr3_recv_buf(&mut self) -> Result<Rr3FrameBuf, Rr3FrameError>;
}

/// 监听侧：accept 产出连接。
#[cfg(not(target_os = "none"))]
pub trait Rr3TransportListener: Send {
    type Conn: Rr3TransportConn;
    /// 阻塞 accept 一条连接。`Err` 只描述这一次 accept（如临时 fd 用尽），不是监听终结。
    fn rr3_accept(&self) -> std::io::Result<Self::Conn>;
}

/// 监听端点建立：清理残留 → bind。
#[cfg(not(target_os = "none"))]
pub trait Rr3TransportEndpoint: Sized {
    /// 清理上一次运行留下的端点残留。uds：socket 文件存在即删；不存在不报错。
    fn rr3_cleanup(path: &std::path::Path) -> std::io::Result<()>;
    /// 建立监听端点。
    fn rr3_bind(path: &std::path::Path) -> std::io::Result<Self>;
}

/// 窄缝上的通用实现（批J G1 换底，ADR-0018 修订 1 ③）：blanket impl 的下底从
/// `Read + Write` 换到 [`Rr3ByteStream`]——uds 的 `UnixStream`、uart 的 raw fd 包装
/// 经 std 单向 adapter 进缝后仍由本实现覆盖（行为与线上字节零改动）；板侧类型
/// 直接实现两个 `usize` 方法即可获得同一份帧语义（mod.rs tests 的形状用例为证）。
impl<S: Rr3ByteStream + Send> Rr3TransportConn for S {
    fn rr3_send_buf(&mut self, mut buf: Rr3FrameBuf) -> Result<(), Rr3FrameError> {
        buf.rr3_seal(); // 幂等：未 seal 就 seal，已 seal 落同一串字节
        let bytes = buf.rr3_as_sealed_bytes()?;
        let want = bytes.len();
        let got = self.rr3_write_all_bytes(bytes);
        if got != want {
            // 缝上无错误对象：按已写出数如实点名（io 错误折进计数，见 bytestream.rs 注记）
            return Err(Rr3FrameError::Io(format!(
                "写字节流失败：要 {want} 字节实出 {got} 字节"
            )));
        }
        Ok(())
    }

    fn rr3_recv_buf(&mut self) -> Result<Rr3FrameBuf, Rr3FrameError> {
        rr3_framebuf_read(self)
    }
}

/// std 承载侧**单向 adapter**（批J G1）：把 `std::io` 的 Read+Write 世界接进窄缝。
/// 机制核（[`Rr3ByteStream`] 与上面的 blanket impl）不引 std；本 impl 只在 std
/// 目标编译。错误折叠（缝上没有错误通道，代价见 bytestream.rs 模块注记）：
/// 读侧 io 错误 → 0（EOF 形状）；写侧 io 错误 → 返回已写出字节数（短写形状）。
/// Interrupted 重试语义原样保留（与旧 `read_fill` / `write_all` 同源）。
#[cfg(not(target_os = "none"))]
impl<T: std::io::Read + std::io::Write> Rr3ByteStream for T {
    fn rr3_read_into(&mut self, buf: &mut [u8]) -> usize {
        loop {
            match self.read(buf) {
                Ok(0) => return 0,
                Ok(n) => return n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return 0,
            }
        }
    }

    fn rr3_write_all_bytes(&mut self, buf: &[u8]) -> usize {
        let mut done = 0usize;
        while done < buf.len() {
            match self.write(&buf[done..]) {
                Ok(0) => return done, // 无进展（WriteZero 形状）——按已写出数返回
                Ok(n) => done += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return done,
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::header::{opcode, Rr3Header};
    use alloc::vec::Vec;

    fn hdr(payload_len: u32) -> Rr3Header {
        let mut h = Rr3Header::rr3_hdr_broadcast(opcode::SEND, payload_len);
        h.trace_id = 0x1234_5678;
        h
    }

    /// 板侧 conn 形状用例（批J G2 的宿主面证据）：FakeStream 只实现
    /// [`Rr3ByteStream`] 两个 `usize` 方法——这就是板侧作者要写的全部——不实现
    /// Read/Write，经 blanket impl 即得完整帧语义。缓冲进出都在内存，无 io 无时钟。
    struct FakeStream {
        /// 对端发来的字节（recv 侧读它）
        rx: Vec<u8>,
        /// 发往对端的字节（send 侧写它）
        tx: Vec<u8>,
        rx_pos: usize,
        /// Some(n) = 写超过 n 字节的部分被丢弃（短写注入，验证 Io 点名）
        fail_write_after: Option<usize>,
    }

    impl FakeStream {
        fn new(rx: Vec<u8>) -> Self {
            Self {
                rx,
                tx: Vec::new(),
                rx_pos: 0,
                fail_write_after: None,
            }
        }
    }

    impl Rr3ByteStream for FakeStream {
        fn rr3_read_into(&mut self, buf: &mut [u8]) -> usize {
            if self.rx_pos >= self.rx.len() {
                return 0; // 对端关闭
            }
            let n = buf.len().min(self.rx.len() - self.rx_pos);
            buf[..n].copy_from_slice(&self.rx[self.rx_pos..self.rx_pos + n]);
            self.rx_pos += n;
            n
        }

        fn rr3_write_all_bytes(&mut self, buf: &[u8]) -> usize {
            if let Some(limit) = self.fail_write_after {
                if limit < buf.len() {
                    self.tx.extend_from_slice(&buf[..limit]);
                    return limit;
                }
            }
            self.tx.extend_from_slice(buf);
            buf.len()
        }
    }

    /// send → recv 往返逐字节一致：seal 幂等、128B 头、payload 前缀全走缝面。
    #[test]
    fn fake_conn_round_trip() {
        let f = crate::protocol::wire::Rr3Frame {
            header: hdr(5),
            payload: b"hello"[..].to_vec(),
        };
        let mut conn = FakeStream::new(Vec::new());
        conn.rr3_send_buf(Rr3FrameBuf::try_from(&f).unwrap())
            .expect("发送应成功");

        // 线上字节 = 头 + payload 一整块（128B 定长头，与 golden 同一布局事实源）
        let sent = crate::protocol::wire::rr3_frame_to_bytes(&f).unwrap();
        assert_eq!(conn.tx, sent, "整帧单次提交，读侧不可能看到两半");

        // 把发出的字节喂回读侧，recv 应还原同一帧
        let mut back = FakeStream::new(conn.tx.clone());
        let got = back.rr3_recv_buf().expect("读帧应成功");
        // 头里的 CRC 由载荷算出（线上真值），不是发送前的 0
        let mut want = f.clone();
        want.header.payload_crc32 = crate::protocol::header::rr3_crc32(&f.payload);
        assert_ne!(want.header.payload_crc32, 0, "带载荷的头 CRC 必须非零");
        assert_eq!(
            crate::protocol::wire::Rr3Frame::try_from(got).unwrap(),
            want
        );
    }

    /// 未 seal 的缓冲照走"先幂等 seal 再发"路径——rr3_seal 语义不随换底漂移。
    #[test]
    fn fake_buf_sending() {
        let mut buf = Rr3FrameBuf::rr3_new(hdr(3));
        buf.rr3_payload_mut().copy_from_slice(b"abc");
        assert!(!buf.rr3_sealed());

        let mut conn = FakeStream::new(Vec::new());
        conn.rr3_send_buf(buf).expect("发送应成功");
        let want = {
            let f = crate::protocol::wire::Rr3Frame {
                header: hdr(3),
                payload: b"abc"[..].to_vec(),
            };
            crate::protocol::wire::rr3_frame_to_bytes(&f).unwrap()
        };
        assert_eq!(conn.tx, want, "未 seal 时先幂等 seal 再发送");
    }

    /// 短写（板侧写出失败的最常见形状）→ Io 点名要/实出，且已写出的部分如实落流
    /// （与旧 write_all 部分写语义一致：缝上错误折进计数）。
    #[test]
    fn fake_write_named() {
        let f = crate::protocol::wire::Rr3Frame {
            header: hdr(8),
            payload: b"12345678"[..].to_vec(),
        };
        let mut conn = FakeStream::new(Vec::new());
        conn.fail_write_after = Some(10); // 128 + 8 = 136 字节只出 10 个
        let err = conn
            .rr3_send_buf(Rr3FrameBuf::try_from(&f).unwrap())
            .expect_err("短写必须报错");
        assert!(
            matches!(err, Rr3FrameError::Io(ref m) if m.contains("要 136 字节实出 10 字节")),
            "错误必须点名要/实出: {err:?}"
        );
        assert_eq!(conn.tx.len(), 10, "已写出的部分如实落流");
    }

    /// 对端关闭（读侧恒 0）→ Closed，与帧层错误语义同源。
    #[test]
    fn fake_eof_closed() {
        let mut conn = FakeStream::new(Vec::new());
        assert_eq!(conn.rr3_recv_buf(), Err(Rr3FrameError::Closed));
    }

    /// 半帧头 → TornHeader{got}（半帧不得当新帧起始——板侧拒收路径与 uds 同源）。
    #[test]
    fn fake_torn_header_rej() {
        let mut torn = hdr(9).to_bytes().to_vec();
        torn.truncate(64);
        let mut conn = FakeStream::new(torn);
        assert_eq!(
            conn.rr3_recv_buf(),
            Err(Rr3FrameError::TornHeader { got: 64 })
        );
    }

    /// 策略帽（UART 桥与所有 conn 读侧共用）：头声明超 1MiB 帽时在分配前
    /// 拒收，错误点名 len/cap（不再按 64MiB 协议上界直接分配）。
    #[test]
    fn fake_recv_rej_cap() {
        let cap = crate::framing::RR3_FRAMING_PLEN_CAP_DEFAULT;
        let over = cap as u32 + 1;
        let mut conn = FakeStream::new(hdr(over).to_bytes().to_vec());
        assert_eq!(
            conn.rr3_recv_buf(),
            Err(Rr3FrameError::PayloadCap { len: over, cap })
        );
    }

    /// 总线端点 env 裁决：未设 → None；合法值 trim 后生效；空/非 UTF-8 点名拒
    /// （不得把坏配置当未设静默回落缺省总线）。
    #[test]
    fn bus_env_named() {
        assert_eq!(rr3_bus_env(None).unwrap(), None);
        assert_eq!(
            rr3_bus_env(Some(" /tmp/bus.sock ".into()))
                .unwrap()
                .as_deref(),
            Some("/tmp/bus.sock")
        );
        let e = rr3_bus_env(Some("   ".into())).unwrap_err();
        assert!(
            e.contains(RR3_BUS_PATH_ENV) && e.contains("拒绝回落"),
            "{e}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad = std::ffi::OsString::from_vec(alloc::vec![0xff]);
            assert!(rr3_bus_env(Some(bad)).unwrap_err().contains("非 UTF-8"));
        }
    }
}

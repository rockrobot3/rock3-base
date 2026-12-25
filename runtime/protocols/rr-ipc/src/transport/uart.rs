// SPDX-License-Identifier: Apache-2.0
//! UART 传输（ADR-0008 第三实现位；线上帧格式不变）。
//!
//! 点对点字节流：宿主侧按 raw termios 打开串口，帧语义由 blanket impl 免费覆盖
//! （下底 [`Rr3ByteStream`](crate::transport::bytestream::Rr3ByteStream)），半帧 /
//! 坏 magic / 长度不符的拒收与 uds 同源。无监听/accept 语义，endpoint 与 listener
//! 两 trait 不适用——硬套点对点等于撒谎。
//! 系统调用面手写 `extern "C"` 壳（open/close/read/write/tcgetattr/tcsetattr/
//! cfmakeraw/ioctl/fcntl），不引 libc；termios 按平台分 `cfg`，`const _` 断言尺寸。
//!
//! 排他开口：按 (进程, 路径) flock 登记账本——每路径首个 open 开长寿命 guard fd 并
//! `flock(LOCK_EX|LOCK_NB)`，同进程后续 open 只记账重入（桥 rx/tx 双开合法），跨进程
//! 第二 opener 当场拒绝。不用 TIOCEXCL（Linux 连自家双开一起拦、macOS 的 TS_XCLUDE
//! 对 O_NOCTTY 无效），外部进程不守 flock 须按 runbook 先清场；fd 一律 `O_CLOEXEC`。
//! 波特率只收 [`rr3_uart_baud_speed`] 认的档位（115200 缺省 / 9600 / 921600 / 1.5M / 2M）。

use std::io::{Read, Write};
use std::path::Path;

/// 默认波特率（0.0.7 方案 §9.2：115200 起步）
pub const RR3_UART_BAUD_DEFAULT: u32 = 115200;

/// C `char`：取平台真值（std::ffi::c_char 随目标 ABI 定符号——Linux aarch64/
/// riscv64 等无符号平台为 u8，x86_64-linux/macOS 为 i8；手写 cfg 曾漏 riscv64）。
type CChar = std::ffi::c_char;

mod sys;
use sys::*;

// no_std 显式化（0.0.7 批B 口径）：std prelude 不随 `#![no_std]` 隐式注入
use std::collections::HashMap;
use std::format;
use std::string::String;
use std::sync::{Mutex, OnceLock};

mod excl;
mod io;
mod term;
#[cfg(test)]
mod tests;

pub use excl::rr3_uart_baud_speed;
use excl::*;
// 零读分类的专测按 `crate::transport::uart::rr3_zero_read` 取用（tests/conn.rs），
// 由父模块转名一次（`pub(super)`，不外扩到 crate API）。
#[cfg(test)]
use io::rr3_zero_read;
use term::*;

/// UART 连接：raw termios 串口 fd 的所有权包装。
///
/// 帧语义免费：实现 [`Read`] + [`Write`] 后经 std 单向 adapter 进窄缝
/// [`Rr3ByteStream`](crate::transport::bytestream::Rr3ByteStream)，再由 transport 的
/// blanket impl 覆盖 [`Rr3TransportConn`](crate::transport::Rr3TransportConn)，
/// 半帧/坏帧拒收与 uds 同源。
pub struct Rr3UartConn {
    fd: i32,
    /// 排他账本键（open 路径）；`from_fd` 测试注入路径不记账，为 None。
    excl_path: Option<String>,
    /// 上次成功写出的时刻（空闲前导判据，见 [`Self::tx_idle_preamble`]）。
    /// `None` = 历史未知（开口后首突发），同口径加前导。
    last_tx: Option<std::time::Instant>,
    /// 写侧等待预算（毫秒；`None` = 缺省纯阻塞语义，见 [`Self::rr3_wr_timeout_ms`]）。
    wr_timeout: Option<i32>,
}

/// 空闲多久后的宿主→板突发需要前导字节（判据实验与机理见
/// [`Rr3UartConn::tx_idle_preamble`]）。
const TX_PREAMBLE_IDLE: std::time::Duration = std::time::Duration::from_millis(20);
/// 前导字节与正式字节之间的间隔：给板面留出消费前导（空行）并回到窥视点的
/// 时间。1.5M 下一字节 6.7µs，2ms 足够板面走完 `read_line` 空行分支。
const TX_PREAMBLE_GAP: std::time::Duration = std::time::Duration::from_millis(2);

/// 配置收尾失败的唯一归还点：关掉按所有权契约移交的 fd，原样回错。
/// `open_with_baud`（开口配置失败回滚）与 `from_fd`（注入配置失败）共用同一条契约。
fn rr3_close_err(fd: i32, e: std::io::Error) -> std::io::Error {
    // SAFETY：调用方按所有权契约移交 fd，close 一次即归还。
    unsafe { c_close(fd) };
    e
}

impl Rr3UartConn {
    /// 打开串口设备并配 raw 模式（默认 115200）。开口即排他登记（见模块注记
    /// "排他开口"）：同进程重入放行（桥 rx/tx 双开形状），跨进程第二个 opener
    /// 当场被拒。
    pub fn open(path: &Path) -> std::io::Result<Self> {
        Self::open_with_baud(path, RR3_UART_BAUD_DEFAULT)
    }

    /// 打开串口设备并配 raw 模式，波特率显式给定（白名单见 [`rr3_uart_baud_speed`]）。
    pub fn open_with_baud(path: &Path, baud: u32) -> std::io::Result<Self> {
        let speed = rr3_uart_baud_speed(baud)?;
        // 排他登记先行：guard 拿不到就不开数据 fd，报错点名叫人（fail-closed）。
        let key = path.to_string_lossy().into_owned();
        excl_enter(&key)?;
        use std::os::unix::ffi::OsStrExt;
        let mut cpath = path.as_os_str().as_bytes().to_vec();
        cpath.push(0);
        // SAFETY：cpath 以 NUL 结尾，open 只读它；两参形状与 open(2) 变参声明一致。
        // O_NONBLOCK：open(2) 自身不得在 carrier 上悬住——隔离型 USB-TTL 适配器
        // 的 DCD 经隔离器悬空恒"无载波"，阻塞 open 永挂（2026-10-24 隔离棒现场
        // 实锤；guard fd 同理由见 excl_enter）。O_CLOEXEC 同 excl_enter guard：
        // 通信 fd 不随 spawn 泄漏进子进程（description 副本钉住 termios 配置与
        // 队列状态，同批N21 件一根因面）。非阻塞位在 configure 成功后由
        // [`rr3_uart_clear_nb`] 撤除，读写语义与旧阻塞版逐点等价。
        let fd = unsafe {
            c_open(
                cpath.as_ptr() as *const CChar,
                O_RDWR | O_NOCTTY | O_NONBLOCK | O_CLOEXEC,
            )
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            excl_exit(&key);
            return Err(e);
        }
        // 撤 O_NONBLOCK：Read/Write 是阻塞语义（VMIN=1 等 ≥1 字节），收尾失败则归还 fd。
        if let Err(e) = configure(fd, speed).and_then(|()| rr3_uart_clear_nb(fd)) {
            let e = rr3_close_err(fd, e);
            excl_exit(&key);
            return Err(e);
        }
        Ok(Self {
            fd,
            excl_path: Some(key),
            last_tx: None,
            wr_timeout: None,
        })
    }

    /// 从已打开的 fd 建连接并配 raw 模式（单测经 pty 注入用；**取得 fd 所有权**，
    /// 失败也同样归还——任一失败路径都 close，与 [`Self::open_with_baud`] 的
    /// "不回话也不留 fd"同一条契约，调用方不欠清理）。
    /// 不参与排他账本（fd 非本模块 open 所出，guard 无从挂靠）。
    #[cfg(test)]
    pub(crate) fn from_fd(fd: i32, baud: u32) -> std::io::Result<Self> {
        if let Err(e) = rr3_uart_baud_speed(baud).and_then(|s| configure(fd, s)) {
            return Err(rr3_close_err(fd, e));
        }
        Ok(Self {
            fd,
            excl_path: None,
            // 测试注入路径（pty）：显式置"刚写过"——单测按精确字节对拍，前导会
            // 打乱；前导行为另有专测（tx_idle_preamble 用例）。
            last_tx: Some(std::time::Instant::now()),
            wr_timeout: None,
        })
    }

    /// 冲掉**当前**输入队列（TCIFLUSH 只冲收不冲发）。开口即净只覆盖开口时刻
    /// 之前的积压——开口本身触发的复位（CP2102 DTR/RTS 翻转 → ESP32 EN）会让
    /// 板端开机 banner 在开口 flush **之后**才陆续进队，宿主发首帧前须再冲一次
    /// （批C 真板 e2e 实证：1.2s settle 后 banner 残留致首读 BadMagic）。
    pub fn rr3_flush_input(&self) -> std::io::Result<()> {
        // SAFETY：fd 属 self，是 open/from_fd 配置过的合法描述符。
        if unsafe { c_tcflush(self.fd, TCIFLUSH) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

/// 把已打开的串口 fd 配成 raw + 指定波特率并撤除 O_NONBLOCK（等价
/// [`Rr3UartConn::open_with_baud`] 的配置收尾，但不记账、不冲队列）——供只读
/// 诊断工具（rr3-flash verify-boot 串口日志面）复用同一套平台 termios 配置。
pub fn rr3_uart_raw_fd(fd: i32, baud: u32) -> std::io::Result<()> {
    let speed = rr3_uart_baud_speed(baud)?;
    rr3_termios_raw(fd, speed).and_then(|()| rr3_uart_clear_nb(fd))
}

impl Drop for Rr3UartConn {
    fn drop(&mut self) {
        // SAFETY：fd 是 open/from_fd 取得的合法描述符，close 一次即归还。
        unsafe { c_close(self.fd) };
        // 参与排他账本的（open 路径出身的）退账；refs 归零即放锁。
        if let Some(p) = &self.excl_path {
            excl_exit(p);
        }
    }
}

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

/// C `char`：Linux aarch64 上是无符号（char 无符号平台），x86_64-linux/macOS 有符号。
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
type CChar = u8;
#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
type CChar = i8;

mod sys;
use sys::*;

// no_std 显式化（0.0.7 批B 口径）：std prelude 不随 `#![no_std]` 隐式注入
use std::collections::HashMap;
use std::format;
use std::string::String;
use std::sync::{Mutex, OnceLock};

mod excl;
mod term;
#[cfg(test)]
mod tests;

pub use excl::rr3_uart_baud_speed;
use excl::*;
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

    /// 超时读（机制面，0.0.5 批D④ d4 600s 实锤新增）：`poll(2)` 等就绪至
    /// `timeout_ms`，就绪即 `read(2)` 一次。`Ok(0)` **只**表示超时无数据——
    /// "此刻无数据"语义，不是 EOF；poll 就绪后的零读一律 `Err(BrokenPipe)`
    /// （read 成功返回字节数，0 即文件尾——批665 收口：旧实现按 revents 分叉，
    /// 仅含 POLLIN 的零读仍按 `Ok(0)` 上交，零读拍会以 poll 立即返回的速度
    /// 空转），调用方按读失败重连。缺省 [`Read::read`] 的 VMIN=1/VTIME=0 纯阻塞
    /// 语义保持不变（桥/哨兵等其余用户的正当语义）；本方法只给"必须能醒来"
    /// 的收流端一个出口——d4 实锤：驱动层丢字节后帧层等幻影帧尾纯阻塞永不
    /// 返回（幻影帧头 magic 线上字节 "1ERA" 全落在 b64 字母表内，b64 载荷里
    /// 撞上即合法幻影帧头）。EINTR 折叠为 `Ok(0)`（此轮无数据，调用方重试自便）。
    pub fn rr3_read_timeout(&mut self, buf: &mut [u8], timeout_ms: i32) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut pfd = PollFd {
            fd: self.fd,
            events: POLLIN,
            revents: 0,
        };
        // SAFETY：pfd 活到调用返回，fd 属 self。
        let r = unsafe { c_poll(&mut pfd, 1, timeout_ms) };
        if r < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                return Ok(0);
            }
            return Err(e);
        }
        if r == 0 {
            return Ok(0); // 超时：此刻无数据（非 EOF）
        }
        // poll 就绪在 macOS pty 上会谎报（批675 实测：revents=POLLIN 但队列无字节，
        // 阻塞 read 越过 timeout_ms 无限挂——读手停摆到下一字节到达，现场形同"板面
        // 静默"）。就绪后的这一读临时切非阻塞，EAGAIN 由 [`rr3_read_ready`] 折叠为
        // "本拍无数据"；读完无条件恢复阻塞档（与写侧批652 同一纪律：poll 只当提示，
        // 真值以 read 自身返回为准）。
        rr3_uart_set_nb(self.fd)?;
        let out = rr3_read_ready(self.fd, buf, pfd.revents);
        rr3_uart_clear_nb(self.fd)?;
        out
    }
}

/// 就绪后读一次（EINTR 重试；部分读如实上交）。零读一律交 [`rr3_zero_read`]
/// 归 EOF。就绪后的 fd 由调用方临时切非阻塞：`EAGAIN` = poll 谎报（本拍无
/// 数据），按超时语义上交 `Ok(0)`，不得当成读失败去重连——"无数据"的正当
/// 形状是 poll 超时（r==0）或谎报后的 EAGAIN，不是阻塞 read 去等。
fn rr3_read_ready(fd: i32, buf: &mut [u8], revents: i16) -> std::io::Result<usize> {
    loop {
        // SAFETY：buf 活到调用返回，fd 是调用方已验证就绪的描述符。
        let n = unsafe { c_read(fd, buf.as_mut_ptr() as *mut std::ffi::c_void, buf.len()) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if e.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(0);
            }
            return Err(e);
        }
        if n == 0 {
            return rr3_zero_read(revents);
        }
        return Ok(n as usize);
    }
}

/// 零读分类（批620 起，批665 收口）：poll 就绪后的 `read(2)` 归零**只可能是
/// EOF**——read 成功返回字节数，0 即文件尾；"此刻无数据"是 poll 超时的语义
/// （r==0，根本不进 read），不是 read 的返回值。两种形状都返回 `BrokenPipe`
/// 让调用方走"读失败 → 重连"；revents 只决定诊断文案（HUP/ERR/NVAL = 拔线，
/// 仅 POLLIN = 驱动异常）。批620 只把前者归挂断，后者按 `Ok(0)` 上交——调用方
/// 零读拍（桥 250ms / 音频收流）会以 poll 立即返回的速度空转，只能靠静默阈值
/// 兜底。
fn rr3_zero_read(revents: i16) -> std::io::Result<usize> {
    let why = if revents & (POLLHUP | POLLERR | POLLNVAL) != 0 {
        "已挂断"
    } else {
        "poll 就绪但无字节（驱动异常或对端已走）"
    };
    Err(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        format!("串口零读（revents={revents:#06x}，{why}）：连接已不可用"),
    ))
}

/// 写预算耗尽：`TimedOut` 点名"对端不消费"——此刻写不动，不是连接报废证据；
/// 调用方按写失败处置（报废/重连）即可。
fn rr3_wr_timeout_err(ms: i32) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("串口写超时（{ms}ms 内对端不消费）：发送队列已满"),
    )
}

/// 缺省写：纯阻塞 `write(2)` 一次（部分写如实上交）。
fn rr3_write_block(fd: i32, buf: &[u8]) -> std::io::Result<usize> {
    // SAFETY：buf 活到调用返回，fd 属调用方连接。
    let n = unsafe { c_write(fd, buf.as_ptr() as *const std::ffi::c_void, buf.len()) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(n as usize)
}

/// 超时档写（批652）：fd 已切非阻塞，`EAGAIN` 按 1ms 步进等队列腾挪，预算
/// 耗尽即 [`rr3_wr_timeout_err`]；`EINTR` 重试，其余错误原样上交。
///
/// **为什么以 EAGAIN 为准而不是 `poll(POLLOUT)`**：macOS pty 实测 poll 会谎报
/// 可写——发送队列已满仍置 POLLOUT，随即阻塞写挂死（批652 首版现场）。write
/// 自身的 EAGAIN 是唯一可信的"队列满"判据；1ms 步进对串口吞吐无影响（满队时
/// 每次仍能推进至多一个报文段，远高于线速）。
fn rr3_write_nb(fd: i32, buf: &[u8], ms: i32) -> std::io::Result<usize> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
    loop {
        // SAFETY：buf 活到调用返回，fd 属调用方连接。
        let n = unsafe { c_write(fd, buf.as_ptr() as *const std::ffi::c_void, buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if e.kind() != std::io::ErrorKind::WouldBlock {
            return Err(e);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(rr3_wr_timeout_err(ms));
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(1)));
    }
}

impl Rr3UartConn {
    /// 读侧超时档（十分之一秒粒度；`0` = 恢复缺省纯阻塞 VMIN=1/VTIME=0）。
    ///
    /// **为什么需要**：宿主对板侧的 `rr3.method` 是"发一帧等一帧"的同步往返，
    /// 缺省阻塞读在板侧死机/复位/线断时**永不返回**——调用线程（rrd 的 HAL 面、
    /// 面板 RPC）整条挂死，连接也无法报废重开。置 VMIN=0/VTIME=n 后，静默超过
    /// n×100ms 的读回 `Ok(0)`，帧层按 Closed 上报，调用方据此报废连接（下次
    /// 调用重开并 `rr3_flush_input` 净化残字节）。
    ///
    /// 语义边界：VTIME 是**字节间**静默窗口，不是整帧总时长——帧内字节间隔在
    /// 1.5M 下 ~6.7µs，正常链路远小于任一台法档位；只有"根本没人发"才会触发。
    /// 对桥/哨兵等本来就该阻塞等的收流端不适用，故只作显式调用。
    pub fn rr3_set_read_timeout(&self, ds: u8) -> std::io::Result<()> {
        let mut t = rr3_termios_of(self.fd)?;
        rr3_vtime(&mut t, ds);
        // SAFETY：合法指针；TCSANOW 立即生效。
        if unsafe { c_tcsetattr(self.fd, TCSANOW, &t) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// 写侧等待预算（毫秒；`0` = 取消，恢复缺省纯阻塞语义）。
    ///
    /// **为什么需要**：缺省 [`Write::write`] 是纯阻塞——板侧死机/断线且内核发送
    /// 队列满时，宿主写线程会永久挂死（读侧有 [`Self::rr3_set_read_timeout`] 的
    /// 逃逸出口，写侧此前没有）。置预算后每次落笔临时切非阻塞并盯 write 自身的
    /// `EAGAIN`：队列持续不可写即回 [`std::io::ErrorKind::TimedOut`]（文案点名
    /// "对端不消费"），调用方按写失败报废/重连连接，线程不被拖死；挂断由 write
    /// 自身的 `EPIPE`/`EIO` 上报，与读侧同走"写失败 → 重连"。写完立即恢复阻塞
    /// 档——读侧 VMIN/VTIME 语义不受影响。
    ///
    /// 语义边界：判据是**内核发送队列可写**，不是"线路已发完"（`flush` 本就只
    /// 保证字节已交内核）；预算按单次写调用计，`write_all` 的每次续写各自计时，
    /// 对端缓慢但持续消费时每次都能在预算内推进，不累积成整帧总时长。
    pub fn rr3_wr_timeout_ms(&mut self, ms: u32) {
        self.wr_timeout = (ms > 0).then_some(ms as i32);
    }
}

impl Read for Rr3UartConn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            // SAFETY：buf 活到调用返回，fd 属 self。
            let n = unsafe {
                c_read(
                    self.fd,
                    buf.as_mut_ptr() as *mut std::ffi::c_void,
                    buf.len(),
                )
            };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue; // EINTR 重试语义与 read_fill 的 Interrupted 分支同源
                }
                return Err(e);
            }
            return Ok(n as usize);
        }
    }
}

impl Rr3UartConn {
    /// 空闲后首突发的**前导字节**（宿主→板方向；2026-10-30 帧面真机首验的根因处置）。
    ///
    /// **现象**：同一物理链路上，空闲后的宿主→板突发其**首字节**偶发失步（误码只坏
    /// 一个字节）——行面命令表现为 `ERR unknown cmd "NAN"` 一类首字符坏（混跑实测
    /// 0.067–0.083%），帧面则整帧被降级成行（`LINE_CAP`=128 < 帧长，板面回
    /// `ERR line too long`，请求**无痕消失**；frame_probe 实测 10 条中 2–3 条）。
    ///
    /// **判定实验**（frame_probe）：每帧前插 1 个 `\n` + 10ms → 三轮 **30/30**；
    /// 只插 200ms 帧间隔 → 仍 2–3 条失败（排除时序竞态）。前导替首字节挡枪：
    /// 板面对孤立 `\n` 是空行静默跳过；失步（若发生）只落在前导上，正式字节在
    /// 已同步的线上出发。
    ///
    /// **机理（假设，电气层）**：空闲后首突发的起始位边沿在线上振铃/反射下被
    /// 误判，采样错位只影响该字节。物理层根治选项 = TX 线串 100–330Ω 阻尼。
    ///
    /// **安全性**：前导只在空闲 > [`TX_PREAMBLE_IDLE`] 时插入并隔 [`TX_PREAMBLE_GAP`]
    /// 再发正式字节；同一 `write_all` 循环内的后续 `write` 距前次写出仅 µs 级，
    /// 不会再触发。桥的转发块若真被拆成两半（对端一次 write 全部送达，实际
    /// µs 级跟到），也因间隔远小于阈值而不插。
    fn tx_idle_preamble(&mut self) {
        let idle = self.last_tx.is_none_or(|t| t.elapsed() >= TX_PREAMBLE_IDLE);
        if !idle {
            return;
        }
        self.rr3_preamble_byte();
    }

    /// 写出前导 `\n` 并隔挡：写成功才记时刻（失败不拦路，正式字节自会报错）。
    fn rr3_preamble_byte(&mut self) {
        let one = [0x0Au8];
        // 写预算同样约束前导：队列满时不盲写（见 rr3_wr_timeout_ms）。
        if let Ok(1) = self.rr3_write_once(&one) {
            std::thread::sleep(TX_PREAMBLE_GAP);
            self.last_tx = Some(std::time::Instant::now());
        }
        // 前导写失败不拦路：正式字节的写出路径自会报错并交调用方处置。
    }

    /// 单次落笔（批652）：缺省档原样阻塞；写预算档临时切非阻塞 + `EAGAIN`
    /// 预算等待，完毕恢复阻塞档。前导与正式字节同走本方法——队列满时任何
    /// 一路都不得盲写挂死。
    fn rr3_write_once(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Some(ms) = self.wr_timeout else {
            return rr3_write_block(self.fd, buf);
        };
        rr3_uart_set_nb(self.fd)?;
        let r = rr3_write_nb(self.fd, buf, ms);
        // 恢复阻塞档：F_SETFL 失败只可能是 fd 已失效；写结果原样上交，
        // 读侧语义由下一次开口重建（&mut 独占，不存在并发读者被污染）。
        let _ = rr3_uart_clear_nb(self.fd);
        r
    }
}

impl Write for Rr3UartConn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // 空片无正式字节可护：不插前导、不睡间隔（写语义是纯空操作）。
        if buf.is_empty() {
            return Ok(0);
        }
        // 空闲前导（见 tx_idle_preamble）：本方法宿主→板全部写路径的单点——
        // rr3_send_buf（帧）经 std adapter 的 write 循环到达这里，桥/收流端的
        // write_all（行）经默认实现同样到达。
        self.tx_idle_preamble();
        // 写预算（见 rr3_wr_timeout_ms）：落笔等待与 EAGAIN 处置在 rr3_write_once
        // 收口；部分写交给 write_all 循环处理。
        let n = self.rr3_write_once(buf)?;
        self.last_tx = Some(std::time::Instant::now());
        Ok(n)
    }

    /// tty 无用户态缓冲，write_all 落内核即视为提交（tcdrain 级排空不做——
    /// 帧层 flush 语义要的是"字节已交付内核"，不是"线路已发完"）。
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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

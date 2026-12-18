// SPDX-License-Identifier: Apache-2.0
//! pty 伪串口夹具：openpty 出 fd + 与真设备同一条 termios 注入路径。

use crate::transport::uart::{CChar, Rr3UartConn, Termios};
use std::os::unix::io::FromRawFd;
use std::string::String;

extern "C" {
    /// pty 对（测试伪串口）。glibc ≥2.34 并入 libc，musl/macOS 原生就有。
    fn openpty(
        amaster: *mut i32,
        aslave: *mut i32,
        name: *mut CChar,
        termp: *const Termios,
        winp: *const std::ffi::c_void,
    ) -> i32;
}

/// 伪串口对：master 是裸 fd（测试经 File 写入），slave 走与真设备同一条
/// termios 配置路径（from_fd → cfmakeraw/VMIN/speed/tcsetattr）。
pub(super) fn pty_pair(baud: u32) -> (std::fs::File, Rr3UartConn) {
    let mut master = 0i32;
    let mut slave = 0i32;
    // SAFETY：两个出参都是本栈 i32，其余按 NULL 传。
    let rc = unsafe {
        openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_eq!(rc, 0, "openpty 失败：{}", std::io::Error::last_os_error());
    let conn = Rr3UartConn::from_fd(slave, baud).expect("slave termios 配置失败");
    // SAFETY：master 是 openpty 刚出的合法 fd，File 接管并负责 close。
    (unsafe { std::fs::File::from_raw_fd(master) }, conn)
}

/// 伪串口对（带 slave 设备路径）：openpty 的 `name` 出参给出 slave 路径
/// （macOS /dev/ttysNNN、Linux /dev/pts/N），供"按路径 open"的用例走真实
/// `open()` 入口（含 configure 全链：termios + 开口净化）。返回的 slave File
/// 由调用方持有保活（不参与收发，仅保证 slave 端在线——openpty 的出参 fd
/// 不归还就会丢，测试进程短命，随进程回收）。
#[cfg(test)]
pub(super) fn pty_pair_with_path() -> (std::fs::File, std::fs::File, std::path::PathBuf) {
    let mut master = 0i32;
    let mut slave = 0i32;
    let mut name = [0 as CChar; 128];
    // SAFETY：三个出参都是本栈合法内存，其余按 NULL 传。
    let rc = unsafe {
        openpty(
            &mut master,
            &mut slave,
            name.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_eq!(rc, 0, "openpty 失败：{}", std::io::Error::last_os_error());
    let len = name
        .iter()
        .position(|&c| c == 0)
        .expect("openpty name 未 NUL 结尾");
    let path: std::vec::Vec<u8> = name[..len].iter().map(|&c| c.to_ne_bytes()[0]).collect();
    let path = String::from_utf8(path).expect("pty 路径非 UTF-8");
    // SAFETY：master/slave 都是 openpty 刚出的合法 fd，各自 File 接管并负责 close。
    unsafe {
        (
            std::fs::File::from_raw_fd(master),
            std::fs::File::from_raw_fd(slave),
            std::path::PathBuf::from(path),
        )
    }
}

/// 半帧用例需要"读超时"而不是阻塞：把读侧切到 VMIN=0/VTIME=1（100ms 静默即返回 0）。
pub(super) fn set_read_timeout(conn: &Rr3UartConn) {
    conn.rr3_set_read_timeout(1).expect("设读超时失败");
}

/// 钉"刚写过"档：逐字节对拍用例在落笔前调用。空闲前导是按时间插入的产品行为
/// （>20ms），用例若依赖"构造后 20ms 内必然落笔"会在 CI 负载下漂——批653 实锤：
/// 注入 30ms 延迟即让正式字节前多一个 `\n`。前导自身行为由 `tx_idle_burst_idle`
/// 专测，对拍用例只钉正式字节。
pub(super) fn rr3_mark_recent(conn: &mut Rr3UartConn) {
    conn.last_tx = Some(std::time::Instant::now());
}

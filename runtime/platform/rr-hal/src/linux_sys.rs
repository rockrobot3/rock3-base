// SPDX-License-Identifier: Apache-2.0
//! Linux 平台系统调用安全边界单点：ioctl / read / write / close / fcntl 的
//! 裸调用全部收口于此，上层后端只调安全包装（调用面零裸指针、零裸调用）。
//! 编译门 target_os = "linux"（调用面同门）。

use std::os::raw::{c_int, c_ulong};

/// ioctl 传入可写结构体（指针由有效可变引用派生，布局由调用面与 ioctl 号配对）。
pub(crate) fn rr3_ioctl_mut<T>(fd: c_int, req: libc::Ioctl, arg: &mut T) -> c_int {
    // SAFETY：fd 合法；arg 为有效可变引用，req 与 T 布局配对由调用面保证。
    unsafe { libc::ioctl(fd, req, arg as *mut T as *mut libc::c_void) }
}

/// ioctl 传入只读参数（如 spidev 模式/字宽/时钟常量）。
pub(crate) fn rr3_ioctl_ref<T>(fd: c_int, req: libc::Ioctl, arg: &T) -> c_int {
    // SAFETY：fd 合法；arg 为有效引用，req 与 T 布局配对由调用面保证。
    unsafe { libc::ioctl(fd, req, arg as *const T as *const libc::c_void) }
}

/// ioctl 按整数值传参（如 I2C_SLAVE 从地址）。
pub(crate) fn rr3_ioctl_val(fd: c_int, req: libc::Ioctl, val: c_ulong) -> c_int {
    // SAFETY：fd 合法；req 与整数值参数域配对由调用面保证。
    unsafe { libc::ioctl(fd, req, val) }
}

/// 写 fd：返回实际写出字节数（短写由调用面判定）。
pub(crate) fn rr3_fd_write(fd: c_int, buf: &[u8]) -> isize {
    // SAFETY：fd 合法，buf 指针与长度配对。
    unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) }
}

/// 读 fd：返回实际读入字节数。
pub(crate) fn rr3_fd_read(fd: c_int, buf: &mut [u8]) -> isize {
    // SAFETY：fd 合法，buf 指针与长度配对。
    unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) }
}

/// 关闭独占持有的 fd（调用方保证只关一次）。
pub(crate) fn rr3_fd_close(fd: c_int) {
    // SAFETY：调用方转入 fd 所有权并保证只关闭一次。
    unsafe {
        libc::close(fd);
    }
}

/// 管道置非阻塞（失败即可，读循环仍按 deadline 收敛）。
pub(crate) fn rr3_fd_nonblock(fd: c_int) -> bool {
    // SAFETY：fd 合法；F_GETFL/F_SETFL 不带指针参数。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 {
            return false;
        }
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    }
}

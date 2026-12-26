// SPDX-License-Identifier: Apache-2.0
//! I2C 传输原语：定从地址（`I2C_SLAVE`）、写帧、读 2 字节寄存器。
//!
//! 只认 fd + 寄存器号，不认器件寄存器表与契约判据（那些留在父模块）。INA219
//! 原生寄存器读 = 写 1 字节寄存器号 + 读 2 字节（大端，与 `i2cget w` 的小端字
//! 不同，对拍先交换）。错误文案统一从 [`rr3_bad_text`] 出口（点名寄存器号 /
//! 帧长 / errno）；errno 在 fd 关闭前就地取出（close 可能改写 errno）。
//! 编译门随父模块：`target_os = "linux"`，无 feature。

use std::path::{Path, PathBuf};

use crate::{Rr3ErrText, Rr3HalError};

/// `I2C_SLAVE`（i2c-dev.h `_IO(0x07, 0x03)` = 0x0703）：设从地址。libc 0.2
/// 的 musl 面未导出 I2C 常量组（glibc/musl 差异），照 GPIO 批先例自定义
/// 硬编码——i2c-dev.h 定值不随内核版本漂移，单测钉死。
pub(crate) const I2C_SLAVE_IOCTL: u32 = 0x0703;

/// i2c-dev UAPI 设备名（`/dev/i2c-<bus>`，连字符不可省——漏掉会打开不存在的
/// `/dev/i2c1`，真机实测 OLED 换装首启即暴露本路径缺陷；INA219 同源同修）：
/// 电源与 OLED 两个后端的总线路径单点。
pub(crate) fn rr3_dev_path(dev_root: &Path, bus: u32) -> PathBuf {
    dev_root.join(format!("i2c-{bus}"))
}

/// 统一错误构造：点名文案直进 `InvalidParam`（ioctl/IO 面共用同一出口）。
pub(super) fn rr3_bad_text(msg: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(msg))
}

/// 定从地址（`I2C_SLAVE` ioctl）：失败点名总线路径与地址（errno 就地取出）。
pub(super) fn rr3_slave_set(
    fd: std::os::raw::c_int,
    bus_path: &Path,
    addr: u8,
) -> Result<(), Rr3HalError> {
    // SAFETY：fd 合法，I2C_SLAVE 是 i2c-dev.h 定值 ioctl（0x0703），参数
    // 为 7-bit 从地址。errno 在 File drop 前取出（close 可能改写 errno）。
    let ret = unsafe { libc::ioctl(fd, I2C_SLAVE_IOCTL as _, addr as u32) };
    if ret < 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let detail = std::io::Error::from_raw_os_error(errno);
        return Err(rr3_bad_text(&format!(
            "i2c {:?} 设从地址 {addr:#04x} 失败: {detail}（errno {errno}）",
            bus_path.display()
        )));
    }
    Ok(())
}

/// 16-bit 寄存器值的原生大端帧（寄存器号 + 高字节 + 低字节）。
pub(super) fn rr3_reg_frame(reg: u8, val: u16) -> [u8; 3] {
    [reg, (val >> 8) as u8, val as u8]
}

/// 写一帧（地址相位）：失败点名寄存器号、帧长与 errno。
pub(super) fn rr3_reg_send(fd: std::os::raw::c_int, frame: &[u8]) -> Result<(), Rr3HalError> {
    // SAFETY：fd 合法，缓冲区与长度配对
    let wr = unsafe { libc::write(fd, frame.as_ptr() as *const libc::c_void, frame.len()) };
    if wr != frame.len() as isize {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(rr3_bad_text(&format!(
            "i2c 写寄存器 {:#04x}（{}B 帧）失败（errno {errno}——地址无应答或 NACK）",
            frame[0],
            frame.len()
        )));
    }
    Ok(())
}

/// 写 16-bit 寄存器值（INA219 校准寄存器用：指针 + 2 字节原生大端）。
pub(super) fn rr3_reg_write_u16(
    fd: std::os::raw::c_int,
    reg: u8,
    val: u16,
) -> Result<(), Rr3HalError> {
    rr3_reg_send(fd, &rr3_reg_frame(reg, val))
}

/// 读 2 字节寄存器值：先写 1 字节寄存器号（地址相位）再读（原生大端）。
pub(super) fn rr3_reg_read(fd: std::os::raw::c_int, reg: u8) -> Result<[u8; 2], Rr3HalError> {
    rr3_reg_send(fd, &[reg])?;
    let mut buf = [0u8; 2];
    // SAFETY：fd 合法，缓冲区与长度配对
    let rd = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, 2) };
    if rd != 2 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(rr3_bad_text(&format!(
            "i2c 读寄存器 {reg:#04x} 失败（{rd}/2 字节，errno {errno}——地址无应答或 NACK）"
        )));
    }
    Ok(buf)
}

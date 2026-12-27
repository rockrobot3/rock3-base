// SPDX-License-Identifier: Apache-2.0
//! 属性面/设备面形制门（单 fd 形制门，与 [`crate::read`] 同族）：
//! - [`rr3_attr_write`]：既有属性文件直写单点（sysfs 类：export/period/duty_cycle/
//!   enable）。不建不截不重命名（sysfs 属性面不支持），`O_NOFOLLOW|O_NONBLOCK`
//!   单次 open + 同句柄 `fstat` 判普通文件 + `write_all`——符号链接拒跟随（防写穿
//!   链接目标）、FIFO 拒打开不阻塞（无读者写开即 ENXIO）。
//! - [`rr3_open_char`]：字符设备开口单点（I2C/串口类设备面）。`O_NOFOLLOW|
//!   O_NONBLOCK` 单次 open + 同句柄 `fstat` 判字符设备——普通文件/FIFO/目录拒。
//!
//! 住 rr-ipc 的理由与 [`crate::read`]/[`crate::persist`] 同一条：板侧固件与宿主
//! 工具分属独立工程，rr-ipc 是双方最低公共依赖层。

use std::format;
use std::fs::File;
use std::io::{Error, ErrorKind, Write};
use std::path::Path;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rr3_flags() -> i32 {
    crate::read::fl::NOFOLLOW | crate::read::fl::NONBLOCK
}

/// 既有属性文件直写单点（见模块头注）。
pub fn rr3_attr_write(path: &Path, body: &[u8]) -> Result<(), Error> {
    let mut opt = std::fs::OpenOptions::new();
    opt.write(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(rr3_flags());
    }
    let mut f = opt.open(path).map_err(|e| rr3_map_err(path, e, false))?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(rr3_bad_form(path, false));
    }
    f.write_all(body)
}

/// 字符设备开口单点（见模块头注）。
pub fn rr3_open_char(path: &Path) -> Result<File, Error> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rr3_flags())
            .open(path)
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let opened = {
        let _ = path;
        Err(Error::new(
            ErrorKind::Unsupported,
            "字符设备开口仅 linux/macos 支持",
        ))
    };
    let f = opened.map_err(|e| rr3_map_err(path, e, true))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if !f.metadata().is_ok_and(|m| m.file_type().is_char_device()) {
            return Err(rr3_bad_form(path, true));
        }
    }
    Ok(f)
}

/// ELOOP（符号链接拒开）折形制拒文案；其余错误原样交回调用方点名。
fn rr3_map_err(path: &Path, e: Error, ch: bool) -> Error {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if e.raw_os_error() == Some(crate::read::RR3_ELOOP) {
        return rr3_bad_form(path, ch);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = ch;
    e
}

fn rr3_bad_form(path: &Path, ch: bool) -> Error {
    let what = if ch {
        "不是字符设备或为符号链接（拒绝打开，防写穿链接/挂在非设备上）"
    } else {
        "不是普通文件或为符号链接（拒绝写入，防写穿链接目标/FIFO 阻塞）"
    };
    Error::new(
        ErrorKind::InvalidData,
        format!("{what}: {}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rr3-ipc-attr-{}-{tag}", std::process::id()))
    }

    /// 普通文件直写：写全量可读回（不截断，调用方按属性面语义整行覆盖）
    #[test]
    fn attr_write_regular_ok() {
        let p = tmp("ok.txt");
        std::fs::write(&p, b"").unwrap();
        rr3_attr_write(&p, b"1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "1\n");
        let _ = std::fs::remove_file(&p);
    }

    /// 符号链接拒写穿：目标内容不变，错误文案点名路径
    #[cfg(unix)]
    #[test]
    fn attr_write_link_rej() {
        let target = tmp("target.txt");
        let link = tmp("link.txt");
        std::fs::write(&target, b"keep").unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let e = rr3_attr_write(&link, b"x").expect_err("符号链接必须拒写");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(format!("{e}").contains("不是普通文件"), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_file(&target);
    }

    /// FIFO 写开不阻塞（无读者写开即 ENXIO，立即回错）
    #[cfg(unix)]
    #[test]
    fn attr_write_fifo_no_block() {
        let p = tmp("fifo");
        let _ = std::fs::remove_file(&p);
        let ok = std::process::Command::new("mkfifo")
            .arg(&p)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let t0 = std::time::Instant::now();
        assert!(rr3_attr_write(&p, b"1\n").is_err(), "FIFO 必须拒写");
        assert!(t0.elapsed() < std::time::Duration::from_secs(1), "不得阻塞");
        let _ = std::fs::remove_file(&p);
    }

    /// 字符设备开口：`/dev/null` 放行；普通文件与符号链接拒
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn open_char_form_gate() {
        assert!(
            rr3_open_char(Path::new("/dev/null")).is_ok(),
            "/dev/null 是字符设备"
        );
        let reg = tmp("reg.bin");
        std::fs::write(&reg, b"").unwrap();
        let e = rr3_open_char(&reg).expect_err("普通文件必须拒开");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        let link = tmp("null-link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        let e = rr3_open_char(&link).expect_err("符号链接必须拒开");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_file(&reg);
    }
}

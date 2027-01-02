// SPDX-License-Identifier: Apache-2.0
//! 带帽读取（批832）：配置文件/契约文本的读入口，与 [`crate::persist`] 的写序同址。
//!
//! 机制与策略分离：本模块只做"带帽读尽 + 上界判定 + UTF-8 解码"，上界由调用方
//! 给（各件语义不同：契约/装配单 1 MiB、引导配置 64 KiB……）。读面内存不得由文件
//! 体量决定——误指日志/镜像/超大坏档时，一律在整读前按坏档拒。
//!
//! 失败用 `std::io::Error` 承载：`NotFound` 原样保留（档案面据此折"无档案"是
//! 合法常态），读错/超界/非 UTF-8 统一 `InvalidData`——调用方按 kind 分流，
//! 不引入第二套错误类型。
//!
//! 住 rr-ipc 的理由与 [`crate::persist`] 同一条：rrd 与 rr3-ota-ctl 分属独立
//! workspace，rr-ipc 是双方最低公共依赖层。契约层 rr-registry 出边为 0（不反向
//! 依赖运行时 crate）且被 rrd 反向依赖，保留自身副本（见其 `read.rs` 头注）。

use std::format;
use std::fs::File;
use std::io::{Error, ErrorKind, Read};
use std::path::Path;
use std::string::String;
use std::vec::Vec;

/// 装配 / 契约面文本的通用上界（1 MiB，与模块侧 `rr3mod::RR3_BOOT_FILE_MAX`
/// 同口径）：这些文件是 KB 级，超界即误指或坏档。
pub const RR3_TEXT_FILE_MAX: u64 = 1024 * 1024;

/// 带帽读尽（最多 `max` 字节）并解码 UTF-8。
pub fn rr3_text_read(path: &Path, max: u64) -> Result<String, Error> {
    let bytes = rr3_bytes_read(path, max)?;
    String::from_utf8(bytes)
        .map_err(|e| Error::new(ErrorKind::InvalidData, format!("非 UTF-8: {e}")))
}

/// 带帽读尽字节（摘要/比对面用）：读取量由 `max` 决定，不由文件体量。
pub fn rr3_bytes_read(path: &Path, max: u64) -> Result<Vec<u8>, Error> {
    let bytes = rr3_head_read(path, max)?;
    rr3_text_cap(&bytes, max)?;
    Ok(bytes)
}

/// 读至多 `max + 1` 字节的基元（批835）：多读的 1 字节交给调用方判"是否还有
/// 余量"——[`rr3_bytes_read`] 据此判超界拒档，证据头块据此判截断。本函数不判
/// 超界、不折错误，读取量由 `max` 封顶。
pub fn rr3_head_read(path: &Path, max: u64) -> Result<Vec<u8>, Error> {
    let f = rr3_open_regular(path)?;
    let mut bytes = Vec::new();
    f.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Linux fcntl 旗标值随架构分叉（arm/arm64 沿用旧值 0o100000，x86/riscv 走
/// asm-generic 值 0o400000），`O_NONBLOCK` 两族同值 0o4000，`ELOOP` 恒 40；
/// macOS（Darwin）`O_NOFOLLOW=0x100`、`O_NONBLOCK=0x4`、`ELOOP=62`（与 libc 的
/// apple 定义一致）。rr-ipc 是零依赖 no_std 公共层不引 libc，故按平台列值；
/// 其余平台保留 `symlink_metadata` 形制门（`RR3_ELOOP = -1` 永不命中）。
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod fl {
    #[cfg(target_os = "linux")]
    #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
    pub const NOFOLLOW: i32 = 0o100000;
    #[cfg(target_os = "linux")]
    #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
    pub const NOFOLLOW: i32 = 0o400000;
    #[cfg(target_os = "linux")]
    pub const NONBLOCK: i32 = 0o4000;
    #[cfg(target_os = "macos")]
    pub const NOFOLLOW: i32 = 0x0100;
    #[cfg(target_os = "macos")]
    pub const NONBLOCK: i32 = 0x0004;
}

#[cfg(target_os = "linux")]
pub(crate) const RR3_ELOOP: i32 = 40;
#[cfg(target_os = "macos")]
pub(crate) const RR3_ELOOP: i32 = 62;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) const RR3_ELOOP: i32 = -1;

/// 只接受普通文件（单 fd 形制门，读面公共入口）：Linux/macOS 侧
/// `O_NOFOLLOW|O_NONBLOCK` 单次 open（符号链接 open 即 ELOOP、FIFO 不阻塞），
/// 随后用同一句柄 `fstat` 判普通文件——形制校验与读取共用一个 fd，无「先
/// symlink_metadata 再按路径 open」的 TOCTOU 窗（条目1114 同族）；其余平台保留
/// `symlink_metadata` 形制门。调用方拿同一句柄做带帽读/自有文案包装（如 rr3mod
/// 启动文本读面、rr3-flash 清单/制品读面），不二次开路径。
pub fn rr3_open_regular(path: &Path) -> Result<File, Error> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(fl::NOFOLLOW | fl::NONBLOCK)
            .open(path)
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let opened = std::fs::symlink_metadata(path).and_then(|meta| {
        meta.is_file()
            .then_some(())
            .ok_or_else(|| rr3_not_file(path))
            .and_then(|()| File::open(path))
    });
    let f = opened.map_err(|e| {
        if e.raw_os_error() == Some(RR3_ELOOP) {
            rr3_not_file(path)
        } else {
            e
        }
    })?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(rr3_not_file(path));
    }
    Ok(f)
}

/// 路径形制检查结果（不跟随符号链接）：缺省/真目录/符号链接/其他形制。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3DirKind {
    Missing,
    Dir,
    Symlink,
    Other,
}

/// 目录形制检查（symlink_metadata 单次判形，不跟符号链接）：rrd 轴档案目录与
/// 面板 secrets 目录共用同一判据，防跟链写到他处。
pub fn rr3_dir_kind(dir: &Path) -> Rr3DirKind {
    let Ok(md) = std::fs::symlink_metadata(dir) else {
        return Rr3DirKind::Missing;
    };
    let ft = md.file_type();
    if ft.is_symlink() {
        return Rr3DirKind::Symlink;
    }
    if ft.is_dir() {
        return Rr3DirKind::Dir;
    }
    Rr3DirKind::Other
}

/// 形制拒的统一错误（InvalidData，点名路径）。
fn rr3_not_file(path: &Path) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!(
            "不是普通文件或为符号链接（拒绝打开，防读穿/FIFO/设备阻塞或无限流）: {}",
            path.display()
        ),
    )
}

/// 受保护只读文件属主/权限判据的拒绝原因（调用侧自渲染文案）。
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3RootMetaDeny {
    /// 非 root 属主（携带实际 uid）
    NotRoot(u32),
    /// 组/其他可写（携带实际权限低 9 位）
    Writable(u32),
}

/// 受保护只读文件判据（根属主 + 组/其他不可写）：cmdline 来源校验与 OTA
/// 受控公钥校验共用同一份判据，仅拒因文案由各调用面渲染。
#[cfg(unix)]
pub fn rr3_root_ro_meta(md: &std::fs::Metadata, require_root: bool) -> Result<(), Rr3RootMetaDeny> {
    use std::os::unix::fs::MetadataExt;
    if require_root && md.uid() != 0 {
        return Err(Rr3RootMetaDeny::NotRoot(md.uid()));
    }
    if md.mode() & 0o022 != 0 {
        return Err(Rr3RootMetaDeny::Writable(md.mode() & 0o777));
    }
    Ok(())
}

/// 超界即坏档：不整读、不截断，点名上界供运维直接对照。
fn rr3_text_cap(bytes: &[u8], max: u64) -> Result<(), Error> {
    (bytes.len() as u64 <= max).then_some(()).ok_or_else(|| {
        Error::new(
            ErrorKind::InvalidData,
            format!("过大（> 上限 {max} 字节，按坏档拒读）"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    fn tmp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rr3-ipc-read-{}-{tag}", std::process::id()))
    }

    /// 正读 + 恰好压线合法（`max` 字节不多不少）
    #[test]
    fn read_exact_max_ok() {
        let p = tmp("exact.toml");
        std::fs::write(&p, b"12345678").unwrap();
        assert_eq!(rr3_text_read(&p, 8).unwrap(), "12345678");
        assert_eq!(rr3_text_read(&p, 100).unwrap(), "12345678");
        let _ = std::fs::remove_file(&p);
    }

    /// 缺失保留 `NotFound`（调用方据此折"无档案"，不当作坏档）
    #[test]
    fn read_missing_kind() {
        let e = rr3_text_read(&tmp("absent.toml"), 8).expect_err("缺失应为 NotFound");
        assert_eq!(e.kind(), ErrorKind::NotFound, "{e:?}");
    }

    /// 多 1 字节即超界，按 `InvalidData` 拒且文案点名上界（不整读）
    #[test]
    fn read_oversize_rej() {
        let p = tmp("big.toml");
        std::fs::write(&p, b"123456789").unwrap();
        let e = rr3_text_read(&p, 8).expect_err("超界必须拒");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(format!("{e}").contains("过大（> 上限 8 字节"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    /// 基元只封顶不判超界：多 1 字节照读（超界/截断判定归调用方）
    #[test]
    fn head_read_keeps_extra() {
        let p = tmp("head.toml");
        std::fs::write(&p, b"123456789").unwrap();
        assert_eq!(rr3_head_read(&p, 8).unwrap().len(), 9);
        let _ = std::fs::remove_file(&p);
    }

    /// 非 UTF-8 同样归坏档，文案可区分"编码坏"与"读不到"
    #[test]
    fn read_not_utf8_rej() {
        let p = tmp("bad.toml");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        let e = rr3_text_read(&p, 8).expect_err("非 UTF-8 必须拒");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(format!("{e}").contains("非 UTF-8"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    /// 非普通文件（FIFO）不得进入 open：open 会永久阻塞配置/契约读面。
    #[cfg(unix)]
    #[test]
    fn head_read_rejects_fifo() {
        let p = tmp("fifo.toml");
        let _ = std::fs::remove_file(&p);
        let ok = std::process::Command::new("mkfifo")
            .arg(&p)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let path = p.clone();
        std::thread::spawn(move || {
            let _ = tx.send(rr3_text_read(&path, 8));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("FIFO 不得阻塞带帽读");
        let e = got.expect_err("FIFO 必须拒读");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(format!("{e}").contains("不是普通文件"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    /// 符号链接（指向普通文件）不得读穿：形制门按非普通文件拒并点名。
    #[cfg(unix)]
    #[test]
    fn link_rejected() {
        let target = tmp("link-target.toml");
        let link = tmp("link.toml");
        std::fs::write(&target, b"ok").unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let e = rr3_text_read(&link, 8).expect_err("符号链接必须拒读");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(format!("{e}").contains("不是普通文件"), "{e}");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_file(&target);
    }
}

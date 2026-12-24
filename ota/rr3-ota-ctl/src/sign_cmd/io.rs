// SPDX-License-Identifier: Apache-2.0
//! 签名子命令的文件读写面：私钥种子/权限、上界读取与原子落盘。
//!
//! 机制单点：私钥形制真值在 `rr-ota::sign`，原子写序在 `rr_ipc::persist`
//! （同目录 tmp → fsync → rename → 父目录 fsync）；本文件只做"带判据的读写"。
//!
//! 拆分动因：`sign_cmd.rs` 485 行，读写助手与子命令编排分属两簇。

use std::path::Path;
use std::process::ExitCode;

use rr_ota::sign;

/// 私钥文件：32 字节种子的 64 位十六进制，unix 上必须 0600。打开即核形制：
/// `O_NOFOLLOW|O_NONBLOCK` 单次 open（符号链接 open 即 ELOOP、FIFO 不阻塞）＋
/// 同句柄 `fstat` 核普通文件与 0600 权限——形制校验与读取共用一个 fd，无
/// 「先 symlink_metadata 再按路径 open」的 TOCTOU 窗（条目1110 同族）。
pub(super) fn rr3_read_seed(path: &Path) -> Result<[u8; 32], (String, ExitCode)> {
    use std::io::Read;
    let mut f = rr3_key_open(path)?;
    let mut buf = Vec::new();
    f.by_ref()
        .take(RR3_TEXT_FILE_MAX.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| {
            (
                format!("读私钥 {} 失败：{e}", path.display()),
                ExitCode::from(1),
            )
        })?;
    if buf.len() as u64 > RR3_TEXT_FILE_MAX {
        return Err((
            format!(
                "读私钥 {} 失败：过大（> 上限 {RR3_TEXT_FILE_MAX} 字节，按坏档拒读）",
                path.display()
            ),
            ExitCode::from(1),
        ));
    }
    let text = String::from_utf8(buf)
        .map(|s| s.trim().to_string())
        .map_err(|e| (format!("私钥 不是 UTF-8：{e}"), ExitCode::from(1)))?;
    sign::rr3_seed_parse(&text).map_err(|e| {
        (
            format!("拒绝私钥 {}：{e}", path.display()),
            ExitCode::from(1),
        )
    })
}

#[cfg(unix)]
pub(super) fn rr3_key_open(path: &Path) -> Result<std::fs::File, (String, ExitCode)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            (
                format!(
                    "读私钥权限 {} 失败：{e}（不是普通文件或为符号链接均拒，权限门只认 0600 普通文件）",
                    path.display()
                ),
                ExitCode::from(1),
            )
        })?;
    let Ok(md) = f.metadata() else {
        return Err((
            format!("读私钥权限 {} 失败：元数据不可读", path.display()),
            ExitCode::from(1),
        ));
    };
    if !md.file_type().is_file() {
        return Err((
            format!(
                "拒绝私钥 {}：不是普通文件或为符号链接（权限门只认 0600 普通文件）",
                path.display()
            ),
            ExitCode::from(1),
        ));
    }
    let mode = md.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err((
            format!(
                "拒绝私钥 {}：权限 {mode:o} 过宽（必须 0600，组/其他不可读写）",
                path.display()
            ),
            ExitCode::from(1),
        ));
    }
    Ok(f)
}

#[cfg(not(unix))]
pub(super) fn rr3_key_open(path: &Path) -> Result<std::fs::File, (String, ExitCode)> {
    std::fs::File::open(path).map_err(|e| {
        (
            format!("读私钥权限 {} 失败：{e}", path.display()),
            ExitCode::from(1),
        )
    })
}

/// 文本小文件上界：种子 64 字节、公钥 64 字节、签名 128 字节，4096 足够且防 OOM。
const RR3_TEXT_FILE_MAX: u64 = 4096;

pub(super) fn rr3_read_trimmed(path: &Path, what: &str) -> Result<String, (String, ExitCode)> {
    let bytes = rr3_read_capped(path, what, RR3_TEXT_FILE_MAX)?;
    String::from_utf8(bytes)
        .map(|s| s.trim().to_string())
        .map_err(|e| (format!("{what} 不是 UTF-8：{e}"), ExitCode::from(1)))
}

pub(super) fn rr3_read_bytes(path: &Path, what: &str) -> Result<Vec<u8>, (String, ExitCode)> {
    rr3_read_capped(path, what, sign::RR3_OTA_MANIFEST_MAX as u64)
}

/// 签名面读入口：上界与失败文案按签名面口径包一层（机制在 `rr_ipc::read`）。
pub(super) fn rr3_read_capped(
    path: &Path,
    what: &str,
    max: u64,
) -> Result<Vec<u8>, (String, ExitCode)> {
    rr_ipc::read::rr3_bytes_read(path, max).map_err(|e| {
        (
            format!("读{what} {} 失败：{e}", path.display()),
            ExitCode::from(1),
        )
    })
}

/// 同目录临时件 + 原子换名（复用 rr-ipc 的单一写序：独占建 → fsync → rename
/// → 父目录 fsync）。失败清临时件，不留半成品。
pub(super) fn rr3_write_atomic(path: &Path, bytes: &[u8]) -> Result<(), (String, ExitCode)> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("out");
    let tmp = parent.join(format!(".{name}.{}.rr3-tmp", std::process::id()));
    rr_ipc::persist::rr3_atomic_store(path, &tmp, bytes).map_err(|e| (e, ExitCode::from(1)))
}

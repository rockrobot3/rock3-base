// SPDX-License-Identifier: Apache-2.0
//! 镜像摘要核对：字节数与 SHA-256 必须同时等于 manifest 声明值。

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::hex::rr3_hex_encode;
use super::Rr3OtaManifest;

/// 校验镜像：字节数与 SHA-256 必须同时等于 manifest 声明值。
pub fn rr3_image_check(path: &Path, m: &Rr3OtaManifest<'_>) -> Result<(), String> {
    let (got, total) = rr3_image_scan(path, Some(m.bytes))?;
    if total != m.bytes {
        return Err(format!("镜像字节数不符（声明 {}，实得 {total}）", m.bytes));
    }
    if got != m.sha256 {
        return Err(format!(
            "镜像 SHA-256 不符（声明 {}，实得 {}）",
            rr3_hex_encode(&m.sha256),
            rr3_hex_encode(&got)
        ));
    }
    Ok(())
}

/// 计算镜像摘要与字节数（manifest 生成面用）。
pub fn rr3_image_digest(path: &Path) -> Result<([u8; 32], u64), String> {
    rr3_image_scan(path, None)
}

/// 单次流式扫描：`cap` 存在时超限即停，避免坏包把磁盘读穿。
/// 分块读镜像喂 sha256，边读边核声明字节数；返回（摘要，总字节数）。
fn sha_file_chunks(
    path: &Path,
    file: &mut std::fs::File,
    cap: Option<u64>,
) -> Result<([u8; 32], u64), String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读镜像 {path:?} 失败: {e}"))?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| "镜像字节数溢出".to_string())?;
        if let Some(cap) = cap {
            if total > cap {
                return Err(format!("镜像字节数不符（{path:?} 已超过声明值 {cap}）"));
            }
        }
        hasher.update(&buf[..n]);
    }
    Ok((hasher.finalize().into(), total))
}

/// 打开镜像并核形制：unix 侧 `O_NOFOLLOW|O_NONBLOCK` 单次 open（符号链接 open
/// 即 ELOOP、FIFO 不阻塞），随后用同一句柄 `fstat` 判普通文件——形制校验与读取
/// 共用一个 fd，无「先 symlink_metadata 再按路径 open」的 TOCTOU 窗（条目1106
/// 同族；镜像摘要核对面被换链即读穿/验签对象漂移）。
fn rr3_image_scan(path: &Path, cap: Option<u64>) -> Result<([u8; 32], u64), String> {
    #[cfg(unix)]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    };
    #[cfg(not(unix))]
    let opened = std::fs::File::open(path);
    let mut file = opened.map_err(|e| {
        format!("打开镜像 {path:?} 失败: {e}（不是普通文件或为符号链接均拒，防读穿/FIFO/设备阻塞）")
    })?;
    let md = file
        .metadata()
        .map_err(|e| format!("打开镜像 {path:?} 失败: {e}"))?;
    if !md.is_file() {
        return Err(format!(
            "镜像 {path:?} 不是普通文件或为符号链接（拒绝打开，防读穿/FIFO/设备阻塞）"
        ));
    }
    sha_file_chunks(path, &mut file, cap)
}

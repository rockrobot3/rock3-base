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

fn rr3_image_scan(path: &Path, cap: Option<u64>) -> Result<([u8; 32], u64), String> {
    let md = std::fs::symlink_metadata(path).map_err(|e| format!("打开镜像 {path:?} 失败: {e}"))?;
    if !md.is_file() {
        return Err(format!(
            "镜像 {path:?} 不是普通文件或为符号链接（拒绝打开，防读穿/FIFO/设备阻塞）"
        ));
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("打开镜像 {path:?} 失败: {e}"))?;
    sha_file_chunks(path, &mut file, cap)
}

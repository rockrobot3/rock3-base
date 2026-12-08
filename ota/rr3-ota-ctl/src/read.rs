// SPDX-License-Identifier: Apache-2.0
//! 带帽读入口（批827）：密钥/签名/引导配置/env 配置共用同一读取机制。
//!
//! 本 crate 只做读文件与调用 rr-ota 判定；读取量必须由调用方给的上界决定，
//! 不由文件体量决定（误指大文件时在整读前按坏档拒）。格式化与退出码归调用方。

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// 引导配置/env 配置的上界（64 KiB）：两者都是行级短文本，超界即误指或坏档。
pub(crate) const RR3_CFG_FILE_MAX: u64 = 64 * 1024;

/// 带帽读尽字节（`take(max+1)` 多读 1 字节判超界，读取量由同一次读取保证）。
pub(crate) fn rr3_read_capped(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.by_ref()
        .take(max.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max {
        return Err(format!("过大（> 上限 {max} 字节）"));
    }
    Ok(buf)
}

/// 带帽读文本（UTF-8）；读错/超界/非 UTF-8 都带因，路径前缀由调用方拼。
pub(crate) fn rr3_read_text(path: &Path, max: u64) -> Result<String, String> {
    let bytes = rr3_read_capped(path, max)?;
    String::from_utf8(bytes).map_err(|e| format!("非 UTF-8: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rr3-ota-read-{}-{tag}", std::process::id()))
    }

    /// 恰好压线合法；多 1 字节按坏档拒
    #[test]
    fn exact_and_oversize() {
        let p = tmp("cap");
        std::fs::write(&p, b"12345678").unwrap();
        assert_eq!(rr3_read_text(&p, 8).unwrap(), "12345678");
        let e = rr3_read_text(&p, 7).expect_err("超界必须拒");
        assert!(e.contains("过大"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    /// 非 UTF-8 单列，不折成空文本
    #[test]
    fn non_utf8_rej() {
        let p = tmp("utf8");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        let e = rr3_read_text(&p, 8).expect_err("非 UTF-8 必须拒");
        assert!(e.contains("非 UTF-8"), "{e}");
        let _ = std::fs::remove_file(&p);
    }
}

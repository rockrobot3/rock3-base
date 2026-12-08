// SPDX-License-Identifier: Apache-2.0
//! 契约文本带帽读取（批822）：atom manifest / 格位册 / 主题契约等 KB 级文本。
//!
//! 本 crate 只服务工具面（mkmodule 回灌、CI 校验器），但仍守同一条读面纪律：
//! 读错/超界/非 UTF-8 在整读前按坏档拒，路径前缀由调用方按各自文案拼装。
//! 上界与 rrd `RR3_TEXT_FILE_MAX`、模块侧 `RR3_BOOT_FILE_MAX` 同口径。
//!
//! 为什么保留自身副本（批832）：契约层出边为 0（不反向依赖运行时 crate），而
//! rrd 反向依赖本 crate——并到 `rr_ipc::read` 会给本 crate 新增一条出边。机制、
//! 文案与上界口径与之一致，两份同由 `read_face` 门（⑨-aa）扫面。

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// 契约文本通用上界（1 MiB）：这些文件是 KB 级，超界即误指或坏档。
pub(crate) const RR3_TEXT_FILE_MAX: u64 = 1024 * 1024;

/// 带帽读尽（最多 `max` 字节）并解码 UTF-8；失败因不含路径前缀。
pub(crate) fn rr3_text_read(path: &Path, max: u64) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("过大（> 上限 {max} 字节，按坏档拒读）"));
    }
    String::from_utf8(bytes).map_err(|e| format!("非 UTF-8: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rr3-reg-read-{}-{tag}.toml", std::process::id()))
    }

    /// 恰好压线合法；多 1 字节即按坏档拒并点名上界
    #[test]
    fn exact_max_and_oversize() {
        let p = tmp("cap");
        std::fs::write(&p, b"12345678").unwrap();
        assert_eq!(rr3_text_read(&p, 8).unwrap(), "12345678");
        let e = rr3_text_read(&p, 7).expect_err("超界必须拒");
        assert!(e.contains("过大（> 上限 7 字节"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    /// 读不到带 OS 因（调用方补路径前缀），不折成空文本
    #[test]
    fn missing_named() {
        let e = rr3_text_read(&tmp("absent"), 8).expect_err("缺失必须报错");
        assert!(!e.is_empty(), "读失败必须带因");
    }
}

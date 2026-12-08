// SPDX-License-Identifier: Apache-2.0
//! 配置文本带帽读取（批816）：装配单 / 契约册 / 档案等 KB 级文本的读入口。
//!
//! 机制与策略分离：本模块只做"带帽读尽 + UTF-8 解码 + 失败分类"，上界由调用方
//! 给（各件语义不同：模块 manifest 1 MiB、计数档 256 KiB……）。读面内存不得由
//! 文件体量决定——误指日志/镜像/超大坏档时，一律在整读前按坏档拒。
//!
//! 失败用 `std::io::Error` 承载：`NotFound` 原样保留（档案面据此折"无档案"是
//! 合法常态），读错/超界/非 UTF-8 统一 `InvalidData`——调用方按 kind 分流，
//! 不引入第二套错误类型。

use std::fs::File;
use std::io::{Error, ErrorKind, Read};
use std::path::Path;

/// 装配 / 契约面文本的通用上界（1 MiB，与模块侧 `rr3mod::RR3_BOOT_FILE_MAX`
/// 同口径）：这些文件是 KB 级，超界即误指或坏档。
pub const RR3_TEXT_FILE_MAX: u64 = 1024 * 1024;

/// 带帽读尽（最多 `max` 字节）并解码 UTF-8（包内 bin 亦经本入口，不另写一份）。
pub fn rr3_text_read(path: &Path, max: u64) -> Result<String, Error> {
    let bytes = rr3_bytes_read(path, max)?;
    String::from_utf8(bytes)
        .map_err(|e| Error::new(ErrorKind::InvalidData, format!("非 UTF-8: {e}")))
}

/// 带帽读尽字节（摘要/比对面用；批824）：读取量由 `max` 决定，不由文件体量。
pub fn rr3_bytes_read(path: &Path, max: u64) -> Result<Vec<u8>, Error> {
    let f = File::open(path)?;
    let mut bytes = Vec::new();
    f.take(max + 1).read_to_end(&mut bytes)?;
    rr3_text_cap(&bytes, max)?;
    Ok(bytes)
}

/// 超界即坏档：不整读、不截断，点名上界供运维直接对照。
fn rr3_text_cap(bytes: &[u8], max: u64) -> Result<(), Error> {
    if bytes.len() as u64 > max {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("过大（> 上限 {max} 字节，按坏档拒读）"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        crate::test_fixtures::tmpdir_ns("rrd-read-", tag)
    }

    /// 正读 + 恰好压线合法（`max` 字节不多不少）
    #[test]
    fn read_exact_max_ok() {
        let dir = tmpdir("exact");
        let p = dir.join("ok.toml");
        std::fs::write(&p, b"12345678").unwrap();
        assert_eq!(rr3_text_read(&p, 8).unwrap(), "12345678");
        assert_eq!(rr3_text_read(&p, 100).unwrap(), "12345678");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缺失保留 `NotFound`（调用方据此折"无档案"，不当作坏档）
    #[test]
    fn read_missing_kind() {
        let dir = tmpdir("miss");
        let e = rr3_text_read(&dir.join("absent.toml"), 8).expect_err("缺失应为 NotFound");
        assert_eq!(e.kind(), ErrorKind::NotFound, "{e:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 多 1 字节即超界，按 `InvalidData` 拒且文案点名上界（不整读）
    #[test]
    fn read_oversize_rej() {
        let dir = tmpdir("big");
        let p = dir.join("big.toml");
        std::fs::write(&p, b"123456789").unwrap();
        let e = rr3_text_read(&p, 8).expect_err("超界必须拒");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(e.to_string().contains("过大（> 上限 8 字节"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 非 UTF-8 同样归坏档，文案可区分"编码坏"与"读不到"
    #[test]
    fn read_not_utf8_rej() {
        let dir = tmpdir("utf8");
        let p = dir.join("bad.toml");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        let e = rr3_text_read(&p, 8).expect_err("非 UTF-8 必须拒");
        assert_eq!(e.kind(), ErrorKind::InvalidData, "{e:?}");
        assert!(e.to_string().contains("非 UTF-8"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

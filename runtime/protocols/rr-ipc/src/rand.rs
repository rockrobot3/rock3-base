// SPDX-License-Identifier: Apache-2.0
//! 系统熵随机十六进制串（全仓唯一实现）：令牌/会话 id/CSRF/确认挑战共用。
//!
//! 随机源固定 `/dev/urandom`，读错即 `Err` 不降级到弱随机；输出小写 hex（n 字节
//! → 2n 字符）。住 rr-ipc 的理由与 [`crate::persist`] 同一条：rr3-ctl 与
//! rr3-interact 分属独立 workspace，rr-ipc 是双方最低公共依赖层；安全敏感面
//! 出现第二份随机串实现即视为缺陷（两份口径漂移就是真漏洞）。

use std::format;
use std::fs::File;
use std::io::Read;
use std::string::String;

const RR3_HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

fn rr3_urandom() -> Result<File, String> {
    File::open("/dev/urandom").map_err(|e| format!("打开 /dev/urandom 失败: {e}"))
}

fn rr3_read_exact(f: &mut File, buf: &mut [u8]) -> Result<(), String> {
    f.read_exact(buf)
        .map_err(|e| format!("读取 /dev/urandom 失败: {e}"))
}

/// 取 `n` 字节系统熵并编码为小写 hex 串（长度恰为 `2n`）。打开/读取失败均回
/// `Err` 并点名 `/dev/urandom`，调用方按自身错误通道上抛，不静默换随机源。
pub fn rr3_rand_hex(n: usize) -> Result<String, String> {
    let mut buf = alloc::vec![0u8; n];
    let mut f = rr3_urandom()?;
    rr3_read_exact(&mut f, &mut buf)?;
    let mut out = String::with_capacity(n * 2);
    for b in buf {
        out.push(RR3_HEX_DIGITS[(b >> 4) as usize] as char);
        out.push(RR3_HEX_DIGITS[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

/// 取 `n` 位十进制随机数字串（含前导 0）。字节拒绝采样去掉 250..=255 偏移，
/// 每字节映射一位，无模偏；失败与 [`rr3_rand_hex`] 同口径。
pub fn rr3_rand_digits(n: usize) -> Result<String, String> {
    let mut f = rr3_urandom()?;
    let mut out = String::with_capacity(n);
    let mut buf = [0u8; 64];
    while out.len() < n {
        rr3_read_exact(&mut f, &mut buf)?;
        for b in buf {
            if b < 250 && out.len() < n {
                out.push((b'0' + (b % 10)) as char);
            }
        }
    }
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// 长度恰为 2n、字符集限定小写 hex，且两次取值不相同。
    #[test]
    fn rand_hex_shape() {
        let a = rr3_rand_hex(32).expect("取熵");
        let b = rr3_rand_hex(32).expect("再取熵");
        assert_eq!(a.len(), 64, "32 字节应为 64 字符");
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "非小写 hex: {a}"
        );
        assert_ne!(a, b, "两次独立取值不得相同");
        assert_eq!(rr3_rand_hex(0).expect("零字节").len(), 0);
    }

    /// 十进制数字串长度恰为 n、全 ASCII 数字，且 n=6 的两次取值不相同。
    #[test]
    fn rand_digits_shape() {
        let a = rr3_rand_digits(6).expect("取熵");
        let b = rr3_rand_digits(6).expect("再取熵");
        assert_eq!(a.len(), 6);
        assert!(a.bytes().all(|c| c.is_ascii_digit()), "非数字串: {a}");
        assert_ne!(a, b, "两次独立 6 位取值不得相同");
        assert_eq!(rr3_rand_digits(0).expect("零位").len(), 0);
        assert_eq!(rr3_rand_digits(131).expect("跨块").len(), 131);
    }
}

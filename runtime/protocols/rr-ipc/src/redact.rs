// SPDX-License-Identifier: Apache-2.0
//! 敏感信息脱敏单一真值：日志出口与诊断包共用，避免两处规则漂移。
//!
//! 规则：`sk-` 后接 ≥6 位密钥字符（字母数字/`_`/`-`）整段遮蔽；`token`/`password`/
//! `secret`/`api_key` 后紧跟 `=` 或 `:` 的值遮蔽（含 JSON 引号形态）；已脱敏值与
//! 短串幂等不误伤。

use alloc::string::{String, ToString};
use alloc::vec::Vec;

const RR3_REDACT_KEYS: [&str; 4] = ["token", "password", "secret", "api_key"];
const RR3_REDACT_KEY_BYTES: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

fn rr3_redact_tok(tok: &str) -> String {
    let lower = tok.to_ascii_lowercase();
    for k in RR3_REDACT_KEYS {
        let Some(pos) = lower.find(k) else {
            continue;
        };
        let after = &tok[pos + k.len()..];
        let trimmed = after.strip_prefix('"').unwrap_or(after);
        let Some(rest) = trimmed
            .strip_prefix('=')
            .or_else(|| trimmed.strip_prefix(':'))
        else {
            continue;
        };
        let sep_end = tok.len() - rest.len();
        let mut out = String::from(&tok[..sep_end]);
        out.push_str("***");
        return out;
    }
    tok.to_string()
}

fn rr3_redact_sk(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(pos) = rest.find("sk-") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 3..];
        let n = tail
            .bytes()
            .take_while(|b| RR3_REDACT_KEY_BYTES.contains(b))
            .count();
        let (keep, cut) = if n < 6 { ("sk-", 0) } else { ("sk-***", n) };
        out.push_str(keep);
        rest = &tail[cut..];
    }
    out.push_str(rest);
    out
}

/// 对一行日志/文本做密钥脱敏（幂等）。
pub fn rr3_redact_secrets(msg: &str) -> String {
    let masked = rr3_redact_sk(msg);
    masked
        .split(' ')
        .map(rr3_redact_tok)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_secrets() {
        assert_eq!(
            rr3_redact_secrets("key sk-abcdef123456 done"),
            "key sk-*** done"
        );
        assert_eq!(
            rr3_redact_secrets("token=abc password:xyz"),
            "token=*** password:***"
        );
        assert_eq!(
            rr3_redact_secrets("\"secret\":\"v1\" ok"),
            "\"secret\":*** ok"
        );
        assert_eq!(
            rr3_redact_secrets("sk-short token=***"),
            "sk-short token=***",
            "短串与已脱敏值幂等"
        );
    }
}

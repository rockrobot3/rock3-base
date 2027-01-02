// SPDX-License-Identifier: Apache-2.0
//! 敏感信息脱敏单一真值：日志出口与诊断包共用，避免两处规则漂移。
//!
//! 规则：`sk-` 后接 ≥6 位密钥字符（字母数字/`_`/`-`）整段遮蔽；`token`/`password`/
//! `secret`/`api_key` 后接 `=` 或 `:`（两侧可有空白）的值遮蔽（含 JSON 引号形态）；
//! 已脱敏值与短串幂等不误伤。

use alloc::string::String;

const RR3_REDACT_KEYS: [&str; 4] = ["token", "password", "secret", "api_key"];
const RR3_REDACT_KEY_BYTES: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

const RR3_REDACT_STOP: &[u8] = b",}]&;\"' \t\r\n";

/// 键后分隔符（`=`/`:`，两侧可带空白，键值可带引号）→ 值起点（带引号时含开引号）；
/// 非键值形 None。
fn rr3_redact_sep(tok: &str, p: usize) -> Option<(usize, bool)> {
    let tail = tok[p..].strip_prefix('"').unwrap_or(&tok[p..]);
    let tail = tail.trim_start_matches([' ', '\t']);
    let tail = tail.strip_prefix(['=', ':'])?;
    let tail = tail.trim_start_matches([' ', '\t']);
    Some((tok.len() - tail.len(), tail.starts_with('"')))
}

/// 值尾（不含）：带引号到闭引号后（认 `\"`/`\\` 转义，值内含转义引号不得提前收尾漏遮）；
/// 裸值到分隔字节或 token 尾。
fn rr3_redact_vend(tok: &str, start: usize, quoted: bool) -> usize {
    let b = tok.as_bytes();
    let body = start + usize::from(quoted);
    if quoted {
        return rr3_quote_end(b, body);
    }
    b[body..]
        .iter()
        .position(|c| RR3_REDACT_STOP.contains(c))
        .map_or(b.len(), |n| body + n)
}

/// 带引号值的闭引号之后：`\` 转义下一字节，未闭合则到 token 尾。
fn rr3_quote_end(b: &[u8], body: usize) -> usize {
    let mut esc = false;
    for (i, &c) in b[body..].iter().enumerate() {
        if esc {
            esc = false;
        } else if c == b'\\' {
            esc = true;
        } else if c == b'"' {
            return body + i + 1;
        }
    }
    b.len()
}

fn rr3_redact_tok(tok: &str) -> String {
    let lower = tok.to_ascii_lowercase();
    let mut out = String::with_capacity(tok.len());
    let mut i = 0;
    while i < tok.len() {
        let hit = RR3_REDACT_KEYS
            .iter()
            .filter_map(|k| lower[i..].find(k).map(|p| (i + p, k.len())))
            .min_by_key(|(p, _)| *p);
        let Some((pos, klen)) = hit else {
            break;
        };
        let Some((vstart, quoted)) = rr3_redact_sep(tok, pos + klen) else {
            out.push_str(&tok[i..pos + klen]);
            i = pos + klen;
            continue;
        };
        let vend = rr3_redact_vend(tok, vstart, quoted);
        out.push_str(&tok[i..vstart]);
        out.push_str("***");
        i = vend;
    }
    out.push_str(&tok[i..]);
    out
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
    rr3_redact_tok(&rr3_redact_sk(msg))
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

    /// 值后同行内容必须保留（旧实现把值起整段吞掉，JSON 尾字段与 `&` 后字段全丢）。
    #[test]
    fn redact_keeps_trailing() {
        assert_eq!(
            rr3_redact_secrets("{\"token\":\"abc\",\"ok\":true}"),
            "{\"token\":***,\"ok\":true}"
        );
        assert_eq!(
            rr3_redact_secrets("token=a&password=b"),
            "token=***&password=***"
        );
        assert_eq!(
            rr3_redact_secrets("{\"token\":***}"),
            "{\"token\":***}",
            "已脱敏 JSON 幂等"
        );
        assert_eq!(
            rr3_redact_secrets("\"a\":\"token=abc\""),
            "\"a\":\"token=***\""
        );
        assert_eq!(
            rr3_redact_secrets("{\"token\": \"abc\", \"ok\": true}"),
            "{\"token\": ***, \"ok\": true}",
            "冒号后带空白的 JSON 形态不得漏遮"
        );
        assert_eq!(
            rr3_redact_secrets("token = abc def"),
            "token = *** def",
            "等号两侧带空白不得漏遮，且空白后内容保留"
        );
        assert_eq!(
            rr3_redact_secrets("\"password\" : \"x\""),
            "\"password\" : ***"
        );
    }

    /// 带引号值内的转义引号/反斜杠不得让脱敏提前收尾漏出密钥尾段。
    #[test]
    fn redact_quoted_escape() {
        assert_eq!(
            rr3_redact_secrets("{\"token\":\"ab\\\"cd\",\"ok\":1}"),
            "{\"token\":***,\"ok\":1}"
        );
        assert_eq!(
            rr3_redact_secrets("{\"token\":\"ab\\\\\",\"ok\":1}"),
            "{\"token\":***,\"ok\":1}"
        );
    }
}

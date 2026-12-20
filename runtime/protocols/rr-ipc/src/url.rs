// SPDX-License-Identifier: Apache-2.0
//! URL authority 解析：OTA 允许表校验与日志脱敏共用的单点实现。
//!
//! authority 在 `/`、`?`、`#`、`\` 任一出现处终止（`?` 之后是 query，`\` 在
//! WHATWG 解析中等价路径分隔符）；端口位只收非空纯数字；`[IPv6]` 括号后只允许
//! 空或 `:端口`。输入为 scheme 之后的部分，输出小写 host（IPv6 带方括号）。

use alloc::format;
use alloc::string::{String, ToString};

/// scheme 之后部分 → 小写 host（剥离 userinfo 与端口；支持 `[IPv6]`）。
pub fn rr3_url_host(rest: &str) -> Option<String> {
    let auth = rest.split(['/', '?', '#', '\\']).next()?;
    if auth.is_empty() {
        return None;
    }
    let hp = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = rr3_auth_host(hp)?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// 完整 URL → `scheme://host`（日志脱敏：剥离 userinfo/端口/路径/查询串）。
pub fn rr3_url_scheme_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    Some(format!("{scheme}://{}", rr3_url_host(rest)?))
}

/// authority 内 `host[:port]` → host；`[IPv6]` 走括号分支，端口位纯数字校验。
fn rr3_auth_host(hp: &str) -> Option<String> {
    if let Some(v6) = hp.strip_prefix('[') {
        return rr3_v6_host(v6);
    }
    let Some((h, port)) = hp.split_once(':') else {
        return Some(hp.to_string());
    };
    rr3_port_ok(port).then(|| h.to_string())
}

/// `[` 之后的部分：`<addr>]<tail>`，tail 只能为空或 `:端口`。
fn rr3_v6_host(v6: &str) -> Option<String> {
    let end = v6.find(']')?;
    if !rr3_v6_tail_ok(&v6[end + 1..]) {
        return None;
    }
    Some(format!("[{}]", &v6[..end]))
}

/// IPv6 括号后的尾巴：空合法，否则必须是 `:纯数字端口`。
fn rr3_v6_tail_ok(tail: &str) -> bool {
    tail.is_empty() || tail.strip_prefix(':').is_some_and(rr3_port_ok)
}

/// 端口位：非空且全 ASCII 数字。
fn rr3_port_ok(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_ok_shapes() {
        assert_eq!(
            rr3_url_host("allowed.test/x").as_deref(),
            Some("allowed.test")
        );
        assert_eq!(
            rr3_url_host("ALLOWED.test:443/x").as_deref(),
            Some("allowed.test")
        );
        assert_eq!(
            rr3_url_host("user:pw@allowed.test/x").as_deref(),
            Some("allowed.test")
        );
        assert_eq!(rr3_url_host("[::1]:8443/x").as_deref(), Some("[::1]"));
        assert_eq!(rr3_url_host("[::1]/x").as_deref(), Some("[::1]"));
    }

    #[test]
    fn authority_stops_at_delims() {
        for raw in [
            "evil.test?@allowed.test/x",
            "evil.test#@allowed.test/x",
            "evil.test\\@allowed.test/x",
        ] {
            assert_eq!(rr3_url_host(raw).as_deref(), Some("evil.test"), "{raw}");
        }
    }

    #[test]
    fn bad_port_or_v6_rejected() {
        for raw in [
            "allowed.test:/x",
            "allowed.test:44a/x",
            "allowed.test:443:1/x",
            "[::1]:/x",
            "[::1]junk/x",
            "[::1",
        ] {
            assert_eq!(rr3_url_host(raw), None, "{raw}");
        }
    }

    #[test]
    fn scheme_host_strips_secret_tail() {
        assert_eq!(
            rr3_url_scheme_host("https://user:tok@ghcr.io/a/b?x=1").as_deref(),
            Some("https://ghcr.io")
        );
        assert_eq!(
            rr3_url_scheme_host("https://allowed.test?token=secret").as_deref(),
            Some("https://allowed.test")
        );
        assert_eq!(rr3_url_scheme_host("no-scheme"), None);
    }
}

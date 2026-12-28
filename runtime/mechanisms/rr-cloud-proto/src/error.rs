// SPDX-License-Identifier: Apache-2.0
//! 云传输结构化错误契约：host 与 ESP 在错误源按事实填 `kind/status/raw`，
//! 机制核/策略层按 kind 分类，文案只入日志，不参与重试或错误码判定。

use alloc::string::String;

/// 结构化故障种类（重试/机制错误码分类的唯一真值；文案只入日志）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Rr3ErrKind {
    Cancelled,
    Timeout,
    Connect,
    Network,
    RateLimited,
    Auth,
    Client,
    Quota,
    Server,
    HttpOther,
    BadJson,
    Unknown,
}

impl Rr3ErrKind {
    /// 稳定短名（日志/历史/计数键用；与枚举顺序一一对应）。
    pub fn name(self) -> &'static str {
        const NAMES: [&str; 12] = [
            "cancelled",
            "timeout",
            "connect",
            "network",
            "rate_limited",
            "auth",
            "client",
            "quota",
            "server",
            "http_other",
            "bad_json",
            "unknown",
        ];
        NAMES[self as usize]
    }
}

/// 结构化传输错误 → 契约错误码（N-19：host/ESP 双栈共用同一张表，超时按接口
/// 分型；未列 kind 按接口落 ParseError/TtsUnsupported/AsrBad）。
fn rr3_kind_code(kind: Rr3ErrKind) -> Option<rr_dialog_mech::Rr3ErrorCode> {
    use rr_dialog_mech::Rr3ErrorCode;
    const CODES: [Option<Rr3ErrorCode>; 12] = [
        None,
        Some(Rr3ErrorCode::NetworkTimeout),
        Some(Rr3ErrorCode::NetworkTimeout),
        Some(Rr3ErrorCode::NetworkTimeout),
        Some(Rr3ErrorCode::RateLimited),
        None,
        None,
        Some(Rr3ErrorCode::Quota),
        Some(Rr3ErrorCode::Server5xx),
        Some(Rr3ErrorCode::Server5xx),
        Some(Rr3ErrorCode::ParseError),
        None,
    ];
    CODES[kind as usize]
}

fn rr3_iface_code(
    iface: &str,
    llm: rr_dialog_mech::Rr3ErrorCode,
    tts: rr_dialog_mech::Rr3ErrorCode,
    other: rr_dialog_mech::Rr3ErrorCode,
) -> rr_dialog_mech::Rr3ErrorCode {
    match iface {
        "llm" => llm,
        "tts" => tts,
        _ => other,
    }
}

/// 结构化传输错误 → 契约错误码（N-19：host/ESP 双栈共用同一张表，超时按接口
/// 分型；未列 kind 按接口落 ParseError/TtsUnsupported/AsrBad）。
pub fn rr3_mech_code(iface: &str, kind: Rr3ErrKind) -> rr_dialog_mech::Rr3ErrorCode {
    use rr_dialog_mech::Rr3ErrorCode;
    let base = rr3_kind_code(kind).unwrap_or(rr3_iface_code(
        iface,
        Rr3ErrorCode::ParseError,
        Rr3ErrorCode::TtsUnsupported,
        Rr3ErrorCode::AsrBad,
    ));
    if base == Rr3ErrorCode::NetworkTimeout {
        rr3_iface_code(
            iface,
            Rr3ErrorCode::LlmTimeout,
            Rr3ErrorCode::TtsTimeout,
            Rr3ErrorCode::AsrTimeout,
        )
    } else {
        base
    }
}

/// 传输层结构化错误：host/ESP 在错误源按事实填 `kind/status/raw`，上层按 kind 分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3TransportError {
    pub kind: Rr3ErrKind,
    pub status: i32,
    pub raw: String,
}

impl Rr3TransportError {
    pub fn rr3_new(kind: Rr3ErrKind, status: i32, raw: String) -> Self {
        Self { kind, status, raw }
    }

    pub fn rr3_retryable(&self) -> bool {
        crate::policy::rr3_kind_retryable(self.kind)
    }
}

impl core::fmt::Display for Rr3TransportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.raw)
    }
}

impl core::ops::Deref for Rr3TransportError {
    type Target = str;

    fn deref(&self) -> &str {
        &self.raw
    }
}

impl From<Rr3TransportError> for String {
    fn from(e: Rr3TransportError) -> String {
        e.raw
    }
}

impl From<String> for Rr3TransportError {
    fn from(raw: String) -> Self {
        Self {
            kind: Rr3ErrKind::Unknown,
            status: 0,
            raw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rr_dialog_mech::Rr3ErrorCode;

    const KINDS: [Rr3ErrKind; 12] = [
        Rr3ErrKind::Cancelled,
        Rr3ErrKind::Timeout,
        Rr3ErrKind::Connect,
        Rr3ErrKind::Network,
        Rr3ErrKind::RateLimited,
        Rr3ErrKind::Auth,
        Rr3ErrKind::Client,
        Rr3ErrKind::Quota,
        Rr3ErrKind::Server,
        Rr3ErrKind::HttpOther,
        Rr3ErrKind::BadJson,
        Rr3ErrKind::Unknown,
    ];

    #[test]
    fn mech_code_table_locked() {
        for k in KINDS {
            for iface in ["asr", "llm", "tts"] {
                let code = rr3_mech_code(iface, k);
                assert_eq!(Rr3ErrorCode::from_name(code.name()), Some(code));
                assert_eq!(code.retryable(), crate::policy::rr3_kind_retryable(k));
            }
        }
    }

    #[test]
    fn mech_code_timeout_split() {
        assert_eq!(
            rr3_mech_code("asr", Rr3ErrKind::Timeout),
            Rr3ErrorCode::AsrTimeout
        );
        assert_eq!(
            rr3_mech_code("llm", Rr3ErrKind::Timeout),
            Rr3ErrorCode::LlmTimeout
        );
        assert_eq!(
            rr3_mech_code("tts", Rr3ErrKind::Timeout),
            Rr3ErrorCode::TtsTimeout
        );
        assert_eq!(
            rr3_mech_code("tts", Rr3ErrKind::Unknown),
            Rr3ErrorCode::TtsUnsupported
        );
        assert_eq!(
            rr3_mech_code("asr", Rr3ErrKind::Unknown),
            Rr3ErrorCode::AsrBad
        );
    }
}

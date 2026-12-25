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

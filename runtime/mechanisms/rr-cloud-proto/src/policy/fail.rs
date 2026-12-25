// SPDX-License-Identifier: Apache-2.0
//! 云调用统一终态错误面（host/ESP 共用）：结构化 kind/status + 遗留文案形状 +
//! 重试尝试数后缀；文案只入日志，不参与分类。

use alloc::format;

use crate::error::Rr3TransportError;

use super::{rr3_err_text, rr3_kind_of_cloud, Rr3CloudErr};

/// 统一终态错误面（双栈共用）：结构化 kind/status + 遗留文案形状 + 重试尝试数后缀。
pub fn rr3_cloud_fail(
    interface: &str,
    label: &str,
    e: &Rr3CloudErr,
    attempts: u8,
) -> Rr3TransportError {
    let kind = rr3_kind_of_cloud(e);
    let status = match e {
        Rr3CloudErr::Http { status, .. } => *status,
        _ => 0,
    };
    let base = match e {
        Rr3CloudErr::Http { status, .. } => format!("{interface} HTTP {status}"),
        Rr3CloudErr::Transport(m) | Rr3CloudErr::Fatal(m) => m.clone(),
        other => rr3_err_text(other),
    };
    let raw = if attempts > 1 {
        format!("{base}（{label} 共尝试 {attempts} 次）")
    } else {
        base
    };
    Rr3TransportError::rr3_new(kind, status, raw)
}

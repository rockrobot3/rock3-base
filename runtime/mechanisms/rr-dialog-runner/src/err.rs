// SPDX-License-Identifier: Apache-2.0
//! 错误码与调用预算映射（§0.18.4.2 单一真值）：端口只交 Rr3ErrKind，
//! 核心按阶段经 rr-cloud-proto 共享表落契约错误码；超时 = min(阶段预算, 剩余
//! deadline, HTTP_TIMEOUT_MS)。

use rr_cloud_proto::{rr3_mech_code, Rr3ErrKind, RR3_CONTRACT_HTTP_TIMEOUT_MS};
use rr_dialog_mech::{Rr3ErrorCode, Rr3Stage, Rr3Turn, RETRY_BACKOFF_MS};

/// 阶段重试退避（契约 `limits.retry_backoff_ms` 生成值）。
pub const RR3_BACKOFF_MS: u32 = RETRY_BACKOFF_MS as u32;

/// 阶段 + 结构化错误种类 → 契约错误码（共享表唯一入口）。
pub fn rr3_map_err(stage: Rr3Stage, kind: Rr3ErrKind) -> Rr3ErrorCode {
    const IFACE: [&str; 8] = ["", "", "asr", "llm", "tts", "", "", ""];
    let s = stage as usize;
    if !IFACE[s].is_empty() {
        return rr3_mech_code(IFACE[s], kind);
    }
    let deadline = Rr3ErrorCode::Deadline;
    let play = Rr3ErrorCode::PlaybackFail;
    let act = rr3_act_err(kind);
    [
        deadline, deadline, deadline, deadline, deadline, play, act, act,
    ][s]
}

fn rr3_act_err(kind: Rr3ErrKind) -> Rr3ErrorCode {
    if kind == Rr3ErrKind::Timeout {
        Rr3ErrorCode::ActTimeout
    } else {
        Rr3ErrorCode::ActuatorRejected
    }
}

/// 单次端口调用预算：阶段预算、剩余 deadline、云 HTTP 单跳上限三者取小。
pub fn rr3_budget(turn: &Rr3Turn, now_ms: u64, stage: Rr3Stage, cloud: bool) -> u32 {
    let left = turn.deadline_ms().saturating_sub(now_ms);
    let mut ms = stage.budget_ms().min(left);
    if cloud {
        ms = ms.min(RR3_CONTRACT_HTTP_TIMEOUT_MS);
    }
    ms.min(u64::from(u32::MAX)) as u32
}

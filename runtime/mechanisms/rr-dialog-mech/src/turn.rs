// SPDX-License-Identifier: Apache-2.0
//! 轮次状态机：表驱动迁移、预算、取消与重试分类（注入时间）。

use crate::contract::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TurnErr {
    IllegalTransition,
    Terminal,
    Deadline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TurnTick {
    Idle,
    Retry,
    Failed(Rr3ErrorCode),
    Cancelled(Rr3CancelReason),
}

/// 轮次记录快照（字段名与契约 `record.fields` 对齐；`marks` 为事件观测时点，
/// 未达事件为 `None`，按真实注入时间记录）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3TurnRecord {
    pub state: Rr3TurnState,
    pub stage: Rr3Stage,
    pub attempts: u8,
    pub error: Option<Rr3ErrorCode>,
    pub cancel: Option<Rr3CancelReason>,
    pub elapsed_ms: u64,
    pub effect_verified: bool,
    pub marks: [Option<u64>; 11],
}

type Rr3Transition = (Rr3TurnState, Rr3TurnEvent, Rr3TurnState, Rr3Stage);

impl Rr3TurnRecord {
    /// 错误码词名（无错回 `-`）：宿主/板侧记录行共用渲染单点。
    pub fn rr3_error_name(&self) -> &'static str {
        self.error.map_or("-", Rr3ErrorCode::name)
    }

    /// 取消原因词名（未取消回 `-`）：宿主/板侧记录行共用渲染单点。
    pub fn rr3_cancel_name(&self) -> &'static str {
        self.cancel.map_or("-", Rr3CancelReason::name)
    }
}

/// 记录行展示适配器（宿主/板侧日志行共用文案单点，no_std 零堆）。
pub struct Rr3TurnRecordFmt<'a>(pub &'a Rr3TurnRecord);

impl core::fmt::Display for Rr3TurnRecordFmt<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let r = self.0;
        write!(
            f,
            "state={} stage={} attempts={} error={} cancel={} elapsed_ms={}",
            r.state.name(),
            r.stage.name(),
            r.attempts,
            r.rr3_error_name(),
            r.rr3_cancel_name(),
            r.elapsed_ms
        )
    }
}

const TRANSITIONS: [Rr3Transition; 10] = [
    (
        Rr3TurnState::Idle,
        Rr3TurnEvent::Wake,
        Rr3TurnState::Listening,
        Rr3Stage::Wake,
    ),
    (
        Rr3TurnState::Listening,
        Rr3TurnEvent::SegmentStart,
        Rr3TurnState::Segmenting,
        Rr3Stage::Capture,
    ),
    (
        Rr3TurnState::Segmenting,
        Rr3TurnEvent::SegmentDone,
        Rr3TurnState::Recognizing,
        Rr3Stage::Asr,
    ),
    (
        Rr3TurnState::Recognizing,
        Rr3TurnEvent::AsrDone,
        Rr3TurnState::Thinking,
        Rr3Stage::Intent,
    ),
    (
        Rr3TurnState::Thinking,
        Rr3TurnEvent::IntentDone,
        Rr3TurnState::Speaking,
        Rr3Stage::Tts,
    ),
    (
        Rr3TurnState::Speaking,
        Rr3TurnEvent::TtsDone,
        Rr3TurnState::Playing,
        Rr3Stage::Play,
    ),
    (
        Rr3TurnState::Playing,
        Rr3TurnEvent::PlayDone,
        Rr3TurnState::Acting,
        Rr3Stage::Act,
    ),
    (
        Rr3TurnState::Acting,
        Rr3TurnEvent::ActDone,
        Rr3TurnState::VerifyingEffect,
        Rr3Stage::Complete,
    ),
    (
        Rr3TurnState::VerifyingEffect,
        Rr3TurnEvent::VerifyOk,
        Rr3TurnState::Done,
        Rr3Stage::Complete,
    ),
    (
        Rr3TurnState::VerifyingEffect,
        Rr3TurnEvent::VerifySkipped,
        Rr3TurnState::Done,
        Rr3Stage::Complete,
    ),
];

/// 单轮次状态机：注入时间，纯状态迁移。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3Turn {
    state: Rr3TurnState,
    stage: Rr3Stage,
    started_ms: u64,
    deadline_ms: u64,
    stage_deadline_ms: u64,
    attempts: u8,
    error: Option<Rr3ErrorCode>,
    cancel: Option<Rr3CancelReason>,
    marks: [Option<u64>; 11],
}

impl Rr3Turn {
    pub fn new(now_ms: u64) -> Self {
        Self::new_budget(now_ms, TURN_DEADLINE_MS)
    }

    /// 总预算注入（嵌入方/测试可覆盖契约默认；生产使用 `TURN_DEADLINE_MS`）。
    pub fn new_budget(now_ms: u64, budget_ms: u64) -> Self {
        let deadline_ms = now_ms.saturating_add(budget_ms);
        Self {
            state: Rr3TurnState::Idle,
            stage: Rr3Stage::Wake,
            started_ms: now_ms,
            deadline_ms,
            stage_deadline_ms: deadline_ms,
            attempts: 0,
            error: None,
            cancel: None,
            marks: [None; 11],
        }
    }

    pub fn state(&self) -> Rr3TurnState {
        self.state
    }

    pub fn stage(&self) -> Rr3Stage {
        self.stage
    }

    pub fn attempts(&self) -> u8 {
        self.attempts
    }

    pub fn error(&self) -> Option<Rr3ErrorCode> {
        self.error
    }

    pub fn cancel_reason(&self) -> Option<Rr3CancelReason> {
        self.cancel
    }

    pub fn deadline_ms(&self) -> u64 {
        self.deadline_ms
    }

    pub fn on_event(&mut self, ev: Rr3TurnEvent, now_ms: u64) -> Result<Rr3TurnState, Rr3TurnErr> {
        if self.state.is_terminal() {
            return Err(Rr3TurnErr::Terminal);
        }
        if ev == Rr3TurnEvent::Cancel {
            self.cancel(Rr3CancelReason::User);
            self.marks[ev as usize] = Some(now_ms);
            return Ok(self.state);
        }
        if now_ms >= self.deadline_ms {
            self.cancel(Rr3CancelReason::Deadline);
            self.marks[Rr3TurnEvent::Cancel as usize] = Some(now_ms);
            return Err(Rr3TurnErr::Deadline);
        }
        let Some(t) = TRANSITIONS
            .iter()
            .find(|(from, event, _, _)| *from == self.state && *event == ev)
        else {
            return Err(Rr3TurnErr::IllegalTransition);
        };
        self.enter(t.2, t.3, now_ms);
        self.marks[ev as usize] = Some(now_ms);
        Ok(self.state)
    }

    pub fn on_fail(&mut self, code: Rr3ErrorCode, now_ms: u64) -> Result<Rr3TurnState, Rr3TurnErr> {
        if self.state.is_terminal() {
            return Err(Rr3TurnErr::Terminal);
        }
        if now_ms >= self.deadline_ms {
            self.cancel(Rr3CancelReason::Deadline);
            self.marks[Rr3TurnEvent::Cancel as usize] = Some(now_ms);
            return Err(Rr3TurnErr::Deadline);
        }
        if self.can_retry(code) {
            self.retry(now_ms);
        } else {
            self.fail(code);
        }
        Ok(self.state)
    }

    pub fn tick(&mut self, now_ms: u64) -> Rr3TurnTick {
        if self.state.is_terminal() {
            return Rr3TurnTick::Idle;
        }
        if now_ms >= self.deadline_ms {
            self.cancel(Rr3CancelReason::Deadline);
            self.marks[Rr3TurnEvent::Cancel as usize] = Some(now_ms);
            return Rr3TurnTick::Cancelled(Rr3CancelReason::Deadline);
        }
        if self.state == Rr3TurnState::Idle || now_ms < self.stage_deadline_ms {
            return Rr3TurnTick::Idle;
        }
        let code = self.stage.timeout_code();
        if self.can_retry(code) {
            self.retry(now_ms);
            return Rr3TurnTick::Retry;
        }
        self.fail(code);
        Rr3TurnTick::Failed(code)
    }

    pub fn fail_now(&mut self, code: Rr3ErrorCode) {
        self.fail(code);
    }

    /// 播报预算重锚（N-21）：播报开始后脱离认知 deadline，改按独立播报预算
    /// 计时；当前阶段截止同步放宽到新 deadline（播报不再吃合成阶段预算）。
    pub fn extend_deadline(&mut self, deadline_ms: u64) {
        if self.state.is_terminal() {
            return;
        }
        self.deadline_ms = deadline_ms;
        if self.stage_deadline_ms < deadline_ms {
            self.stage_deadline_ms = deadline_ms;
        }
    }

    /// 外部取消（barge-in/关闭/传输层截止）：已终态回 false，否则置 Cancelled
    /// 并记 cancel 事件时点（与 [`Self::on_event`] 的 Cancel 臂同账）。
    pub fn cancel_with(&mut self, reason: Rr3CancelReason, now_ms: u64) -> bool {
        if self.state.is_terminal() {
            return false;
        }
        self.cancel(reason);
        self.marks[Rr3TurnEvent::Cancel as usize] = Some(now_ms);
        true
    }

    pub fn record(&self, now_ms: u64) -> Rr3TurnRecord {
        Rr3TurnRecord {
            state: self.state,
            stage: self.stage,
            attempts: self.attempts,
            error: self.error,
            cancel: self.cancel,
            elapsed_ms: now_ms.saturating_sub(self.started_ms),
            effect_verified: self.marks[Rr3TurnEvent::VerifyOk as usize].is_some(),
            marks: self.marks,
        }
    }

    fn enter(&mut self, state: Rr3TurnState, stage: Rr3Stage, now_ms: u64) {
        self.state = state;
        self.stage = stage;
        self.attempts = 0;
        self.stage_deadline_ms = now_ms.saturating_add(stage.budget_ms());
    }

    fn retry(&mut self, now_ms: u64) {
        self.attempts = self.attempts.saturating_add(1);
        self.stage_deadline_ms = now_ms.saturating_add(self.stage.budget_ms());
    }

    fn can_retry(&self, code: Rr3ErrorCode) -> bool {
        code.retryable()
            && self.stage.retryable()
            && self.attempts.saturating_add(1) < self.stage.max_attempts()
    }

    fn fail(&mut self, code: Rr3ErrorCode) {
        self.state = Rr3TurnState::Failed;
        self.error = Some(code);
    }

    fn cancel(&mut self, reason: Rr3CancelReason) {
        self.state = Rr3TurnState::Cancelled;
        self.cancel = Some(reason);
    }
}

// SPDX-License-Identifier: Apache-2.0
//! 对话轮次机制核（S38）：chain-contract 的 no_std 实现。
//!
//! 轮次 FSM 只认契约表迁移；预算、取消、重试与错误分类全部由调用方注入时间，
//! 零 IO、零线程、零长睡。终态必达：Done/Failed/Cancelled 后拒绝继续迁移。

#![no_std]

#[cfg(test)]
mod tests;

/// 轮次级整体 deadline（ms，契约 `limits.turn_deadline_ms`）。
pub const TURN_DEADLINE_MS: u64 = 15_000;
/// 取消传播预算（ms，契约 `limits.cancel_budget_ms`）。
pub const CANCEL_BUDGET_MS: u64 = 200;

/// 轮次状态（与契约 `states.all` 同序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3TurnState {
    Idle = 0,
    Listening = 1,
    Segmenting = 2,
    Recognizing = 3,
    Thinking = 4,
    Speaking = 5,
    Playing = 6,
    Acting = 7,
    VerifyingEffect = 8,
    Done = 9,
    Failed = 10,
    Cancelled = 11,
}

impl Rr3TurnState {
    pub const ALL: [Self; 12] = [
        Self::Idle,
        Self::Listening,
        Self::Segmenting,
        Self::Recognizing,
        Self::Thinking,
        Self::Speaking,
        Self::Playing,
        Self::Acting,
        Self::VerifyingEffect,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Listening => "Listening",
            Self::Segmenting => "Segmenting",
            Self::Recognizing => "Recognizing",
            Self::Thinking => "Thinking",
            Self::Speaking => "Speaking",
            Self::Playing => "Playing",
            Self::Acting => "Acting",
            Self::VerifyingEffect => "VerifyingEffect",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// 轮次阶段（与契约 `stages` 表同序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3Stage {
    Wake = 0,
    Capture = 1,
    Asr = 2,
    Intent = 3,
    Tts = 4,
    Play = 5,
    Act = 6,
    Complete = 7,
}

impl Rr3Stage {
    pub const ALL: [Self; 8] = [
        Self::Wake,
        Self::Capture,
        Self::Asr,
        Self::Intent,
        Self::Tts,
        Self::Play,
        Self::Act,
        Self::Complete,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Capture => "capture",
            Self::Asr => "asr",
            Self::Intent => "intent",
            Self::Tts => "tts",
            Self::Play => "play",
            Self::Act => "act",
            Self::Complete => "complete",
        }
    }

    pub fn budget_ms(self) -> u64 {
        match self {
            Self::Wake => 2_000,
            Self::Capture => 6_000,
            Self::Asr => 8_000,
            Self::Intent => 8_000,
            Self::Tts => 8_000,
            Self::Play => 30_000,
            Self::Act => 5_000,
            Self::Complete => TURN_DEADLINE_MS,
        }
    }

    pub fn max_attempts(self) -> u8 {
        match self {
            Self::Asr | Self::Intent | Self::Tts => 2,
            _ => 1,
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::Asr | Self::Intent | Self::Tts)
    }

    pub fn timeout_code(self) -> Rr3ErrorCode {
        match self {
            Self::Asr => Rr3ErrorCode::AsrTimeout,
            Self::Intent => Rr3ErrorCode::LlmTimeout,
            Self::Tts => Rr3ErrorCode::TtsTimeout,
            Self::Act => Rr3ErrorCode::ActTimeout,
            _ => Rr3ErrorCode::Deadline,
        }
    }
}

/// 轮次事件（与契约 `transitions.event` 同词）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TurnEvent {
    Wake,
    SegmentStart,
    SegmentDone,
    AsrDone,
    IntentDone,
    TtsDone,
    PlayDone,
    ActDone,
    VerifyOk,
    Cancel,
}

impl Rr3TurnEvent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::SegmentStart => "segment_start",
            Self::SegmentDone => "segment_done",
            Self::AsrDone => "asr_done",
            Self::IntentDone => "intent_done",
            Self::TtsDone => "tts_done",
            Self::PlayDone => "play_done",
            Self::ActDone => "act_done",
            Self::VerifyOk => "verify_ok",
            Self::Cancel => "cancel",
        }
    }
}

/// 统一错误码（与契约 `errors.code` 同词）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3ErrorCode {
    NetworkTimeout,
    Server5xx,
    RateLimited,
    AsrTimeout,
    TtsTimeout,
    LlmTimeout,
    AsrBad,
    ParseError,
    Quota,
    TtsUnsupported,
    NoSpeech,
    TooLong,
    Noise,
    SegmentOverflow,
    PlaybackFail,
    ActuatorRejected,
    ActTimeout,
    LowBattery,
    Deadline,
}

impl Rr3ErrorCode {
    pub fn name(self) -> &'static str {
        match self {
            Self::NetworkTimeout => "network_timeout",
            Self::Server5xx => "server_5xx",
            Self::RateLimited => "rate_limited",
            Self::AsrTimeout => "asr_timeout",
            Self::TtsTimeout => "tts_timeout",
            Self::LlmTimeout => "llm_timeout",
            Self::AsrBad => "asr_bad",
            Self::ParseError => "parse_error",
            Self::Quota => "quota",
            Self::TtsUnsupported => "tts_unsupported",
            Self::NoSpeech => "no_speech",
            Self::TooLong => "too_long",
            Self::Noise => "noise",
            Self::SegmentOverflow => "segment_overflow",
            Self::PlaybackFail => "playback_fail",
            Self::ActuatorRejected => "actuator_rejected",
            Self::ActTimeout => "act_timeout",
            Self::LowBattery => "low_battery",
            Self::Deadline => "deadline",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::NetworkTimeout
                | Self::Server5xx
                | Self::RateLimited
                | Self::AsrTimeout
                | Self::TtsTimeout
                | Self::LlmTimeout
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3CancelReason {
    User,
    Deadline,
    Shutdown,
}

impl Rr3CancelReason {
    pub fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Deadline => "deadline",
            Self::Shutdown => "shutdown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TurnErr {
    IllegalTransition,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TurnTick {
    Idle,
    Retry,
    Failed(Rr3ErrorCode),
    Cancelled(Rr3CancelReason),
}

/// 轮次记录快照（字段名与契约 `record.fields` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3TurnRecord {
    pub state: Rr3TurnState,
    pub stage: Rr3Stage,
    pub attempts: u8,
    pub error: Option<Rr3ErrorCode>,
    pub cancel: Option<Rr3CancelReason>,
    pub elapsed_ms: u64,
}

type Rr3Transition = (Rr3TurnState, Rr3TurnEvent, Rr3TurnState, Rr3Stage);

const TRANSITIONS: [Rr3Transition; 9] = [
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
}

impl Rr3Turn {
    pub fn new(now_ms: u64) -> Self {
        Self {
            state: Rr3TurnState::Idle,
            stage: Rr3Stage::Wake,
            started_ms: now_ms,
            deadline_ms: now_ms.saturating_add(TURN_DEADLINE_MS),
            stage_deadline_ms: now_ms.saturating_add(TURN_DEADLINE_MS),
            attempts: 0,
            error: None,
            cancel: None,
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
            return Ok(self.state);
        }
        if now_ms >= self.deadline_ms {
            self.cancel(Rr3CancelReason::Deadline);
            return Ok(self.state);
        }
        let Some(t) = TRANSITIONS
            .iter()
            .find(|(from, event, _, _)| *from == self.state && *event == ev)
        else {
            return Err(Rr3TurnErr::IllegalTransition);
        };
        self.enter(t.2, t.3, now_ms);
        Ok(self.state)
    }

    pub fn on_fail(&mut self, code: Rr3ErrorCode, now_ms: u64) -> Result<Rr3TurnState, Rr3TurnErr> {
        if self.state.is_terminal() {
            return Err(Rr3TurnErr::Terminal);
        }
        if now_ms >= self.deadline_ms {
            self.cancel(Rr3CancelReason::Deadline);
            return Ok(self.state);
        }
        if self.can_retry(code) {
            self.attempts = self.attempts.saturating_add(1);
            self.stage_deadline_ms = now_ms.saturating_add(self.stage.budget_ms());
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
            return Rr3TurnTick::Cancelled(Rr3CancelReason::Deadline);
        }
        if self.state == Rr3TurnState::Idle || now_ms < self.stage_deadline_ms {
            return Rr3TurnTick::Idle;
        }
        let code = self.stage.timeout_code();
        if self.can_retry(code) {
            self.attempts = self.attempts.saturating_add(1);
            self.stage_deadline_ms = now_ms.saturating_add(self.stage.budget_ms());
            return Rr3TurnTick::Retry;
        }
        self.fail(code);
        Rr3TurnTick::Failed(code)
    }

    pub fn record(&self, now_ms: u64) -> Rr3TurnRecord {
        Rr3TurnRecord {
            state: self.state,
            stage: self.stage,
            attempts: self.attempts,
            error: self.error,
            cancel: self.cancel,
            elapsed_ms: now_ms.saturating_sub(self.started_ms),
        }
    }

    fn enter(&mut self, state: Rr3TurnState, stage: Rr3Stage, now_ms: u64) {
        self.state = state;
        self.stage = stage;
        self.attempts = 0;
        self.stage_deadline_ms = now_ms.saturating_add(stage.budget_ms());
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

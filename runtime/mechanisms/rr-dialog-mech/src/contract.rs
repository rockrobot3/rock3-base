// SPDX-License-Identifier: Apache-2.0
//! chain-contract 的常量投影：状态/阶段/事件/错误码与预算表（表驱动，零分支）。

include!("generated.rs");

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
        STATE_NAMES[self as usize]
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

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
        STAGE_NAMES[self as usize]
    }

    pub fn budget_ms(self) -> u64 {
        STAGE_BUDGET_MS[self as usize]
    }

    pub fn max_attempts(self) -> u8 {
        STAGE_ATTEMPTS[self as usize]
    }

    pub fn retryable(self) -> bool {
        STAGE_RETRY[self as usize]
    }

    pub fn timeout_code(self) -> Rr3ErrorCode {
        ALL_ERRORS[STAGE_TIMEOUT_IDX[self as usize] as usize]
    }
}

pub const ALL_ERRORS: [Rr3ErrorCode; 19] = [
    Rr3ErrorCode::NetworkTimeout,
    Rr3ErrorCode::Server5xx,
    Rr3ErrorCode::RateLimited,
    Rr3ErrorCode::AsrTimeout,
    Rr3ErrorCode::TtsTimeout,
    Rr3ErrorCode::LlmTimeout,
    Rr3ErrorCode::AsrBad,
    Rr3ErrorCode::ParseError,
    Rr3ErrorCode::Quota,
    Rr3ErrorCode::TtsUnsupported,
    Rr3ErrorCode::NoSpeech,
    Rr3ErrorCode::TooLong,
    Rr3ErrorCode::Noise,
    Rr3ErrorCode::SegmentOverflow,
    Rr3ErrorCode::PlaybackFail,
    Rr3ErrorCode::ActuatorRejected,
    Rr3ErrorCode::ActTimeout,
    Rr3ErrorCode::LowBattery,
    Rr3ErrorCode::Deadline,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3TurnEvent {
    Wake = 0,
    SegmentStart = 1,
    SegmentDone = 2,
    AsrDone = 3,
    IntentDone = 4,
    TtsDone = 5,
    PlayDone = 6,
    ActDone = 7,
    VerifyOk = 8,
    Cancel = 9,
    VerifySkipped = 10,
}

impl Rr3TurnEvent {
    pub const ALL: [Self; 11] = [
        Self::Wake,
        Self::SegmentStart,
        Self::SegmentDone,
        Self::AsrDone,
        Self::IntentDone,
        Self::TtsDone,
        Self::PlayDone,
        Self::ActDone,
        Self::VerifyOk,
        Self::Cancel,
        Self::VerifySkipped,
    ];

    pub fn name(self) -> &'static str {
        EVENT_NAMES[self as usize]
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|e| e.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3ErrorCode {
    NetworkTimeout = 0,
    Server5xx = 1,
    RateLimited = 2,
    AsrTimeout = 3,
    TtsTimeout = 4,
    LlmTimeout = 5,
    AsrBad = 6,
    ParseError = 7,
    Quota = 8,
    TtsUnsupported = 9,
    NoSpeech = 10,
    TooLong = 11,
    Noise = 12,
    SegmentOverflow = 13,
    PlaybackFail = 14,
    ActuatorRejected = 15,
    ActTimeout = 16,
    LowBattery = 17,
    Deadline = 18,
}

impl Rr3ErrorCode {
    pub fn name(self) -> &'static str {
        ERROR_NAMES[self as usize]
    }

    pub fn retryable(self) -> bool {
        ERROR_RETRY[self as usize]
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ALL_ERRORS.iter().copied().find(|e| e.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3CancelReason {
    User = 0,
    Deadline = 1,
    Shutdown = 2,
}

impl Rr3CancelReason {
    pub fn name(self) -> &'static str {
        CANCEL_NAMES[self as usize]
    }
}

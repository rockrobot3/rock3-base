// SPDX-License-Identifier: Apache-2.0
//! chain-contract 的常量投影：状态/阶段/事件/错误码与预算表（表驱动，零分支）。

/// 轮次级整体 deadline（ms，契约 `limits.turn_deadline_ms`）。
pub const TURN_DEADLINE_MS: u64 = 15_000;
/// 取消传播预算（ms，契约 `limits.cancel_budget_ms`）。
pub const CANCEL_BUDGET_MS: u64 = 200;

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

const STATE_NAMES: [&str; 12] = [
    "Idle",
    "Listening",
    "Segmenting",
    "Recognizing",
    "Thinking",
    "Speaking",
    "Playing",
    "Acting",
    "VerifyingEffect",
    "Done",
    "Failed",
    "Cancelled",
];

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

const STAGE_NAMES: [&str; 8] = [
    "wake", "capture", "asr", "intent", "tts", "play", "act", "complete",
];
const STAGE_BUDGET_MS: [u64; 8] = [
    2_000,
    6_000,
    8_000,
    8_000,
    8_000,
    30_000,
    5_000,
    TURN_DEADLINE_MS,
];
const STAGE_ATTEMPTS: [u8; 8] = [1, 1, 2, 2, 2, 1, 1, 1];
const STAGE_RETRY: [bool; 8] = [false, false, true, true, true, false, false, false];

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
        const CODES: [Rr3ErrorCode; 8] = [
            Rr3ErrorCode::Deadline,
            Rr3ErrorCode::Deadline,
            Rr3ErrorCode::AsrTimeout,
            Rr3ErrorCode::LlmTimeout,
            Rr3ErrorCode::TtsTimeout,
            Rr3ErrorCode::Deadline,
            Rr3ErrorCode::ActTimeout,
            Rr3ErrorCode::Deadline,
        ];
        CODES[self as usize]
    }
}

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
}

const EVENT_NAMES: [&str; 10] = [
    "wake",
    "segment_start",
    "segment_done",
    "asr_done",
    "intent_done",
    "tts_done",
    "play_done",
    "act_done",
    "verify_ok",
    "cancel",
];

impl Rr3TurnEvent {
    pub fn name(self) -> &'static str {
        EVENT_NAMES[self as usize]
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

const ERROR_NAMES: [&str; 19] = [
    "network_timeout",
    "server_5xx",
    "rate_limited",
    "asr_timeout",
    "tts_timeout",
    "llm_timeout",
    "asr_bad",
    "parse_error",
    "quota",
    "tts_unsupported",
    "no_speech",
    "too_long",
    "noise",
    "segment_overflow",
    "playback_fail",
    "actuator_rejected",
    "act_timeout",
    "low_battery",
    "deadline",
];
const ERROR_RETRY: [bool; 19] = [
    true, true, true, true, true, true, false, false, false, false, false, false, false, false,
    false, false, false, false, false,
];

impl Rr3ErrorCode {
    pub fn name(self) -> &'static str {
        ERROR_NAMES[self as usize]
    }

    pub fn retryable(self) -> bool {
        ERROR_RETRY[self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rr3CancelReason {
    User = 0,
    Deadline = 1,
    Shutdown = 2,
}

const CANCEL_NAMES: [&str; 3] = ["user", "deadline", "shutdown"];

impl Rr3CancelReason {
    pub fn name(self) -> &'static str {
        CANCEL_NAMES[self as usize]
    }
}

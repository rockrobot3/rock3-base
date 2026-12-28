// SPDX-License-Identifier: Apache-2.0
//! 运行期能力裁剪（§0.18.4）：装配/硬件能力 → 阶段规划，缺能力在规划期显式标记
//! Skipped/Unsupported；编译期特性只决定“有没有这段代码”，不改变语义。

use rr_dialog_mech::{ACTION_PHASE_DEFAULT, BARGE_IN_DEFAULT};

/// 动作相位：意图确定即下发（默认）或播报完成后下发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3ActionPhase {
    Intent,
    Say,
}

impl Rr3ActionPhase {
    pub fn rr3_from_name(name: &str) -> Self {
        match name {
            "say" => Self::Say,
            _ => Self::Intent,
        }
    }
}

/// 打断模式：关闭 / 回声保护 / AEC。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3BargeMode {
    None,
    EchoGuard,
    Aec,
}

impl Rr3BargeMode {
    pub fn rr3_from_name(name: &str) -> Self {
        match name {
            "echo_guard" => Self::EchoGuard,
            "aec" => Self::Aec,
            _ => Self::None,
        }
    }
}

/// 单轮能力集（由 profile/装配单生成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3TurnCaps {
    pub asr: bool,
    pub intent: bool,
    pub llm: bool,
    pub tts: bool,
    pub playout: bool,
    pub actions: bool,
    pub verify: bool,
    pub action_phase: Rr3ActionPhase,
    pub barge_in: Rr3BargeMode,
}

impl Rr3TurnCaps {
    pub fn full() -> Self {
        Self {
            asr: true,
            intent: true,
            llm: true,
            tts: true,
            playout: true,
            actions: true,
            verify: true,
            action_phase: Rr3ActionPhase::rr3_from_name(ACTION_PHASE_DEFAULT),
            barge_in: Rr3BargeMode::rr3_from_name(BARGE_IN_DEFAULT),
        }
    }
}

/// 阶段运行期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3Plan {
    Run,
    Skipped,
    Unsupported,
}

/// 一轮的阶段规划（规划期决定，不做“调用了再失败”的伪支持）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3StagePlan {
    pub asr: Rr3Plan,
    pub intent: Rr3Plan,
    pub llm: Rr3Plan,
    pub tts: Rr3Plan,
    pub play: Rr3Plan,
    pub act: Rr3Plan,
    pub verify: Rr3Plan,
}

impl Rr3StagePlan {
    pub fn rr3_from(caps: &Rr3TurnCaps) -> Self {
        let asr = rr3_gate(rr3_has_cloud(), caps.asr);
        let intent = rr3_gate(rr3_has_cloud(), caps.intent);
        let llm = if rr3_has_cloud() && caps.llm {
            Rr3Plan::Run
        } else {
            Rr3Plan::Unsupported
        };
        let tts = rr3_gate(rr3_has_cloud(), caps.tts);
        let play = if tts == Rr3Plan::Run {
            rr3_gate(rr3_has_play(), caps.playout)
        } else {
            Rr3Plan::Skipped
        };
        let act = rr3_gate(rr3_has_act(), caps.actions);
        let verify = rr3_gate(rr3_has_verify(), caps.verify);
        Self {
            asr,
            intent,
            llm,
            tts,
            play,
            act,
            verify,
        }
    }
}

fn rr3_gate(linked: bool, cap: bool) -> Rr3Plan {
    if !linked {
        Rr3Plan::Unsupported
    } else if cap {
        Rr3Plan::Run
    } else {
        Rr3Plan::Skipped
    }
}

#[cfg(feature = "cloud")]
const fn rr3_has_cloud() -> bool {
    true
}

#[cfg(not(feature = "cloud"))]
const fn rr3_has_cloud() -> bool {
    false
}

#[cfg(feature = "play")]
const fn rr3_has_play() -> bool {
    true
}

#[cfg(not(feature = "play"))]
const fn rr3_has_play() -> bool {
    false
}

#[cfg(feature = "act")]
const fn rr3_has_act() -> bool {
    true
}

#[cfg(not(feature = "act"))]
const fn rr3_has_act() -> bool {
    false
}

#[cfg(feature = "verify")]
const fn rr3_has_verify() -> bool {
    true
}

#[cfg(not(feature = "verify"))]
const fn rr3_has_verify() -> bool {
    false
}

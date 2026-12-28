// SPDX-License-Identifier: Apache-2.0
//! 端口与事件契约（§0.18.4）：端口负责 I/O 与本地策略、只做单次尝试；
//! 重试/预算/取消由核心唯一决策；事件供表情/计数/历史消费，不含业务判定。

use alloc::string::String;

use rr_cloud_proto::Rr3ErrKind;
use rr_dialog_mech::{Rr3CancelReason, Rr3ErrorCode, Rr3Stage};

use crate::cancel::Rr3CancelToken;
use crate::caps::Rr3ActionPhase;

/// 端口结构化错误（端侧只交 kind，映射由核心共享表完成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3PortErr {
    pub kind: Rr3ErrKind,
}

impl Rr3PortErr {
    pub const fn new(kind: Rr3ErrKind) -> Self {
        Self { kind }
    }
}

/// 播报完成三态 + 超窗（超窗=失败，绝不假成功）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3PlayAck {
    Played,
    Queued,
    Stopped,
    Timeout,
}

/// 停播回执：已封口与已播毫秒照账。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3StopAck {
    pub stopped: bool,
    pub played_ms: u32,
}

/// 动作项（核心不解释语义，只透传给动作端口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3Action {
    pub id: u16,
    pub arg: i32,
}

/// 有界动作集（no_std 无堆容器；超界显式丢弃由装配层保证不越界）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3ActSet {
    items: [Rr3Action; 4],
    len: u8,
}

impl Rr3ActSet {
    pub const fn empty() -> Self {
        Self {
            items: [Rr3Action { id: 0, arg: 0 }; 4],
            len: 0,
        }
    }

    pub fn rr3_push(&mut self, act: Rr3Action) -> bool {
        let idx = self.len as usize;
        if idx >= self.items.len() {
            return false;
        }
        self.items[idx] = act;
        self.len += 1;
        true
    }

    pub fn rr3_as_slice(&self) -> &[Rr3Action] {
        &self.items[..self.len as usize]
    }
}

/// 效果核验请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3VerifyReq {
    pub trace: u64,
    pub acts: u8,
}

/// 效果核验回执：Verified = 已回读；Skipped = 动作由外部执行器认领、无本地回读。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3VerifyAck {
    Verified,
    Skipped,
}

/// 运行事件（trace/计数/历史唯一出口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3RunEvent {
    StageStart(Rr3Stage),
    StageSkipped(Rr3Stage),
    StageUnsupported(Rr3Stage),
    StageFail(Rr3Stage, Rr3ErrorCode),
    StageRetry(Rr3Stage, u8),
    ActionPhase(Rr3ActionPhase),
    PlayAck(Rr3PlayAck),
    PlayoutStopped { played_ms: u32, sealed: bool },
    Done,
    Cancelled(Rr3CancelReason),
}

/// 轮次端口：同步、可失败、阻塞调用内轮询取消 token；每端口单次尝试。
pub trait Rr3TurnPorts {
    fn clock_ms(&self) -> u64;

    fn asr(
        &mut self,
        pcm: &[u8],
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<String, Rr3PortErr>;

    fn intent(
        &mut self,
        text: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3ActSet, Rr3PortErr>;

    fn llm(
        &mut self,
        text: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<String, Rr3PortErr>;

    fn tts(
        &mut self,
        unit: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<u32, Rr3PortErr>;

    fn play(
        &mut self,
        trace: u64,
        unit: u32,
        total: u32,
        ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3PlayAck, Rr3PortErr>;

    fn stop_playout(
        &mut self,
        trace: u64,
        seal: bool,
        wait_ms: u32,
    ) -> Result<Rr3StopAck, Rr3PortErr>;

    fn actions(&mut self, acts: &[Rr3Action], cancel: &Rr3CancelToken) -> Result<(), Rr3PortErr>;

    fn verify(
        &mut self,
        req: &Rr3VerifyReq,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3VerifyAck, Rr3PortErr>;

    fn emit(&mut self, ev: Rr3RunEvent);

    fn wait_ms(&mut self, ms: u32, cancel: &Rr3CancelToken) -> Result<(), Rr3PortErr>;
}

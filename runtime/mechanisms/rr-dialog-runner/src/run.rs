// SPDX-License-Identifier: Apache-2.0
//! 单轮次运行器入口（§0.18.4）：规划 → 驱动 → 取消/播报封口 → 终态账。
//! 采集段 PCM 由调用方准备；运行器从唤醒门起驱动全链路。

use alloc::string::String;

#[cfg(any(feature = "cloud", feature = "play"))]
use rr_dialog_mech::Rr3ErrorCode;
use rr_dialog_mech::{
    Rr3CancelReason, Rr3Stage, Rr3Turn, Rr3TurnEvent, Rr3TurnRecord, CANCEL_BUDGET_MS,
    TURN_DEADLINE_MS,
};

use crate::cancel::Rr3CancelToken;
use crate::caps::{Rr3Plan, Rr3StagePlan, Rr3TurnCaps};
use crate::drive::Rr3Stop;
use crate::ports::{Rr3ActSet, Rr3RunEvent, Rr3TurnPorts};
use crate::stages::{rr3_body, Rr3Args};

/// 一轮结果：FSM 终态账 + 已播毫秒（取消不丢账）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3RunOutcome {
    pub record: Rr3TurnRecord,
    pub played_ms: u32,
}

pub(crate) struct Rr3Ctx {
    pub(crate) text: String,
    pub(crate) reply: String,
    pub(crate) acts: Rr3ActSet,
    pub(crate) acts_done: bool,
    pub(crate) play_started: bool,
    pub(crate) played_ms: u32,
}

impl Rr3Ctx {
    fn new() -> Self {
        Self {
            text: String::new(),
            reply: String::new(),
            acts: Rr3ActSet::empty(),
            acts_done: false,
            play_started: false,
            played_ms: 0,
        }
    }
}

/// 驱动一轮完整对话：规划 → 驱动 → 落终态（契约默认总预算）。
pub fn rr3_run_turn<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    pcm: &[u8],
    trace: u64,
) -> Rr3RunOutcome {
    rr3_run_turn_budget(ports, caps, pcm, trace, TURN_DEADLINE_MS)
}

/// 驱动一轮完整对话（总预算显式注入；生产用默认值，测试/装配可覆盖）。
pub fn rr3_run_turn_budget<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    pcm: &[u8],
    trace: u64,
    budget_ms: u64,
) -> Rr3RunOutcome {
    rr3_run_budget_in(ports, caps, pcm, None, trace, budget_ms)
}

/// 文本输入轮（跳过 ASR 端口，用户文本直接进入意图/LLM/播报链；默认总预算）。
pub fn rr3_run_turn_text<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    text: &str,
    trace: u64,
) -> Rr3RunOutcome {
    rr3_run_text_budget(ports, caps, text, trace, TURN_DEADLINE_MS)
}

/// 文本输入轮（总预算显式注入；与语音轮共用同一 FSM/预算/终态账）。
pub fn rr3_run_text_budget<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    text: &str,
    trace: u64,
    budget_ms: u64,
) -> Rr3RunOutcome {
    rr3_run_budget_in(ports, caps, &[], Some(text), trace, budget_ms)
}

fn rr3_run_budget_in<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    pcm: &[u8],
    text: Option<&str>,
    trace: u64,
    budget_ms: u64,
) -> Rr3RunOutcome {
    let plan = Rr3StagePlan::rr3_from(caps);
    let start = ports.clock_ms();
    let mut turn = Rr3Turn::new_budget(start, budget_ms);
    let cancel = Rr3CancelToken::new(start, budget_ms.min(u64::from(u32::MAX)) as u32);
    let mut ctx = Rr3Ctx::new();
    let args = Rr3Args {
        caps,
        plan: &plan,
        pcm,
        text,
        trace,
    };
    let res = rr3_body(ports, &args, &mut turn, &cancel, &mut ctx);
    rr3_settle(ports, &mut turn, &cancel, trace, &mut ctx, res)
}

fn rr3_settle<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    ctx: &mut Rr3Ctx,
    res: Result<(), Rr3Stop>,
) -> Rr3RunOutcome {
    match res {
        Ok(()) => ports.emit(Rr3RunEvent::Done),
        Err(Rr3Stop::Failed(_)) => {}
        Err(Rr3Stop::Cancelled(reason)) => {
            cancel.cancel(reason);
            turn.cancel_with(reason, ports.clock_ms());
            rr3_seal_play(ports, trace, ctx);
            ports.emit(Rr3RunEvent::Cancelled(reason));
        }
    }
    let end = ports.clock_ms();
    Rr3RunOutcome {
        record: turn.record(end),
        played_ms: ctx.played_ms,
    }
}

fn rr3_seal_play<P: Rr3TurnPorts>(ports: &mut P, trace: u64, ctx: &mut Rr3Ctx) {
    if !ctx.play_started {
        return;
    }
    ctx.play_started = false;
    match ports.stop_playout(trace, true, CANCEL_BUDGET_MS as u32) {
        Ok(ack) => {
            ctx.played_ms = ack.played_ms;
            ports.emit(Rr3RunEvent::PlayoutStopped {
                played_ms: ack.played_ms,
                sealed: ack.stopped,
            });
        }
        Err(_) => ports.emit(Rr3RunEvent::PlayoutStopped {
            played_ms: ctx.played_ms,
            sealed: false,
        }),
    }
}

pub(crate) fn rr3_open<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
) -> Result<(), Rr3Stop> {
    ports.emit(Rr3RunEvent::StageStart(Rr3Stage::Wake));
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::Wake)?;
    ports.emit(Rr3RunEvent::StageStart(Rr3Stage::Capture));
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::SegmentStart)?;
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::SegmentDone)
}

pub(crate) fn rr3_feed<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ev: Rr3TurnEvent,
) -> Result<(), Rr3Stop> {
    let now = ports.clock_ms();
    if let Some(reason) = cancel.poll(now) {
        return Err(Rr3Stop::Cancelled(reason));
    }
    if turn.on_event(ev, now).is_err() {
        return Err(rr3_deadline(turn, cancel, now));
    }
    Ok(())
}

pub(crate) fn rr3_emit_plan<P: Rr3TurnPorts>(ports: &mut P, stage: Rr3Stage, plan: Rr3Plan) {
    match plan {
        Rr3Plan::Skipped => ports.emit(Rr3RunEvent::StageSkipped(stage)),
        Rr3Plan::Unsupported => ports.emit(Rr3RunEvent::StageUnsupported(stage)),
        Rr3Plan::Run => {}
    }
}

#[cfg(any(feature = "cloud", feature = "play"))]
pub(crate) fn rr3_fail_now<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    stage: Rr3Stage,
    code: Rr3ErrorCode,
) -> Rr3Stop {
    ports.emit(Rr3RunEvent::StageFail(stage, code));
    turn.fail_now(code);
    Rr3Stop::Failed(code)
}

pub(crate) fn rr3_deadline(turn: &mut Rr3Turn, cancel: &Rr3CancelToken, now: u64) -> Rr3Stop {
    cancel.cancel(Rr3CancelReason::Deadline);
    turn.cancel_with(Rr3CancelReason::Deadline, now);
    Rr3Stop::Cancelled(Rr3CancelReason::Deadline)
}

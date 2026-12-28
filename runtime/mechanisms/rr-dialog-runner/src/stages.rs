// SPDX-License-Identifier: Apache-2.0
//! 阶段编排（§0.18.4）：ASR → 意图/动作相位/LLM → TTS/播报 → 动作 → 核验；
//! 缺能力阶段显式发 Skipped/Unsupported 事件并推进 FSM，不伪调用端口。

use alloc::string::String;

#[cfg(any(feature = "cloud", feature = "play"))]
use rr_dialog_mech::Rr3ErrorCode;
#[cfg(feature = "play")]
use rr_dialog_mech::{Rr3CancelReason, PLAY_BUDGET_MS};
use rr_dialog_mech::{Rr3Stage, Rr3Turn, Rr3TurnEvent};

use crate::cancel::Rr3CancelToken;
use crate::caps::{Rr3ActionPhase, Rr3Plan, Rr3StagePlan, Rr3TurnCaps};
#[cfg(any(
    feature = "cloud",
    feature = "play",
    feature = "act",
    feature = "verify"
))]
use crate::drive::rr3_drive;
use crate::drive::Rr3Stop;
#[cfg(feature = "play")]
use crate::ports::Rr3PlayAck;
use crate::ports::{Rr3ActSet, Rr3RunEvent, Rr3TurnPorts};
#[cfg(any(feature = "cloud", feature = "play"))]
use crate::run::rr3_fail_now;
use crate::run::{rr3_emit_plan, rr3_feed, rr3_open, Rr3Ctx};

pub(crate) struct Rr3Args<'a> {
    pub(crate) caps: &'a Rr3TurnCaps,
    pub(crate) plan: &'a Rr3StagePlan,
    pub(crate) pcm: &'a [u8],
    pub(crate) text: Option<&'a str>,
    pub(crate) trace: u64,
}

pub(crate) fn rr3_body<P: Rr3TurnPorts>(
    ports: &mut P,
    args: &Rr3Args<'_>,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    rr3_open(ports, turn, cancel)?;
    rr3_stage_asr_input(ports, args, turn, cancel, ctx)?;
    rr3_stage_think(ports, args.caps, args.plan, turn, cancel, ctx)?;
    rr3_stage_speak(ports, args.plan, turn, cancel, args.trace, ctx)?;
    crate::finish::rr3_stage_act(ports, args.caps, args.plan, turn, cancel, ctx)?;
    crate::finish::rr3_stage_verify(ports, args.plan, turn, cancel, args.trace, ctx)
}

/// 文本输入轮直接跳过 ASR 端口（用户已给文本）；语音轮走原 ASR 阶段。
fn rr3_stage_asr_input<P: Rr3TurnPorts>(
    ports: &mut P,
    args: &Rr3Args<'_>,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    if let Some(text) = args.text {
        rr3_emit_plan(ports, Rr3Stage::Asr, Rr3Plan::Skipped);
        ctx.text = String::from(text);
        return rr3_feed(ports, turn, cancel, Rr3TurnEvent::AsrDone);
    }
    rr3_stage_asr(ports, args.plan, turn, cancel, args.pcm, ctx)
}

fn rr3_stage_asr<P: Rr3TurnPorts>(
    ports: &mut P,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    pcm: &[u8],
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    match plan.asr {
        Rr3Plan::Run => rr3_asr_run(ports, turn, cancel, pcm, ctx)?,
        other => {
            rr3_emit_plan(ports, Rr3Stage::Asr, other);
            ctx.text = String::new();
        }
    }
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::AsrDone)
}

#[cfg(feature = "cloud")]
fn rr3_asr_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    pcm: &[u8],
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let stage = Rr3Stage::Asr;
    ports.emit(Rr3RunEvent::StageStart(stage));
    let text = rr3_drive(turn, ports, cancel, stage, true, |p, b| {
        p.asr(pcm, b, cancel)
    })?;
    if text.is_empty() {
        return Err(rr3_fail_now(ports, turn, stage, Rr3ErrorCode::NoSpeech));
    }
    ctx.text = text;
    Ok(())
}

#[cfg(not(feature = "cloud"))]
fn rr3_asr_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    pcm: &[u8],
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let _ = (turn, cancel, pcm, ctx);
    rr3_emit_plan(ports, Rr3Stage::Asr, Rr3Plan::Unsupported);
    Ok(())
}

fn rr3_stage_think<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    match plan.intent {
        Rr3Plan::Run => rr3_intent_run(ports, turn, cancel, ctx)?,
        other => {
            rr3_emit_plan(ports, Rr3Stage::Intent, other);
            ctx.acts = Rr3ActSet::empty();
        }
    }
    if caps.action_phase == Rr3ActionPhase::Intent {
        rr3_actions(ports, caps.action_phase, plan, turn, cancel, ctx)?;
    }
    rr3_llm_stage(ports, plan, turn, cancel, ctx)?;
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::IntentDone)
}

#[cfg(feature = "cloud")]
fn rr3_intent_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let stage = Rr3Stage::Intent;
    ports.emit(Rr3RunEvent::StageStart(stage));
    let text = ctx.text.clone();
    ctx.acts = rr3_drive(turn, ports, cancel, stage, true, |p, b| {
        p.intent(&text, b, cancel)
    })?;
    Ok(())
}

#[cfg(not(feature = "cloud"))]
fn rr3_intent_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let _ = (turn, cancel, ctx);
    rr3_emit_plan(ports, Rr3Stage::Intent, Rr3Plan::Unsupported);
    Ok(())
}

fn rr3_llm_stage<P: Rr3TurnPorts>(
    ports: &mut P,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    match plan.llm {
        Rr3Plan::Run => rr3_llm_run(ports, turn, cancel, ctx),
        _ => {
            ports.emit(Rr3RunEvent::StageUnsupported(Rr3Stage::Intent));
            ctx.reply = String::new();
            Ok(())
        }
    }
}

#[cfg(feature = "cloud")]
fn rr3_llm_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let stage = Rr3Stage::Intent;
    let text = ctx.text.clone();
    let reply = rr3_drive(turn, ports, cancel, stage, true, |p, b| {
        p.llm(&text, b, cancel)
    })?;
    if reply.is_empty() {
        return Err(rr3_fail_now(ports, turn, stage, Rr3ErrorCode::ParseError));
    }
    ctx.reply = reply;
    Ok(())
}

#[cfg(not(feature = "cloud"))]
fn rr3_llm_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let _ = (turn, cancel, ctx);
    ports.emit(Rr3RunEvent::StageUnsupported(Rr3Stage::Intent));
    Ok(())
}

pub(crate) fn rr3_actions<P: Rr3TurnPorts>(
    ports: &mut P,
    phase: Rr3ActionPhase,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    if plan.act != Rr3Plan::Run || ctx.acts_done {
        return Ok(());
    }
    if ctx.acts.rr3_as_slice().is_empty() {
        ctx.acts_done = true;
        ports.emit(Rr3RunEvent::StageSkipped(Rr3Stage::Act));
        return Ok(());
    }
    ports.emit(Rr3RunEvent::ActionPhase(phase));
    ports.emit(Rr3RunEvent::StageStart(Rr3Stage::Act));
    rr3_actions_call(ports, turn, cancel, ctx.acts)?;
    ctx.acts_done = true;
    Ok(())
}

#[cfg(feature = "act")]
fn rr3_actions_call<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    set: Rr3ActSet,
) -> Result<(), Rr3Stop> {
    rr3_drive(turn, ports, cancel, Rr3Stage::Act, false, |p, _b| {
        p.actions(set.rr3_as_slice(), cancel)
    })?;
    Ok(())
}

#[cfg(not(feature = "act"))]
fn rr3_actions_call<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    set: Rr3ActSet,
) -> Result<(), Rr3Stop> {
    let _ = (turn, cancel, set);
    rr3_emit_plan(ports, Rr3Stage::Act, Rr3Plan::Unsupported);
    Ok(())
}

fn rr3_stage_speak<P: Rr3TurnPorts>(
    ports: &mut P,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let pcm_ms = match plan.tts {
        Rr3Plan::Run => rr3_tts_run(ports, turn, cancel, ctx)?,
        other => {
            rr3_emit_plan(ports, Rr3Stage::Tts, other);
            0
        }
    };
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::TtsDone)?;
    match plan.play {
        Rr3Plan::Run => rr3_play_run(ports, turn, cancel, trace, pcm_ms, ctx),
        other => {
            rr3_emit_plan(ports, Rr3Stage::Play, other);
            Ok(())
        }
    }
}

#[cfg(feature = "cloud")]
fn rr3_tts_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<u32, Rr3Stop> {
    let stage = Rr3Stage::Tts;
    ports.emit(Rr3RunEvent::StageStart(stage));
    if ctx.reply.is_empty() {
        return Err(rr3_fail_now(
            ports,
            turn,
            stage,
            Rr3ErrorCode::TtsUnsupported,
        ));
    }
    let unit = ctx.reply.clone();
    let ms = rr3_drive(turn, ports, cancel, stage, true, |p, b| {
        p.tts(&unit, b, cancel)
    })?;
    if ms == 0 {
        return Err(rr3_fail_now(
            ports,
            turn,
            stage,
            Rr3ErrorCode::TtsUnsupported,
        ));
    }
    Ok(ms)
}

#[cfg(not(feature = "cloud"))]
fn rr3_tts_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<u32, Rr3Stop> {
    let _ = (turn, cancel, ctx);
    rr3_emit_plan(ports, Rr3Stage::Tts, Rr3Plan::Unsupported);
    Ok(0)
}

#[cfg(feature = "play")]
fn rr3_play_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    pcm_ms: u32,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let now = ports.clock_ms();
    let deadline = now.saturating_add(PLAY_BUDGET_MS);
    turn.extend_deadline(deadline);
    cancel.set_deadline(deadline);
    let stage = Rr3Stage::Play;
    ports.emit(Rr3RunEvent::StageStart(stage));
    ctx.play_started = true;
    let ack = rr3_drive(turn, ports, cancel, stage, false, |p, _b| {
        p.play(trace, 0, 1, pcm_ms, cancel)
    })?;
    ports.emit(Rr3RunEvent::PlayAck(ack));
    match ack {
        Rr3PlayAck::Played | Rr3PlayAck::Queued => {
            ctx.played_ms = pcm_ms;
            ctx.play_started = false;
            Ok(())
        }
        Rr3PlayAck::Stopped => {
            cancel.cancel(Rr3CancelReason::User);
            Err(Rr3Stop::Cancelled(Rr3CancelReason::User))
        }
        Rr3PlayAck::Timeout => Err(rr3_fail_now(ports, turn, stage, Rr3ErrorCode::PlaybackFail)),
    }
}

#[cfg(not(feature = "play"))]
fn rr3_play_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    pcm_ms: u32,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    let _ = (turn, cancel, trace, pcm_ms, ctx);
    rr3_emit_plan(ports, Rr3Stage::Play, Rr3Plan::Unsupported);
    Ok(())
}

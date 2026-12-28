// SPDX-License-Identifier: Apache-2.0
//! 收尾阶段（§0.18.4）：动作相位 Say、效果核验与终态推进；与 stages.rs 分层
//! 仅按职责拆分，共享同一 FSM/事件口径。

use rr_dialog_mech::{Rr3Stage, Rr3Turn, Rr3TurnEvent};

use crate::cancel::Rr3CancelToken;
use crate::caps::{Rr3ActionPhase, Rr3Plan, Rr3StagePlan, Rr3TurnCaps};
#[cfg(feature = "verify")]
use crate::drive::rr3_drive;
use crate::drive::Rr3Stop;
#[cfg(feature = "verify")]
use crate::ports::Rr3RunEvent;
#[cfg(feature = "verify")]
use crate::ports::Rr3VerifyReq;
use crate::ports::{Rr3TurnPorts, Rr3VerifyAck};
use crate::run::{rr3_emit_plan, rr3_feed, Rr3Ctx};
use crate::stages::rr3_actions;

pub(crate) fn rr3_stage_act<P: Rr3TurnPorts>(
    ports: &mut P,
    caps: &Rr3TurnCaps,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::PlayDone)?;
    if plan.act != Rr3Plan::Run {
        rr3_emit_plan(ports, Rr3Stage::Act, plan.act);
    } else if caps.action_phase == Rr3ActionPhase::Say && !ctx.acts_done {
        rr3_actions(ports, Rr3ActionPhase::Say, plan, turn, cancel, ctx)?;
    }
    rr3_feed(ports, turn, cancel, Rr3TurnEvent::ActDone)
}

pub(crate) fn rr3_stage_verify<P: Rr3TurnPorts>(
    ports: &mut P,
    plan: &Rr3StagePlan,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    ctx: &mut Rr3Ctx,
) -> Result<(), Rr3Stop> {
    if plan.verify != Rr3Plan::Run {
        rr3_emit_plan(ports, Rr3Stage::Complete, plan.verify);
        return rr3_feed(ports, turn, cancel, Rr3TurnEvent::VerifySkipped);
    }
    let ack = rr3_verify_run(ports, turn, cancel, trace, ctx)?;
    match ack {
        Rr3VerifyAck::Verified => rr3_feed(ports, turn, cancel, Rr3TurnEvent::VerifyOk),
        Rr3VerifyAck::Skipped => rr3_feed(ports, turn, cancel, Rr3TurnEvent::VerifySkipped),
    }
}

#[cfg(feature = "verify")]
fn rr3_verify_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    ctx: &mut Rr3Ctx,
) -> Result<Rr3VerifyAck, Rr3Stop> {
    let stage = Rr3Stage::Complete;
    ports.emit(Rr3RunEvent::StageStart(stage));
    let req = Rr3VerifyReq {
        trace,
        acts: ctx.acts.rr3_as_slice().len() as u8,
    };
    let ack = rr3_drive(turn, ports, cancel, stage, false, |p, _b| {
        p.verify(&req, cancel)
    })?;
    Ok(ack)
}

#[cfg(not(feature = "verify"))]
fn rr3_verify_run<P: Rr3TurnPorts>(
    ports: &mut P,
    turn: &mut Rr3Turn,
    cancel: &Rr3CancelToken,
    trace: u64,
    ctx: &mut Rr3Ctx,
) -> Result<Rr3VerifyAck, Rr3Stop> {
    let _ = (turn, cancel, trace, ctx);
    rr3_emit_plan(ports, Rr3Stage::Complete, Rr3Plan::Unsupported);
    Ok(Rr3VerifyAck::Skipped)
}

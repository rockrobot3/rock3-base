// SPDX-License-Identifier: Apache-2.0
//! 收尾阶段（§0.18.4）：动作相位 Say、效果核验与终态推进；与 stages.rs 分层
//! 仅按职责拆分，共享同一 FSM/事件口径。

use rr_dialog_mech::{Rr3Stage, Rr3TurnEvent};

use crate::caps::{Rr3ActionPhase, Rr3Plan, Rr3StagePlan, Rr3TurnCaps};
#[cfg(feature = "verify")]
use crate::drive::rr3_drive;
use crate::drive::Rr3Stop;
#[cfg(feature = "verify")]
use crate::ports::Rr3RunEvent;
#[cfg(feature = "verify")]
use crate::ports::Rr3VerifyReq;
use crate::ports::{Rr3TurnPorts, Rr3VerifyAck};
use crate::run::{rr3_emit_plan, rr3_feed};
use crate::stages::{rr3_actions, Rr3StageIo};

pub(crate) fn rr3_stage_act<P: Rr3TurnPorts>(
    io: &mut Rr3StageIo<'_, P>,
    caps: &Rr3TurnCaps,
    plan: &Rr3StagePlan,
) -> Result<(), Rr3Stop> {
    rr3_feed(io.ports, io.turn, io.cancel, Rr3TurnEvent::PlayDone)?;
    if plan.act != Rr3Plan::Run {
        rr3_emit_plan(io.ports, Rr3Stage::Act, plan.act);
    } else if caps.action_phase == Rr3ActionPhase::Say && !io.ctx.acts_done {
        rr3_actions(io, Rr3ActionPhase::Say, plan)?;
    }
    rr3_feed(io.ports, io.turn, io.cancel, Rr3TurnEvent::ActDone)
}

pub(crate) fn rr3_stage_verify<P: Rr3TurnPorts>(
    io: &mut Rr3StageIo<'_, P>,
    plan: &Rr3StagePlan,
    trace: u64,
) -> Result<(), Rr3Stop> {
    if plan.verify != Rr3Plan::Run {
        rr3_emit_plan(io.ports, Rr3Stage::Complete, plan.verify);
        return rr3_feed(io.ports, io.turn, io.cancel, Rr3TurnEvent::VerifySkipped);
    }
    let ack = rr3_verify_run(io, trace)?;
    match ack {
        Rr3VerifyAck::Verified => rr3_feed(io.ports, io.turn, io.cancel, Rr3TurnEvent::VerifyOk),
        Rr3VerifyAck::Skipped => {
            rr3_feed(io.ports, io.turn, io.cancel, Rr3TurnEvent::VerifySkipped)
        }
    }
}

#[cfg(feature = "verify")]
fn rr3_verify_run<P: Rr3TurnPorts>(
    io: &mut Rr3StageIo<'_, P>,
    trace: u64,
) -> Result<Rr3VerifyAck, Rr3Stop> {
    let stage = Rr3Stage::Complete;
    io.ports.emit(Rr3RunEvent::StageStart(stage));
    let req = Rr3VerifyReq {
        trace,
        acts: io.ctx.acts.rr3_as_slice().len() as u8,
    };
    let ack = rr3_drive(io.turn, io.ports, io.cancel, stage, false, |p, _b| {
        p.verify(&req, io.cancel)
    })?;
    Ok(ack)
}

#[cfg(not(feature = "verify"))]
fn rr3_verify_run<P: Rr3TurnPorts>(
    io: &mut Rr3StageIo<'_, P>,
    trace: u64,
) -> Result<Rr3VerifyAck, Rr3Stop> {
    let _ = trace;
    rr3_emit_plan(io.ports, Rr3Stage::Complete, Rr3Plan::Unsupported);
    Ok(Rr3VerifyAck::Skipped)
}

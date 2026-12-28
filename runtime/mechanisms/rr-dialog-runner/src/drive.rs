// SPDX-License-Identifier: Apache-2.0
//! 阶段驱动循环（§0.18.4.2）：FSM 唯一决定重试，端口单次尝试；每次调用前查
//! 取消/计算预算，失败喂 on_fail 后按退避等待（等待期可取消）。

use rr_cloud_proto::Rr3ErrKind;
use rr_dialog_mech::{Rr3CancelReason, Rr3ErrorCode, Rr3Stage, Rr3Turn, Rr3TurnState, Rr3TurnTick};

use crate::cancel::Rr3CancelToken;
use crate::err::{rr3_budget, rr3_map_err, RR3_BACKOFF_MS};
use crate::ports::{Rr3PortErr, Rr3RunEvent, Rr3TurnPorts};

/// 阶段终止原因（失败或取消，最终由运行器落终态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3Stop {
    Failed(Rr3ErrorCode),
    Cancelled(Rr3CancelReason),
}

/// 驱动单阶段端口：重试/退避/取消/deadline 全在此收口。
pub fn rr3_drive<T, P: Rr3TurnPorts>(
    turn: &mut Rr3Turn,
    ports: &mut P,
    cancel: &Rr3CancelToken,
    stage: Rr3Stage,
    cloud: bool,
    mut op: impl FnMut(&mut P, u32) -> Result<T, Rr3PortErr>,
) -> Result<T, Rr3Stop> {
    loop {
        let budget = rr3_call_budget(turn, ports, cancel, stage, cloud)?;
        let res = op(ports, budget);
        let done = ports.clock_ms();
        match res {
            Ok(val) => {
                rr3_after_ok(turn, cancel, done)?;
                return Ok(val);
            }
            Err(e) => rr3_retry_or_stop(turn, ports, cancel, stage, e)?,
        }
    }
}

fn rr3_call_budget<P: Rr3TurnPorts>(
    turn: &mut Rr3Turn,
    ports: &P,
    cancel: &Rr3CancelToken,
    stage: Rr3Stage,
    cloud: bool,
) -> Result<u32, Rr3Stop> {
    let now = ports.clock_ms();
    if let Some(reason) = cancel.poll(now) {
        return Err(Rr3Stop::Cancelled(reason));
    }
    let budget = rr3_budget(turn, now, stage, cloud);
    if budget == 0 {
        return Err(rr3_deadline(turn, cancel, now));
    }
    Ok(budget)
}

fn rr3_after_ok(turn: &mut Rr3Turn, cancel: &Rr3CancelToken, now: u64) -> Result<(), Rr3Stop> {
    if let Some(reason) = cancel.poll(now) {
        return Err(Rr3Stop::Cancelled(reason));
    }
    match turn.tick(now) {
        Rr3TurnTick::Failed(code) => Err(Rr3Stop::Failed(code)),
        Rr3TurnTick::Cancelled(reason) => Err(Rr3Stop::Cancelled(reason)),
        Rr3TurnTick::Idle | Rr3TurnTick::Retry => Ok(()),
    }
}

fn rr3_retry_or_stop<P: Rr3TurnPorts>(
    turn: &mut Rr3Turn,
    ports: &mut P,
    cancel: &Rr3CancelToken,
    stage: Rr3Stage,
    e: Rr3PortErr,
) -> Result<(), Rr3Stop> {
    let now = ports.clock_ms();
    if let Some(reason) = cancel.poll(now) {
        return Err(Rr3Stop::Cancelled(reason));
    }
    let code = rr3_map_err(stage, e.kind);
    ports.emit(Rr3RunEvent::StageFail(stage, code));
    match turn.on_fail(code, now) {
        Ok(Rr3TurnState::Failed) => return Err(Rr3Stop::Failed(code)),
        Ok(_) => {}
        Err(_) => return Err(rr3_deadline(turn, cancel, now)),
    }
    ports.emit(Rr3RunEvent::StageRetry(stage, turn.attempts()));
    if let Err(we) = ports.wait_ms(RR3_BACKOFF_MS, cancel) {
        return Err(rr3_wait_stop(cancel, we));
    }
    Ok(())
}

fn rr3_deadline(turn: &mut Rr3Turn, cancel: &Rr3CancelToken, now: u64) -> Rr3Stop {
    cancel.cancel(Rr3CancelReason::Deadline);
    turn.cancel_with(Rr3CancelReason::Deadline, now);
    Rr3Stop::Cancelled(Rr3CancelReason::Deadline)
}

fn rr3_wait_stop(cancel: &Rr3CancelToken, e: Rr3PortErr) -> Rr3Stop {
    if let Some(reason) = cancel.reason() {
        return Rr3Stop::Cancelled(reason);
    }
    let reason = if e.kind == Rr3ErrKind::Timeout {
        Rr3CancelReason::Deadline
    } else {
        Rr3CancelReason::User
    };
    cancel.cancel(reason);
    Rr3Stop::Cancelled(reason)
}

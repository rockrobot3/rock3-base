// SPDX-License-Identifier: Apache-2.0
//! 统一取消 token（§0.18.4）：AtomicU8 记原因 + AtomicU32 记 deadline（32 位安全），
//! 端口在阻塞调用中轮询 `poll(now)`；首因生效、幂等。

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use rr_dialog_mech::Rr3CancelReason;

const RUNNING: u8 = 0;
const USER: u8 = 1;
const DEADLINE: u8 = 2;
const SHUTDOWN: u8 = 3;

/// 轮次取消 token：跨端口共享，无锁、无分配、no_std 可用。
pub struct Rr3CancelToken {
    state: AtomicU8,
    deadline_lo: AtomicU32,
}

impl Rr3CancelToken {
    pub fn new(now_ms: u64, budget_ms: u32) -> Self {
        let deadline = now_ms.wrapping_add(u64::from(budget_ms)) as u32;
        Self {
            state: AtomicU8::new(RUNNING),
            deadline_lo: AtomicU32::new(deadline),
        }
    }

    /// 播报预算重锚时同步放宽 token 截止（与 FSM deadline 同账）。
    pub fn set_deadline(&self, deadline_ms: u64) {
        self.deadline_lo
            .store(deadline_ms as u32, Ordering::Release);
    }

    /// 外部取消（用户打断/关闭）；已取消返回 false（首因保留）。
    pub fn cancel(&self, reason: Rr3CancelReason) -> bool {
        let val = rr3_reason_val(reason);
        self.state
            .compare_exchange(RUNNING, val, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// 轮询：返回取消原因；首次越过 deadline 自动落 Deadline。
    pub fn poll(&self, now_ms: u64) -> Option<Rr3CancelReason> {
        let cur = self.state.load(Ordering::Acquire);
        if cur != RUNNING {
            return Some(rr3_val_reason(cur));
        }
        if !rr3_past(now_ms, self.deadline_lo.load(Ordering::Acquire)) {
            return None;
        }
        match self
            .state
            .compare_exchange(RUNNING, DEADLINE, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Some(Rr3CancelReason::Deadline),
            Err(v) => Some(rr3_val_reason(v)),
        }
    }

    pub fn reason(&self) -> Option<Rr3CancelReason> {
        let cur = self.state.load(Ordering::Acquire);
        (cur != RUNNING).then(|| rr3_val_reason(cur))
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.load(Ordering::Acquire) != RUNNING
    }

    /// 距 token 截止的剩余毫秒（0 表示已到期）。
    pub fn remain_ms(&self, now_ms: u64) -> u32 {
        let diff = self
            .deadline_lo
            .load(Ordering::Acquire)
            .wrapping_sub(now_ms as u32);
        if (diff as i32) <= 0 {
            0
        } else {
            diff
        }
    }
}

fn rr3_reason_val(reason: Rr3CancelReason) -> u8 {
    match reason {
        Rr3CancelReason::User => USER,
        Rr3CancelReason::Deadline => DEADLINE,
        Rr3CancelReason::Shutdown => SHUTDOWN,
    }
}

fn rr3_val_reason(val: u8) -> Rr3CancelReason {
    match val {
        USER => Rr3CancelReason::User,
        DEADLINE => Rr3CancelReason::Deadline,
        _ => Rr3CancelReason::Shutdown,
    }
}

fn rr3_past(now_ms: u64, deadline_lo: u32) -> bool {
    (now_ms as u32).wrapping_sub(deadline_lo) as i32 >= 0
}

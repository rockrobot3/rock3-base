// SPDX-License-Identifier: Apache-2.0
//! 对话轮次运行器核心（§0.18 R2-a）：端口注入、阶段规划、FSM 驱动、取消 token、
//! 重试/deadline/错误映射；host 与 ESP 共用同一实现，零线程/零网络/零 OS 依赖。

#![no_std]
extern crate alloc;

mod cancel;
mod caps;
mod drive;
mod err;
mod finish;
mod ports;
mod run;
mod stages;

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

pub use cancel::Rr3CancelToken;
pub use caps::{Rr3ActionPhase, Rr3BargeMode, Rr3Plan, Rr3StagePlan, Rr3TurnCaps};
pub use drive::{rr3_drive, Rr3Stop};
pub use err::{rr3_budget, rr3_map_err, RR3_BACKOFF_MS};
pub use ports::{
    Rr3ActSet, Rr3Action, Rr3PlayAck, Rr3PortErr, Rr3RunEvent, Rr3StopAck, Rr3TurnPorts,
    Rr3VerifyAck, Rr3VerifyReq,
};
pub use run::{
    rr3_run_text_budget, rr3_run_turn, rr3_run_turn_budget, rr3_run_turn_text, Rr3RunOutcome,
};

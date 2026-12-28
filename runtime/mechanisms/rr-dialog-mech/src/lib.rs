// SPDX-License-Identifier: Apache-2.0
//! 对话轮次机制核（S38）：chain-contract 的 no_std 实现。
//!
//! 轮次 FSM 只认契约表迁移；预算、取消、重试与错误分类全部由调用方注入时间，
//! 零 IO、零线程、零长睡。终态必达：Done/Failed/Cancelled 后拒绝继续迁移。

#![no_std]

#[cfg(test)]
extern crate std;

mod contract;
mod scenario;
mod turn;

pub use contract::*;
pub use scenario::*;
pub use turn::*;

#[cfg(test)]
mod tests;

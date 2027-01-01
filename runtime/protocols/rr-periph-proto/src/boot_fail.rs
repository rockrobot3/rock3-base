// SPDX-License-Identifier: Apache-2.0
//! 启动/起栈失败裁决与失败行形制（U26）：纯逻辑、零平台依赖，主机夹具与板侧共用。
//!
//! 铁律：必需任务失败 = `Halt`（结构性失败行含阶段/失败码/剩余堆/详情），
//! 可选服务失败 = `Degrade`（登记降级余量，健康面与 OTA 确认门据实拒绝）。

use std::fmt::Debug;

/// 失败任务角色：必需（起不来即停机）或可选（降级后继续）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3TaskRole {
    Required,
    Optional,
}

/// 起栈失败裁决结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3BootDecision {
    Halt(String),
    Degrade(&'static str),
}

/// 结构性失败行唯一形制：`stage=<阶段> code=<失败码> free=<剩余堆>B detail=<人读原因>`。
pub fn rr3_fail_line(stage: &str, code: &str, free_heap: u32, detail: &str) -> String {
    format!("stage={stage} code={code} free={free_heap}B detail={detail}")
}

/// 任务起栈失败分类：必需 → 停机行；可选 → 降级登记名。
pub fn rr3_spawn_fail<E: Debug>(
    role: Rr3TaskRole,
    stage: &str,
    code: &'static str,
    free_heap: u32,
    err: E,
) -> Rr3BootDecision {
    match role {
        Rr3TaskRole::Required => Rr3BootDecision::Halt(rr3_fail_line(
            stage,
            code,
            free_heap,
            &format!("起栈失败: {err:?}"),
        )),
        Rr3TaskRole::Optional => Rr3BootDecision::Degrade(code),
    }
}

#[cfg(test)]
mod tests;

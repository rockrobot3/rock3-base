// SPDX-License-Identifier: Apache-2.0
//! 校验⑩ 内存预算：栈直加与可用堆两侧判据（F-13 堆账不并栈）。

use crate::profile::model::Rr3Budget;

/// 校验⑩ 判据实体（批N2 n2c-v10，全案 §5 判据⑩ / F-13 / ADR-0021 修订 3）：
/// - ⑩-a `Σ task_stack_bytes ≤ [supplies.budget].task_stack_budget_bytes`
/// - ⑩-b `Σ heap_peak_bytes ≤ heap_total_bytes − heap_reserved_bytes`（可用堆 =
///   平台堆 − 常驻——F-13：UART2_TX_RING/AUDIO_Q_CAP/渲染缓冲/批N4 板侧配置
///   全是堆账，只加总栈会击穿半边）
///
/// `not_applicable = true`（host 档显式不适用）⇒ 绿（parse 层分档自洽已保证 host
/// 档 not_applicable 必真且三数键不并存）。fail-closed 逐条点名：栈超与堆超各一条、
/// 各自点名判据号与两侧数值——F-13 形状（堆值不计栈）下只红 ⑩-b 不级联 ⑩-a。
/// 分子是**件级直加**非每实例扩算（assemble.rs 头注同源：件全部实例共享一个任务
/// 栈/一条堆账）；输入由装载链对扫描成功的件直加，坏形件不进加总（可见面 =
/// assemble_broken 点名，不 claim 全覆盖，同校验⑨ 诚实注记）。
pub(crate) fn rr3_memory_budget(
    stack_sum: i64,
    heap_sum: i64,
    budget: &Rr3Budget,
    tier: &str,
) -> Vec<String> {
    let mut errs = Vec::new();
    if budget.not_applicable {
        return errs;
    }
    rr3_budget_cmp(stack_sum, heap_sum, budget, tier, &mut errs);
    errs
}

fn rr3_budget_cmp(
    stack_sum: i64,
    heap_sum: i64,
    budget: &Rr3Budget,
    tier: &str,
    errs: &mut Vec<String>,
) {
    if stack_sum > budget.task_stack_budget_bytes {
        errs.push(format!(
            "内存预算超限（校验⑩-a，{tier} 档）：Σ task_stack_bytes = {stack_sum} B > task_stack_budget_bytes = {} B（分子为件级直加非每实例扩算，分母住 [supplies].budget——ADR-0021 修订 3 三份数据三个主人）",
            budget.task_stack_budget_bytes
        ));
    }
    let heap_available = budget.heap_total_bytes - budget.heap_reserved_bytes;
    if heap_sum > heap_available {
        errs.push(format!(
            "内存预算超限（校验⑩-b，{tier} 档）：Σ heap_peak_bytes = {heap_sum} B > 可用堆 {heap_available} B（heap_total_bytes = {} − 常驻 heap_reserved_bytes = {}；F-13：渲染缓冲/队列/板侧配置全是堆账，只加总栈会击穿半边）",
            budget.heap_total_bytes, budget.heap_reserved_bytes
        ));
    }
}

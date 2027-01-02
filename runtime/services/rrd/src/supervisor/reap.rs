// SPDX-License-Identifier: Apache-2.0
//! 扫尸与到期执行：try_wait 收集、终态记账与到期计划重起。

use std::collections::BTreeMap;
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::job::Rr3SpawnJob;
use super::schedule::{rr3_absorb_exit, Rr3ExitCause};
use super::spawn::{rr3_boot_spawn, Rr3SpawnCtx};
use crate::daemon::rr3_now_ms;
use crate::registry::{Rr3RestartPlan, RrdRegistry};
use crate::{rr3_lock, rr3_log};

/// 扫尸（E-5 每轮的第二段）。**先收集 `(name, status)` 再处理**：`iter_mut` 里不许 `remove`。
///
/// 退出码是 owned 模块死因的**唯一权威**：`abort` 走 signal(6)、`kill -9` 走 signal(9)，
/// 两者都不可能被误读成"体面退场"——这正是 conn 那一路看不见的（见 A-6）。
pub(super) fn rr3_reap(
    shared: &Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    jobs: &BTreeMap<String, Rr3SpawnJob>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
) {
    let exited = rr3_reap_scan(children);
    for (name, status) in exited {
        // 先把 handle 交出来：之后无论走哪条分支，这个 pid 都不再是"我的活"（绝不留僵尸，
        // 也绝不让下一轮把它当还活着的进程重复收一次）。
        let _ = children.remove(&name);
        super::children::rr3_sup_child_gone(&name);
        let clean = status.success();
        // 内部账不一致（children 有、jobs 无）只可能是代码缺陷；点名跳过而不是 panic
        // 打穿监督核——一个模块的账错不该拖垮全部模块的收尸/重启。
        let Some(job) = jobs.get(&name) else {
            rr3_log(&format!(
                "收尸跳过 {name}：children 有句柄但 jobs 无记录（内部账不一致，请查 spawn 链） scope=supervisor stage=reap code=ledger_mismatch"
            ));
            continue;
        };
        // 硬规矩：先 `let` 绑结果。记账 + 相位 + 广播**只在这一次**发生——owned 的模块，
        // conn 那一路已把相位/记账/广播三件事全让了出来（`Rr3Death::DeferredToExitStatus`）。
        let status = status.to_string();
        let verdict = rr3_lock(shared).rr3_reg_child_exit(&job.facts, clean, rr3_now_ms(t0));
        rr3_absorb_exit(shared, &name, Rr3ExitCause::Exit(&status), verdict, due);
    }
}

/// 扫尸收集：`try_wait` 非阻塞，`Ok(None)` = 还活着；`Err` 只可能是 ECHILD 这类"没得收"，跳过。
fn rr3_reap_scan(children: &mut BTreeMap<String, Child>) -> Vec<(String, ExitStatus)> {
    let mut exited: Vec<(String, ExitStatus)> = Vec::new();
    for (name, child) in children.iter_mut() {
        if let Ok(Some(status)) = child.try_wait() {
            exited.push((name.clone(), status));
        }
    }
    exited
}

/// 到期表摘取：取出已到期计划，未到期项原样保留。
fn rr3_due_ready(due: &mut Vec<(Instant, Rr3RestartPlan)>) -> Vec<Rr3RestartPlan> {
    let now = Instant::now();
    let mut ready = Vec::new();
    due.retain(|(at, p)| {
        if *at <= now {
            ready.push(p.clone());
            false
        } else {
            true
        }
    });
    ready
}

/// 到期执行。**退避不是睡眠**：这里只问"到点了没有"，从不 sleep（E-4）。
pub(super) fn rr3_fire_due(
    ctx: &Rr3SpawnCtx<'_>,
    jobs: &BTreeMap<String, Rr3SpawnJob>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
) -> bool {
    if due.is_empty() {
        return false;
    }
    let mut spawned = false;
    let ready = rr3_due_ready(due);
    for plan in ready {
        // 硬规矩：`rr3_reg_live` 先 `let` 绑，绝不写进被匹配表达式/守卫（文件头那段）。
        // 这一问挡住的是"外来模块自己回来了"那一格（A-5② 的同名窗口）：判死到到期之间它若
        // 重新注册并喂了狗，再起一份就是拿同名注册去撞 EBUSY。
        let live = rr3_lock(ctx.shared).rr3_reg_live(&plan.name);
        if live {
            rr3_log(&format!(
                "取消重启 {}：已有在册实例（丢弃 attempt={} delay_ms={} 的旧计划） scope=supervisor stage=restart code=already_live",
                plan.name, plan.attempt, plan.delay_ms
            ));
            continue;
        }
        // E-1：**只有本守护起的进程才 spawn 回来**。`jobs` 是"我能起谁"的全集，
        // 判据就是这一条查询（外来模块的计划在这里被跳过，连它的 entry 都不碰）。
        // 这里不"统一"成"照 plan.entry 硬起"：那要求 rrd 知道该给外来进程注入什么身份（E-2）。
        let Some(job) = jobs.get(&plan.name).cloned() else {
            rr3_log(&format!(
                "跳过重启 {}：不是本守护起的进程（attempt={} delay_ms={}） scope=supervisor stage=restart code=foreign",
                plan.name, plan.attempt, plan.delay_ms
            ));
            continue;
        };
        rr3_boot_spawn(ctx, children, due, &job, plan.attempt, plan.holds);
        spawned = true;
    }
    spawned
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 到期执行的两条"不重启"路（批774）：取消（已有在册实例）与跳过（外来模块）
    /// 都必须把被丢弃计划的 `attempt/delay_ms` 带进日志——只给名字时读日志无法
    /// 判断丢的是哪一轮、等多久的计划。
    #[test]
    fn fire_due_skip_note() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
        let bus = PathBuf::from("/tmp/rr3-skip.sock");
        let ctx = Rr3SpawnCtx {
            shared: &shared,
            t0: Instant::now(),
            bus_path: &bus,
            boot_role: "sim",
        };
        let name = format!("rr3-skip{}", std::process::id());
        let plan = Rr3RestartPlan {
            name: name.clone(),
            attempt: 3,
            delay_ms: 40,
            entry: "/bin/true".into(),
            holds: 0,
        };
        let mut due = vec![(Instant::now(), plan)];
        let jobs = BTreeMap::new();
        let mut children = BTreeMap::new();
        rr3_fire_due(&ctx, &jobs, &mut children, &mut due);
        assert!(due.is_empty(), "到期项必须被处理（不得滞留）");
        let lines = crate::rr3_log_query(&format!("跳过重启 {name}"), 1);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("attempt=3") && l.contains("delay_ms=40")),
            "跳过行须带被丢弃计划的计划面: {lines:?}"
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
//! 到期表与终态落点：退避计划、低电重试与收尸后的广播记账。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::RR3_LOW_POWER_RETRY_MS;
use crate::daemon::rr3_state_frame;
use crate::registry::{
    rr3_cap_note, rr3_phase_for_exit, Rr3ChildExit, Rr3RestartPlan, RrdRegistry,
};
use crate::{rr3_lock, rr3_log};

/// 到期表（E-4）：`(起它的时刻, 计划)`。`Instant::now() + Duration::from_millis(delay_ms)` 在
/// `delay_ms == u64::MAX`（`rr3_charge` 的饱和值，语义"永不重启"）时会溢出 → 必须 `checked_add`，
/// 取不到就打 E-4 那句并丢弃——**不许**在这里改回 `sleep`，也不许 `unwrap`。
pub(super) fn rr3_schedule_due(due: &mut Vec<(Instant, Rr3RestartPlan)>, plan: Rr3RestartPlan) {
    let Some(at) = Instant::now().checked_add(Duration::from_millis(plan.delay_ms)) else {
        rr3_log(&format!(
            "退避不可表示（delay_ms={} attempt={}），视为永久停止 {}",
            plan.delay_ms, plan.attempt, plan.name
        ));
        return;
    };
    due.push((at, plan));
}

/// 低电拒绝时重建的到期计划：名字/第几次/入口原样，延迟换成固定重试间隔，
/// `holds` 记被拒次数（打点限流用）。只改"什么时候再问"，不动重启预算
/// （被拒的一次不记账）。
pub(super) fn rr3_low_power_retry(
    name: &str,
    attempt: u32,
    entry: &str,
    holds: u32,
) -> Rr3RestartPlan {
    Rr3RestartPlan {
        name: name.to_string(),
        attempt,
        delay_ms: RR3_LOW_POWER_RETRY_MS,
        entry: entry.to_string(),
        holds: holds.saturating_add(1),
    }
}

/// 终态原因（批528）：收尸（子进程退出码）与起进程失败共用同一落点，但读者要能
/// 一眼分清"进程退出了"与"进程根本没起来"——旧实现把后者塞进 `status=`，打出来
/// 是"未注册即退出 status=起进程失败: …"，语义自相矛盾。类型化后两种形状各有文案。
pub(super) enum Rr3ExitCause<'a> {
    /// 子进程退出码（`status.to_string()`，如 `exit status: 1` / `signal: 6 (SIGABRT)`）
    Exit(&'a str),
    /// 起进程失败的错误详情（不含"起进程失败"前缀，由文案自加）
    Spawn(&'a str),
}

impl Rr3ExitCause<'_> {
    /// 崩溃行前缀。起进程失败那一拍若条目仍在册（并发重注册），收尸判定仍按崩溃
    /// 处理——文案同样要说出"没起来"，而不是伪造成退出码。
    fn crash_note(&self) -> String {
        match self {
            Self::Exit(s) => format!("子进程退出 status={s}"),
            Self::Spawn(e) => format!("起进程失败: {e}"),
        }
    }

    /// 未注册分支：前者是"进程起来了但没注册"，后者是"进程没起来"，不可混写。
    /// 后者不写"重启"二字：同一文案也用于 **boot 首拍**的起进程失败，那时根本没发生过
    /// 重启，写"重启起进程失败"会把排障引向不存在的前一次（批617）。
    fn early_note(&self, name: &str) -> String {
        match self {
            Self::Exit(s) => format!("{name} 未注册即退出 status={s}（无 state 可广播）"),
            Self::Spawn(e) => {
                format!("{name} 起进程失败: {e}（无 state 可广播，本次已计入崩溃预算）")
            }
        }
    }

    /// 静默分支：本世账已由别人记过，原因照实回显。
    fn silent_note(&self, name: &str) -> String {
        match self {
            Self::Exit(s) => format!("{name} 子进程退出 status={s}，终态已有人记过"),
            Self::Spawn(e) => format!("{name} 起进程失败: {e}，终态已有人记过"),
        }
    }
}

/// 一个终态的**唯一**落点：广播（若该广播）、点名理由的日志、计划进到期表。
/// 收尸那一路与"起进程失败"那一路共用它（两条路只是 [`Rr3ExitCause`] 不同）。
///
/// 锁纪律就在下面第一行：`verdict` 由调用方 `let` 绑好后传进来，本函数体内每次
/// `rr3_lock` 都单独成句，臂内不再取第二把锁。
/// 崩溃收尸（自 [`rr3_absorb_exit`] 抽出）：相位广播 → 降级传播 → 计划原样带回。
fn rr3_absorb_crash(
    shared: &Arc<Mutex<RrdRegistry>>,
    name: &str,
    note: &str,
    src_task: u64,
    clean_exit: bool,
    plan: Option<Rr3RestartPlan>,
) -> Option<Rr3RestartPlan> {
    let phase = rr3_phase_for_exit(clean_exit);
    // E-9：这里的排除项是 `src_task`（它的 tx 已是 None，排除属形式，与 expire 那一路
    // 同形）；conn 收尾那一路排的是 `RR3_TASK_RRD`（等于不排除）。两种口径是**已知**的
    // 第三/第四种口径，归 Task 13 的 A-3 文档化，此处不"统一"——统一成哪一种都无判据支持。
    let n = crate::registry::rr3_reg_with(shared, |g| {
        g.rr3_reg_fanout(rr3_state_frame(name, phase, src_task), src_task)
    });
    rr3_log(&format!(
        "{name} {note} → 广播 {phase} 到 {n} 个连接{} scope=supervisor stage=exit code=crash",
        rr3_restart_note(&plan)
    ));
    // ADR-0009 裁定 3：本路刚记完收尸账（`rr3_reg_child_exit` 已置 Failed），死者若是
    // 某能力的提供者且再无人在位 → 下游逐个置 Degraded 并广播。EarlyExit / Silent
    // 两路不传播：前者从未注册过，后者的死亡已由别人记过、传播也归那一拍。
    // 降级广播由 `daemon::rr3_fan_degraded` 单点承担（批631：conn 收尾 / 收尸 /
    // watchdog 到期三路共用；ADR-0009 实施补裁① 要求依赖者自己也收到 degraded 帧）。
    let degraded = rr3_lock(shared).rr3_reg_degrade(name);
    crate::daemon::rr3_fan_degraded(shared, name, degraded);
    plan
}

pub(super) fn rr3_absorb_exit(
    shared: &Arc<Mutex<RrdRegistry>>,
    name: &str,
    cause: Rr3ExitCause<'_>,
    verdict: Rr3ChildExit,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
) {
    let (plan, silent) = match verdict {
        Rr3ChildExit::Crashed {
            src_task,
            clean_exit,
            plan,
        } => {
            let note = cause.crash_note();
            (
                rr3_absorb_crash(shared, name, &note, src_task, clean_exit, plan),
                false,
            )
        }
        Rr3ChildExit::EarlyExit { plan } => {
            rr3_log(&format!(
                "{}{} scope=supervisor stage=exit code=early_exit",
                cause.early_note(name),
                rr3_restart_note(&plan)
            ));
            (plan, false)
        }
        Rr3ChildExit::Silent => {
            rr3_log(&format!(
                "{} scope=supervisor stage=exit code=silent",
                cause.silent_note(name)
            ));
            (None, true)
        }
    };
    if let Some(p) = plan {
        rr3_schedule_due(due, p);
    } else if !silent {
        // 硬规矩：`rr3_reg_cap_streak` 先 `let` 绑，**绝不写进 match 守卫/if let**
        // （临时 guard 会延寿到整个语句结束，日志是锁内 I/O 门禁止的形状）。
        // Silent = 终态已有人记过（watchdog/conn），"停止重启"由记过的那一路点名，
        // 此处不得重复打印。
        let capped = rr3_lock(shared).rr3_reg_cap_streak(name);
        let Some(streak) = capped else { return };
        rr3_log(&rr3_cap_note(name, streak));
    }
}

/// 崩溃行的"去向"短语（纯函数）：会不会回来、第几次、延迟多少——同一行答完，
/// 读者不必回去查 manifest 的策略，也不必等到没有 spawn 行才发现"没有下一次了"。
fn rr3_restart_note(plan: &Option<Rr3RestartPlan>) -> String {
    match plan {
        Some(p) => format!("；计划第 {} 次重启（延迟 {}ms）", p.attempt, p.delay_ms),
        None => "；无重启计划".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 去向短语：有计划给次数与延迟，无计划明说不再拉起（两种形状各一条断言）。
    #[test]
    fn restart_note_shapes() {
        let p = Rr3RestartPlan {
            name: "rr3-x".into(),
            attempt: 2,
            delay_ms: 40,
            entry: "/bin/true".into(),
            holds: 0,
        };
        let s = rr3_restart_note(&Some(p));
        assert!(s.contains("第 2 次"), "{s}");
        assert!(s.contains("延迟 40ms"), "{s}");
        assert_eq!(rr3_restart_note(&None), "；无重启计划");
    }

    /// 饱和延迟（`rr3_charge` 的 `u64::MAX`，语义"永不重启"）不得回绕成近未来：
    /// 平台能表示就排到极远，不能表示就丢弃留痕——两条都不 panic。
    #[test]
    fn schedule_saturates() {
        let mut due = Vec::new();
        rr3_schedule_due(
            &mut due,
            Rr3RestartPlan {
                name: "rr3-x".into(),
                attempt: 5,
                delay_ms: u64::MAX,
                entry: "/bin/true".into(),
                holds: 0,
            },
        );
        match due.first() {
            Some((at, _)) => assert!(
                *at > Instant::now() + Duration::from_secs(86_400),
                "饱和延迟必须排到极远，绝不回绕成近期重启"
            ),
            // 不可表示（checked_add 溢出）时丢弃是对的，但留痕必须带计划面
            // （批773：只有名字时读日志无法判断是哪一次、延迟多大）
            None => {
                let lines = crate::rr3_log_query("退避不可表示", 1);
                assert!(
                    lines
                        .iter()
                        .any(|l| l.contains("attempt=5") && l.contains("delay_ms=")),
                    "溢出丢弃必须点名 attempt 与 delay_ms: {lines:?}"
                );
            }
        }
        let kept = usize::from(!due.is_empty());
        rr3_schedule_due(
            &mut due,
            Rr3RestartPlan {
                name: "rr3-y".into(),
                attempt: 1,
                delay_ms: 1,
                entry: "/bin/true".into(),
                holds: 0,
            },
        );
        assert_eq!(due.len(), kept + 1, "小延迟必须正常入表");
    }

    /// 终态原因两种形状（批528）：退出码与"没起来"各说各的话，不得互相冒充。
    #[test]
    fn exit_cause_notes() {
        let exit = Rr3ExitCause::Exit("signal: 6 (SIGABRT)");
        assert_eq!(exit.crash_note(), "子进程退出 status=signal: 6 (SIGABRT)");
        assert!(exit
            .early_note("m")
            .contains("未注册即退出 status=signal: 6"));
        let spawn = Rr3ExitCause::Spawn("Permission denied");
        assert_eq!(spawn.crash_note(), "起进程失败: Permission denied");
        assert!(
            spawn
                .early_note("m")
                .contains("起进程失败: Permission denied"),
            "{}",
            spawn.early_note("m")
        );
        assert!(
            !spawn.early_note("m").contains("重启"),
            "boot 首拍也走这条文案，不得伪造成重启: {}",
            spawn.early_note("m")
        );
        assert!(spawn.early_note("m").contains("计入崩溃预算"));
        assert!(spawn
            .silent_note("m")
            .contains("起进程失败: Permission denied"));
        assert!(
            !spawn.early_note("m").contains("status="),
            "没起来不许写成退出码"
        );
    }
}

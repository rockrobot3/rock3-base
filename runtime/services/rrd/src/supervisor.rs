// SPDX-License-Identifier: Apache-2.0
//! spawn/重启唯一执行者：单执行线程串行收尸与起进程，全 daemon 只此一条 + watchdog。
//!
//! 边界（不许被"崩溃自愈已完成"盖过）：只重启本守护起的进程（无 SO_PEERCRED，
//! 认不出外来者）；不持 SIGCHLD、不用 waitpid——`try_wait` + 扫尸节拍，死后至多
//! 一拍才知；depends/degraded 由 daemon/registry 裁定，本文件只交出收尸事实。
//!
//! 纪律：`rr3_lock(...).rr3_reg_*()` 先绑定再 `match`（写进匹配式会把 guard 延寿，
//! 臂内重入即自死锁）；退避进 `due`，**绝不** sleep——一条退避不能停摆整机收尸；
//! 子进程 stdout 必须 null（测试 needle 读 rrd 的 stdout），stderr 进
//! `<socket>.log/<unit>.log`；`spawn ` 只用于成功起进程，失败一律 `起进程失败`。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::registry::{Rr3RestartPlan, RrdRegistry};
use crate::rr3_log;

use reap::{rr3_fire_due, rr3_reap};
use schedule::rr3_schedule_due;
use spawn::{rr3_boot_spawn, Rr3SpawnCtx};

mod children;
pub(crate) mod counts;
mod job;
mod note;
mod peer_auth;
mod reap;
mod schedule;
mod spawn;
mod unit_log;

pub use children::{rr3_sup_child_lookup, rr3_sup_child_verify, Rr3SupChild};
pub use job::{rr3_boot_job_parse, Rr3SpawnJob, Rr3SuperMsg, Rr3Supervisor};
pub use peer_auth::{
    rr3_allowed_uids, rr3_ctl_write_ok, rr3_ctl_write_uids, rr3_parse_uids, rr3_peer_cred,
    rr3_uid_allowed, Rr3PeerCred,
};

/// 低电旗期间的启动重试间隔：计划保留、延后重问（旗解除后即放行）。
/// 5s 与运维观察节奏同档；低电段本身应短于一次充电恢复。
const RR3_LOW_POWER_RETRY_MS: u64 = 5_000;

/// 起唯一那条 supervisor 线程。`sweep` 复用 `--watchdog-tick-ms`（E-5：生产 200ms / 测试 20ms），
/// 不新增 CLI 旋钮。
pub fn rr3_spawn_supervisor(
    rx: Receiver<Rr3SuperMsg>,
    shared: Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    sweep: Duration,
    bus_path: PathBuf,
    boot_role: String,
) -> JoinHandle<()> {
    thread::spawn(move || {
        // 与 watchdog 同一口径：日志打在**线程内**，它证明的是"线程真的跑起来过"，
        // 而不是"走到了 spawn 那一行"。
        rr3_log(&format!("supervisor 启动 sweep={}ms", sweep.as_millis()));
        let mut jobs: BTreeMap<String, Rr3SpawnJob> = BTreeMap::new();
        let mut children: BTreeMap<String, Child> = BTreeMap::new();
        let mut due: Vec<(Instant, Rr3RestartPlan)> = Vec::new();
        // 只读现场一份（批688）：注册表/时钟基点/总线路径/boot role 在整条 supervisor
        // 生命内不变，收进 ctx 后 tick 与 spawn 链的参数面只留可变输入。
        let ctx = Rr3SpawnCtx {
            shared: &shared,
            t0,
            bus_path: &bus_path,
            boot_role: &boot_role,
        };
        let mut note = note::Rr3NoteWin::rr3_note_new(
            Duration::from_millis(crate::period::rr3_note_ms()),
            sweep,
            Instant::now(),
        );
        loop {
            let at = Instant::now();
            let (keep, spawned, work) =
                rr3_super_tick(&rx, sweep, &ctx, &mut jobs, &mut children, &mut due);
            // 现行欠账三格（批1212）：摘要行与 ctl.status 同一份事实——摘要给人翻日志，
            // status 给手上有总线的人，两边不许各数各的。
            let sizes = (jobs.len(), children.len(), due.len());
            counts::rr3_sup_counts_set(sizes);
            // 含进程创建的拍不计入稳态最慢一拍；稳态拍只算处理耗时（不含 recv_timeout 等待）
            let spent = if spawned {
                Duration::ZERO
            } else {
                sweep + work
            };
            note.rr3_note_feed(at, spent, sizes, &shared, t0);
            if !keep {
                break;
            }
        }
    })
}

/// 一拍等多久：`sweep` 与"最近一个到期点"取小者。为什么不能只用 `sweep`：
/// `recv_timeout` 一收到消息就立刻醒，醒完这一轮又 park 回 `sweep` —— 而既有 e2e
/// 线级用例的 tick 是 1 小时（`RR3_QUIET_WATCHDOG_TICK_MS`），那样"20ms 后到期的
/// 重启"永远等不到 `rr3_fire_due` 被叫到，E-1 那句 `跳过重启` 也就永远打不出来
/// （`e2e_sim_peer` 那条对照用例正面等的就是它）。取小者同时把 E-4 补全：退避表是
/// **到期时刻**队列，到点了就得有人看表；"没东西到期时这一拍仍等于
/// `--watchdog-tick-ms`"这句话没被改动（E-5 的接线照旧）。
fn rr3_sweep_wait(due: &[(Instant, Rr3RestartPlan)], sweep: Duration) -> Duration {
    let Some(at) = due.iter().map(|(at, _)| *at).min() else {
        return sweep;
    };
    sweep.min(at.saturating_duration_since(Instant::now()))
}

/// 手动重启（R4-b）：只杀该名当前子进程，重启由本拍/后续收尸→到期链完成——
/// 不绕过重启策略、退避与崩溃记账，不另起第二套进程管理。
fn rr3_manual_kill(children: &mut BTreeMap<String, Child>, name: &str) {
    let Some(child) = children.get_mut(name) else {
        rr3_log(&format!(
            "手动重启 {name}：监督器当前无存活子进程（等待既有重启计划）"
        ));
        return;
    };
    let pid = child.id();
    let note = child.kill().map_or_else(
        |e| format!("kill 未生效（{e}），转收尸"),
        |_| "已杀，由收尸→重启链重新拉起".to_string(),
    );
    rr3_log(&format!("手动重启 {name} pid={pid}：{note}"));
}

/// supervisor 一拍：收件 → 扫尸 → 到期执行。返回 `(继续运行, 本拍含 boot 投递)`。
fn rr3_super_tick(
    rx: &Receiver<Rr3SuperMsg>,
    sweep: Duration,
    ctx: &Rr3SpawnCtx<'_>,
    jobs: &mut BTreeMap<String, Rr3SpawnJob>,
    children: &mut BTreeMap<String, Child>,
    due: &mut Vec<(Instant, Rr3RestartPlan)>,
) -> (bool, bool, Duration) {
    let wait = rr3_sweep_wait(due, sweep);
    // 一次收件即一拍：`Timeout` 就是"这一拍没信"（节拍本身）。
    let mut keep_running = true;
    let mut booted = false;
    match rx.recv_timeout(wait) {
        Ok(Rr3SuperMsg::Boot(job)) => {
            booted = true;
            // 先登记"我能起谁"再起第一世：`rr3_reap` 假定"children 有句柄时 jobs 必已有
            // 记录"就建立在这个顺序上（`children` 的键只可能来自这里）；万一不一致，
            // 收尸只点名跳过、不 panic（reap.rs 的防御分支，`reap_orphan_handle` 钉住）。
            // 这里不打日志：可见证据是 `rr3_boot_spawn` 的 `spawn …` 那一行，
            // 多打一条"登记了"只是把同一件事说两遍（日志面每多一行就要多审一次 needle）。
            let job = *job;
            let for_spawn = job.clone();
            jobs.insert(job.facts.name.clone(), job);
            rr3_boot_spawn(ctx, children, due, &for_spawn, 0, 0);
        }
        Ok(Rr3SuperMsg::Restart(plan)) => rr3_schedule_due(due, plan),
        Ok(Rr3SuperMsg::RestartNow(name)) => rr3_manual_kill(children, &name),
        Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => {
            // brief 把 Disconnected 也当"这一拍没信"，但它是**永久**状态：
            // `recv_timeout` 在已断开的通道上立即返回 Err，于是"每拍等 sweep"退化成
            // 100% 忙等（正是本仓拒 `--watchdog-tick-ms 0` 的那条理由）。
            // 现值：daemon 永不 shutdown（`incoming()` 不返回），而 watchdog 与每条 conn
            // 各持一份 Sender，所以这一支在真路径上不可达；真到了那一刻说明进程正在收尾，
            // 剩下的子进程由 rrd 退出与 `e2e_spawn_restart` 的 S5（孤儿卫生）负责。
            // 冲突已写进实施报告：这一支按"退出而不忙等"实现，语义与 brief 相同
            //（都不再处理新请求），只是不烧核。
            rr3_log("supervisor 退出：已无投递方（不再忙等）");
            keep_running = false;
        }
    }
    let work_at = Instant::now();
    rr3_reap(ctx.shared, ctx.t0, jobs, children, due);
    let spawned = rr3_fire_due(ctx, jobs, children, due);
    (keep_running, booted || spawned, work_at.elapsed())
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! 连接收尾（批887 自 `conn.rs` 按职责拆出）：死亡记账 → 至多一条 state 广播 →
//! 重启计划交付，以及 fanout 写出线程。服务入口（`rr3_conn_serve`）在父模块，
//! 本册只回答"这条连接结束时发生什么"。

use super::*;
/// 收尾：死亡记账（决定要不要重启）+ **至多**一条 state 广播 + 把计划交出去。
///
/// 11b 之后"三条公开路"的分工是：本函数（conn 见 EOF/unregister）、watchdog 到期
/// （`daemon.rs`）、子进程退出码（`supervisor.rs` 的 `rr3_reap`）。三条各自只发**自己那一条**
/// state，护栏都在 registry：`rr3_reg_death` 对已 failed 的条目回 `Silent`、对 owned 的回
/// `DeferredToExitStatus`、**对换代后的旧连接（task 不符）同样回 `Silent`**（批616：
/// 记账跟实例走，旧 EOF 不得改写新实例），`rr3_reg_child_exit` 对已 failed 的同样回 `Silent`——
/// 所以"一次死亡被记两次 / 广播两次"在表上不可能（ledger R-A4 结清点，线上由
/// `watchdog_fail_state` 与 `e2e_spawn_restart` 的 S2 各自钉住一半）。
///
/// 另两处 state 广播点（`registered` 与 `running`）不走本函数：它们与死亡无关。
pub(super) fn rr3_conn_finish(ctx: &Rr3ConnCtx, me: &Rr3Peer, clean_exit: bool, reason: &str) {
    // 死亡记账的结果必须先绑到 `let`：若把 `rr3_lock(..).rr3_reg_death(..)` 直接写进 `match` 的
    // 被匹配表达式，返回的 `MutexGuard` 临时量会活到整个 `match` 语句结束（Rust 的临时量寿命
    // 规则： scrutinee 位置的临时量延寿到所属语句收尾），于是 `Broadcast` 分支里再 `rr3_lock`
    // 同一把在册表锁就成了同线程重入自死锁（std Mutex 不可重入）——收尾永远走不到 fanout 与
    // 日志，e2e 的三条 EOF/退场用例集体 3s 超时。绑到 `let` 后守卫在 `;` 处即释放。
    let death =
        rr3_lock(&ctx.shared).rr3_reg_death(&me.name, me.task, clean_exit, ctx.rr3_ctx_now_ms());
    match death {
        // owned（本守护起的进程）：EOF 不改相位/不广播/不记账，三件事一起让给退出码那一路
        //（`supervisor.rs::rr3_reap`）。这里必须留一行痕迹：否则运维只看日志会以为这条连接
        // 什么都没发生，而"没发生"和"让给了别人"是两件不同的话。
        // 刻意不写"退出"两字：`rr3_assert_no_log("退出")` 那类否定 needle 测的是 EOF 收尾文案，
        // 这一路今天只在传了 `--manifest` 的用例里可达（见 A-5③ 第 3 条）。
        Rr3Death::DeferredToExitStatus => {
            rr3_log(&format!(
                "{} 连接断开（{reason}），终态交给子进程退出码那一路",
                me.name
            ));
        }
        // 已被 watchdog 判死：终态广播与重启预算都归 watchdog 那一拍，收尾不得双计（R-A4）。
        // 同样不打计划、不投 supervisor——那份计划到期时已经投过一次。
        Rr3Death::Silent => {
            rr3_log(&format!(
                "{} 连接断开（{reason}），不重复广播：本实例的终态已有人记过（到期扫描或换代注册）",
                me.name
            ));
        }
        // 刚由 live 转终态，或 unregister 后条目已摘（plan=None）：调用方广播恰好一条 state。
        Rr3Death::Broadcast { plan } => {
            rr3_finish_broadcast(ctx, me, clean_exit, reason, plan);
        }
    }
}

/// 终态广播 + 重启计划 + 依赖降级传播（`Broadcast` 分支；一次死亡恰好传播一次）。
pub(super) fn rr3_finish_broadcast(
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    clean_exit: bool,
    reason: &str,
    plan: Option<Rr3RestartPlan>,
) {
    // D-7：死因→phase 的字面量只在 registry 一处，conn 不再各写各的。
    let phase = rr3_phase_for_exit(clean_exit);
    // E-9：这里排 `RR3_TASK_RRD` 等于不排除（发起者自己也收到关于自己的终态）；
    // supervisor 收尸那一路排的是 `crashed.src_task`。两种口径是**已知**的第三/第四种
    // 口径，归 Task 13 的 A-3 文档化，本任务不"统一"——统一成哪一种都没有判据支持。
    let n = crate::registry::rr3_reg_with(&ctx.shared, |g| {
        g.rr3_reg_fanout(rr3_state_frame(&me.name, phase, me.task), RR3_TASK_RRD)
    });
    match plan {
        Some(p) => {
            rr3_log(&format!(
                "{} 退出（{reason}）→ 重启计划 attempt={} delay_ms={} entry={}（非本守护起的模块不 spawn）",
                p.name, p.attempt, p.delay_ms, p.entry
            ));
            // 投出去就完事：起不起由 supervisor 按 `jobs`（"我能起谁"的全集）裁定（E-1）。
            // 顺序要紧：日志在投之前——`rr3_restart` 只做一次 send，但把"计划是什么"
            // 钉在"谁拿到了它"前面，读日志时才不会先看到结果再找原因。
            ctx.sup.rr3_restart(p);
        }
        None => rr3_log(&format!(
            "{} 退出（{reason}），无重启，广播 {phase} 到 {n} 个连接",
            me.name
        )),
    }
    // ADR-0009 裁定 3：本路刚记完一条死亡/注销（EOF 或 unregister），若死者
    // 是某能力在 boot 全集里的提供者且再无人在位 → 下游逐个置 Degraded 并广播。
    // 只置位与广播，不记账不出计划（裁定 4）。Deferred/Silent 两路不在这里传播：
    // 死亡分别由退出码那一路（supervisor）与到期那一路（watchdog）记，各自的
    // 落点负责各自的传播，一次死亡恰好传播一次。
    // 广播本身三路共用 `daemon::rr3_fan_degraded`（批631）：依赖者自己也必须收到
    // 自己的 degraded（ADR-0009 实施补裁①）——本路原先把它排掉了，同一转移的听众
    // 会随死亡路径漂移。
    let degraded = rr3_lock(&ctx.shared).rr3_reg_degrade(&me.name);
    crate::daemon::rr3_fan_degraded(&ctx.shared, &me.name, degraded);
}

/// 广播写线程：从有界队列取帧，写失败即置写死标志并退出（连接回收随通道 drop 走
/// Disconnected）；读者线程看到标志后按断开收尾，两条路径不会各写一半帧。
pub(super) fn rr3_conn_writer(
    out: &Arc<Mutex<UnixStream>>,
    fan_rx: mpsc::Receiver<Rr3FanFrame>,
    write_dead: Arc<AtomicBool>,
) -> JoinHandle<()> {
    let out = out.clone();
    thread::spawn(move || {
        for frame in fan_rx.iter() {
            if !rr3_write(&out, &frame) {
                write_dead.store(true, Ordering::Relaxed);
                break;
            }
        }
    })
}

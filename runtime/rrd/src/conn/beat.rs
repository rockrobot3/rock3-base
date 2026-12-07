// SPDX-License-Identifier: Apache-2.0
//! 心跳面（自 `conn.rs` 抽出，批B12 件五）：心跳计数归并 → D-6 三态回报 →
//! Promoted 时的 running 广播与依赖恢复传播。
//!
//! 判据原样搬移：计数先于应答落账（对端读 counters 不得读到上一拍）、
//! Rejected 回 `TimedOut`、只在 `Promoted` 上广播（`Kept` 重发会把 state
//! 转移流变成快照流）。锁序 gate→shared 与全仓既有方向一致。
//! 批764：拒因分两态（不在册 / 已判死）各有下一步，点名按第 1 次与每 64 次。
//!
//! 续轮十三调整两处执行面（契约不变）：① 判活记账**先于**计数归并——心跳的
//! 核心语义是续命，不能被运维账的锁排队推迟；② 窗口到点只向 `rrd-ctr-store`
//! 投一个非阻塞信号，快照与 fsync 不再发生在本线程（原实现持全连接共享的
//! gate 锁做磁盘 I/O，一次 eMMC 抖动就把其余模块的心跳判活排在磁盘后面，
//! 慢过看门狗即误判死）。

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::*;

/// 心跳：判活记账先行 → 计数归并/落盘排程（都在应答之前）→ D-6 三态回报 →
/// Promoted 时广播 running 并做依赖恢复传播。
pub(super) fn rr3_beat_handle(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    id: u64,
    params: &Value,
) -> Result<Rr3Flow, String> {
    let beat = rr3_lock(&ctx.shared).rr3_reg_beat(me.task, ctx.rr3_ctx_now_ms());
    rr3_beat_counters(ctx, me, params);
    match beat {
        Rr3Beat::Rejected | Rr3Beat::Expired => rr3_beat_reject(out, me, id, beat),
        other => rr3_beat_ok(out, ctx, me, id, other),
    }
    Ok(Rr3Flow::Keep)
}

/// 心跳被拒累计（批766）：日志按第 1/64 次节流，但**每一次**都要进数字——
/// 模块拿着作废 task 持续喂狗时，点位读数（`ctl.status.beat_rejected`）比翻
/// 日志更快看出"它在被拒"。与 `fan_write_timeout` 同一纪律：稳态恒 0。
static RR3_BEAT_REJECTS: AtomicU64 = AtomicU64::new(0);

/// 心跳被拒累计读口（`ctl.status.beat_rejected`）
pub(super) fn rr3_beat_rejects() -> u64 {
    RR3_BEAT_REJECTS.load(Ordering::Relaxed)
}

/// 拒心跳（批764）：回 `TimedOut` 并给出可执行的下一步；点名按第 1 次与其后每
/// 64 次——心跳是周期帧，逐颗一行会在模块卡住时把日志环冲垮（旧路径经
/// `rr3_reply_err` 无条件逐颗落一行，10Hz 心跳即 10 行/秒）。
fn rr3_beat_reject(out: &Arc<Mutex<UnixStream>>, me: &Rr3Peer, id: u64, beat: Rr3Beat) {
    RR3_BEAT_REJECTS.fetch_add(1, Ordering::Relaxed);
    let why = rr3_beat_why(beat);
    let n = me.beat_rej.fetch_add(1, Ordering::Relaxed) + 1;
    if rr3_rej_due(n) {
        rr3_log(&format!(
            "心跳被拒 {}(task={})：{why}（累计 {n} 次，此后每 {} 次再报）",
            me.name,
            me.task,
            crate::registry::RR3_REJ_LOG_EVERY
        ));
    }
    rr3_err_send(out, me, id, Rr3StatusCode::TimedOut, why);
}

/// 拒因文案：两种拒法的下一步不同——不在册要重连重注册，已判死要退出等重启
/// （补心跳不能复活 Failed 条目，见 `rr3_reg_beat`）。
pub(super) fn rr3_beat_why(beat: Rr3Beat) -> &'static str {
    match beat {
        Rr3Beat::Expired => "本实例已被判死，退出等 supervisor 重启（补心跳不能复活）",
        _ => "task 不在册（已注销或已被换代），需重新连接并重新注册",
    }
}

/// 心跳被接受的回执与续命后动作。
fn rr3_beat_ok(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    id: u64,
    beat: Rr3Beat,
) {
    rr3_reply_ok(out, me, id, &json!({"beat": "accepted"}));
    // 只在 Promoted 上广播：Kept 若也发，每次心跳都会重发一条 state
    // （spec §5.0 的 state 是转移流，不是快照流）
    if beat == Rr3Beat::Promoted {
        rr3_beat_promote(ctx, me);
    }
}

/// 心跳可选 counters 字段归并 + R26 合并写排程。计数是运维账，不跟着判活走
/// （Rejected 也照归并），但必须先于应答落账。窗口到点只向 `rrd-ctr-store`
/// 投一个非阻塞信号：快照与 fsync 在专用线程，本线程不碰磁盘。
fn rr3_beat_counters(ctx: &Rr3ConnCtx, me: &Rr3Peer, params: &Value) {
    let Some(counters) = rr3_rpc_counters(params) else {
        return;
    };
    let changed =
        crate::registry::rr3_reg_with(&ctx.shared, |g| g.rr3_reg_ctr_merge(&me.name, &counters));
    if !changed {
        return;
    }
    // 未启用持久化 / 落盘线程起不来：内存账照常聚合，无排程可投
    let Some(tx) = ctx.ctr_store.as_ref() else {
        return;
    };
    // 在飞的一轮没回执前不排新的一轮：期间的变化由那一轮落盘时的当下快照带上
    let mut gate = rr3_lock(&ctx.counters_gate);
    if gate.rr3_on_change(ctx.rr3_ctx_now_ms()) && tx.try_send(()).is_ok() {
        gate.rr3_mark_inflight();
    }
}

/// `registered → running` 的唯一升级时刻：广播 running + 依赖恢复传播。
/// 排除项 `RR3_TASK_RRD` = 不排除——发起者自己也要收到关于自己的升级。
fn rr3_beat_promote(ctx: &Rr3ConnCtx, me: &Rr3Peer) {
    let frame = rr3_state_frame(&me.name, Rr3Phase::Running.as_str(), me.task);
    let n = crate::registry::rr3_reg_with(&ctx.shared, |g| g.rr3_reg_fanout(frame, RR3_TASK_RRD));
    rr3_log(&format!("{} → running（广播到 {n} 个连接）", me.name));
    // ADR-0009 裁定 3 恢复半边：提供者回到 Running → 依赖者逐个重算，全部
    // required 就位才回 Running。谁记的账谁传播。
    let recovered = rr3_lock(&ctx.shared).rr3_reg_undegrade(&me.name);
    for (dep, task) in recovered {
        let n = crate::registry::rr3_reg_with(&ctx.shared, |g| {
            g.rr3_reg_fanout(
                rr3_state_frame(&dep, Rr3Phase::Running.as_str(), task),
                RR3_TASK_RRD,
            )
        });
        rr3_log(&format!(
            "{dep} 依赖恢复 → running（提供者 {} 回到 Running）广播到 {n} 个连接",
            me.name
        ));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! 心跳相位提升与 watchdog 到期判活（含崩溃账的恢复归零）。

use super::super::*;

impl RrdRegistry {
    /// 心跳：`registered → running` 的唯一入口（回报 `Promoted`），并刷新到期基准。
    /// 未在册的 task、以及已 failed 的条目一律 `Rejected`（failed 的模块不得靠补心跳复活自己）。
    /// 已经是 `Running` / `Degraded` 的只 `Kept`（续命、不升级）——`Degraded` 归 Kept 这一支
    /// 把 registry.rs:254-260 那段"非 failed 无条件写 Running"的欠账当场结掉：degraded 落地时
    /// 一颗心跳不许把降级标注抹平。
    pub fn rr3_reg_beat(&mut self, src_task: u64, now_ms: u64) -> Rr3Beat {
        let Some(name) = self.by_task.get(&src_task).cloned() else {
            return Rr3Beat::Rejected;
        };
        let Some(e) = self.modules.get_mut(&name) else {
            return Rr3Beat::Rejected;
        };
        Self::rr3_beat_phase(e, now_ms)
    }

    /// 相位推进一拍：只有 `Registered → Running` 是升级（回报 `Promoted`）。
    fn rr3_beat_phase(e: &mut Entry, now_ms: u64) -> Rr3Beat {
        match e.phase {
            Rr3Phase::Failed => Rr3Beat::Expired,
            // degraded 只续命不升级（本轮 degraded 尚无 setter，此支为 11b 之后兜底）
            Rr3Phase::Running | Rr3Phase::Degraded => {
                // 只在续命拍记间隔峰值：首拍（Registered→Running）的间隔是启动
                // 延迟，boot_ms 已记，混进来会假报实时性长尾。
                e.beat_peak_ms = e.beat_peak_ms.max(now_ms.saturating_sub(e.last_beat_ms));
                e.last_beat_ms = now_ms;
                Rr3Beat::Kept
            }
            Rr3Phase::Registered => {
                e.phase = Rr3Phase::Running;
                e.last_beat_ms = now_ms;
                Rr3Beat::Promoted
            }
        }
    }

    /// watchdog 扫描（唯一的监视线程调用）：**一趟扫描、两个生命周期决定**——
    /// 1. 判死：超过各自 watchdog_ms 即 failed 并回报（含到期那一路的记账 `restart`，D-8）；
    /// 2. 恢复归零（D-2）：某条目 `phase == Running`、**窗口之后还有一颗心跳**
    ///    （`last_beat_ms - registered_at_ms >= watchdog_ms`，这一世真的按点报过活）
    ///    且本拍未到期（`now - last_beat_ms < watchdog_ms`）即清掉它的 crash_streak。
    ///
    /// 为什么复用 expire 而不是新开 `rr3_reg_reconcile`：那需要每拍多锁一次全表，而两件事
    /// 共用同一个 `now_ms`、同一张表、同一个"只有持有全表时钟的线程才能裁定"的前提。
    /// 两颗基准不许混：归零的**窗口**看 **registered_at_ms**（这一世活了多久），归零的
    /// **凭据**看 **last_beat_ms**（窗口之后还在喂狗），判死看 **last_beat_ms**。
    ///
    /// "本拍未到期"是归零的**必要**条件（批633）：到期条目必有
    /// `now - last_beat >= watchdog`，若先把账清 0 再判死，watchdog 这一路的失败就
    /// 永远只记 1 次——挂死型故障（不发退出码、只静默）会被无限重启，
    /// `RR3_RESTART_FAILURE_CAP` 对该路径完全失效。
    ///
    /// **窗口之后的心跳**同样是必要条件（批677，CI 实测的残留缝）：只看
    /// `now - registered_at >= watchdog` 时，"活满窗口"由**扫描时刻**证明，而判死看
    /// 另一颗基准——挂死进程可以在 `[reg+W, last_beat+W)` 这段缝里被扫到"已活满、
    /// 本拍未到期"，账被清 0，下一拍才判死并只记 1 次，第三世 spawn 行回到
    /// `attempt=1`（重启预算对挂死循环失效）。心跳时刻才是"这一世活着"的真凭据：
    /// 挂死的进程不再喂狗，它的 last_beat 永远停在窗口之内。
    ///
    /// 段序（不是风格）：`phase == Failed { continue }` 在前（已判死的不重复回报、本拍也不归零），
    /// 恢复归零段随后（只对未到期行），到期段最后。健康模块不受牵连，故每 tick 全表扫是安全的；
    /// 连接句柄当场丢弃，之后的 `rr3_reg_fanout` 不再往死连接塞。
    pub fn rr3_reg_expire(&mut self, now_ms: u64) -> Vec<Rr3Expiry> {
        // 先把判定所需的一切按不可变借用读出：`values_mut` 的可变借用会挡住循环体里对
        // `self.crash_streak` 与 `self.rr3_charge(&mut self)` 的借用（两段式借用）。
        // `beat_lived_ms` = 最后一颗心跳证明的存活时长；窗口判据用它，扫描时刻不参与。
        let rows: Vec<(String, u64, u64, u64, Rr3Phase, u64)> = self
            .modules
            .values()
            .map(|e| {
                (
                    e.name.clone(),
                    e.src_task,
                    e.last_beat_ms.saturating_sub(e.registered_at_ms),
                    e.last_beat_ms,
                    e.phase,
                    e.facts.watchdog_ms,
                )
            })
            .collect();
        let mut out = Vec::new();
        for (name, src_task, beat_lived_ms, last_beat_ms, phase, watchdog_ms) in rows {
            // 段 1：已 failed 的直接跳过——既不重复回报，也不在本拍归零。
            if phase == Rr3Phase::Failed {
                continue;
            }
            // 段 3 的判据提前算：归零必须知道"这一行本拍会不会被判死"。saturating_sub：
            // 调用方的毫秒读数理论上单调，但真出现倒退时宁可判"未到期"也不回绕成一个
            // 巨大差值把健康模块集体判死。
            let elapsed_ms = now_ms.saturating_sub(last_beat_ms);
            // 段 2：恢复归零——窗口之后还有心跳、且本拍**未到期**，才把上一世的账
            // 清掉。到期行不清：它此刻是"已死未收"，不是"健康活满一窗"。
            self.rr3_reg_reset(
                &name,
                phase,
                beat_lived_ms,
                watchdog_ms,
                elapsed_ms >= watchdog_ms,
            );
            // 段 3：判死（差值不到窗口则本拍无动作）。
            self.rr3_reg_kill(name, src_task, elapsed_ms, watchdog_ms, &mut out);
        }
        out
    }

    /// 段 3 实体：到期即置 Failed、记账并回报（差值不到窗口则本拍无动作）。
    fn rr3_reg_kill(
        &mut self,
        name: String,
        src_task: u64,
        elapsed_ms: u64,
        watchdog_ms: u64,
        out: &mut Vec<Rr3Expiry>,
    ) {
        if elapsed_ms >= watchdog_ms {
            // 单次可变借用内标 Failed/摘句柄并 clone facts；守卫在 map 返回时释放，
            // 后面的 rr3_charge 才能再借 `&mut self`。条目由调用方同拍列出，缺席即本拍无动作。
            let Some(facts) = self.modules.get_mut(&name).map(|e| {
                e.phase = Rr3Phase::Failed;
                e.tx = None;
                e.facts.clone()
            }) else {
                return;
            };
            // 判死与退场同口径：死连接关联的在途 RPC 登记当场清掉（owned 模块的死亡
            // 走判死/收尸两路，不在 EOF 那一路，这里漏清等于线上永不触发 GC）。
            self.rr3_reg_call_gc(src_task);
            // clean_exit = false：超时就是崩溃，与 EOF 是不是 FIN 无关。
            let restart = self.rr3_charge(&facts, false);
            out.push(Rr3Expiry {
                name,
                src_task,
                reason: RR3_EXPIRE_HEARTBEAT_TIMEOUT,
                elapsed_ms,
                watchdog_ms,
                restart,
            });
        }
    }

    /// 段 2 判据：**窗口之后还有一颗心跳**（`beat_lived_ms >= watchdog_ms`，凭据是
    /// `last_beat_ms - registered_at_ms`）且本拍未到期（`expiring == false`）即清崩溃账。
    /// `expiring` 必须在判死**之前**算好传进来：到期行不算健康存活，清了账就等于把
    /// 这次的失败记成第 1 次。判据不用扫描时刻——那会给挂死进程留一条"已活满窗口、
    /// 本拍未到期"的缝（批677 根因，见 [`Self::rr3_reg_expire`] 的注记）。
    fn rr3_reg_reset(
        &mut self,
        name: &str,
        phase: Rr3Phase,
        beat_lived_ms: u64,
        watchdog_ms: u64,
        expiring: bool,
    ) {
        if phase == Rr3Phase::Running && !expiring && beat_lived_ms >= watchdog_ms {
            self.crash_streak.remove(name);
        }
    }
}

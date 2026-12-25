// SPDX-License-Identifier: Apache-2.0
//! 子进程退出码那一路：在册崩溃/不在册早退的记账与判定。

use super::super::*;

impl RrdRegistry {
    /// 子进程退出码那一路（11b 的 supervisor 收尸用；11a 只把表级记账钉死）。
    /// 与 `rr3_reg_death` 的分工：owned 的模块，其 EOF 走 DeferredToExitStatus（相位/账/广播
    /// 三件事全留给本函数），所以本函数是那条让出来的终态的唯一落点。
    pub fn rr3_reg_child_exit(
        &mut self,
        facts: &Rr3ManifestFacts,
        clean_exit: bool,
        now_ms: u64,
    ) -> Rr3ChildExit {
        let _ = now_ms;
        // 收过尸就撤所有权标记：无论走哪条分支，这次退出都已被 supervisor 处理完，
        // 否则同名新实例的 EOF 会永远等一个不再来的退出码（`owned_conn_death...` 钉这一条）。
        self.owned.remove(facts.name.as_str());
        // 单次可变借用内完成"在册判定 → 相位封印 → 摘句柄"；守卫在
        // `e` 最后一次使用处结束，`rr3_charge` 才能再借 `&mut self`。
        let Some(e) = self.modules.get_mut(facts.name.as_str()) else {
            return self.rr3_child_absent(facts, clean_exit);
        };
        // 已被 watchdog 判死：收尸不得双计（R-A4 的封印）。但若这一世是**新 spawn**
        // （世次标记 `reborn`，上一世的 Failed 还没被注册替换），它的死因与上一世
        // 无关，必须照常记账——否则"第一世注册过、后续各世未注册即崩"的模块会在
        // 第一次重启后静默消失（批527：实测第二世打"终态已有人记过"后不再拉起）。
        if e.phase == Rr3Phase::Failed {
            if !e.reborn {
                return Rr3ChildExit::Silent;
            }
            e.reborn = false;
            return Rr3ChildExit::EarlyExit {
                plan: self.rr3_charge(facts, clean_exit),
            };
        }
        let src_task = e.src_task;
        e.tx = None;
        e.phase = Rr3Phase::Failed;
        e.reborn = false;
        // 收尸 = owned 模块的死亡主路：与退场/判死同口径清在途 RPC 登记。
        self.rr3_reg_call_gc(src_task);
        // 在册且活着：相位、句柄、账都在这一次到位。
        Rr3ChildExit::Crashed {
            src_task,
            clean_exit,
            plan: self.rr3_charge(facts, clean_exit),
        }
    }

    /// 不在册那一路：显式 stop 过的退出不记账，其余按 EarlyExit 吃预算。
    fn rr3_child_absent(&mut self, facts: &Rr3ManifestFacts, clean_exit: bool) -> Rr3ChildExit {
        if self.stopped.contains(facts.name.as_str()) {
            Rr3ChildExit::Silent
        } else {
            // 从没注册过 → 没有条目可广播，但账必须按 name 记（坏 entry 不能空转重起）。
            Rr3ChildExit::EarlyExit {
                plan: self.rr3_charge(facts, clean_exit),
            }
        }
    }
}

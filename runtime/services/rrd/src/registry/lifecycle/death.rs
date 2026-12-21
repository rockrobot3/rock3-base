// SPDX-License-Identifier: Apache-2.0
//! 连接 EOF 的死亡处理、条目摘除与所有权标记。

use super::super::*;

impl RrdRegistry {
    /// 死亡处理（conn EOF 那一路）：判定序见下，每一步都可被一条表级用例指认。
    ///
    /// **身份面（批616）**：记账跟实例走，不跟名字走。`src_task` 是这条连接注册时
    /// 拿到的 task；同身份重注册会把旧条目整体替换（`rr3_reg_add`），旧连接晚到的
    /// EOF 若只按名字记账，就会拿新一代的相位/句柄/崩溃预算开刀（把新实例判死并
    /// 广播）。故 task 与当前条目不符时回 `Silent`——旧实例的终态在它被 watchdog
    /// 判死或换代替换的那一刻已经记过，这里不得二次记账。心跳早已按 task 判活
    /// （`rr3_reg_beat`），发布面也已按 task 验身份（`rr3_reg_pub_gate`），本函数
    /// 是同一口径的第三条面。
    ///
    /// `now_ms` 在本函数里**没有读者**，签名却是冻结的（Task 7 的 conn 层照样传
    /// `rr3_ctx_now_ms()`）：把它写进
    /// `last_beat_ms` 是一处死写——`rr3_reg_expire` 跳过 failed、`rr3_reg_beat` 拒 failed、
    /// 同身份重注册时整条 `Entry` 被替换，没有任何路径会再读那颗基准，故收下但不写。
    /// 死亡时刻若将来要进日志，那是新增字段的事，不是复用到期基准。
    pub fn rr3_reg_death(
        &mut self,
        name: &str,
        src_task: u64,
        clean_exit: bool,
        now_ms: u64,
    ) -> Rr3Death {
        let _ = now_ms; // 现值：死亡时刻不进基准（原注释保留）
                        // 序不是风格问题，四行各有归属：
                        //   1) 不在册 → 照今天广播 unregistered（unregister 已摘条目）
                        //   2) 已 failed → 谁都不许再广播、再记账（R-A4 在这一条上结清）
                        //   3) **换代**（task 不符）→ 旧连接的终态已记过，不得动新实例（批616）
                        //   4) 在册且 owned → 让位给退出码那一路（conn 不改相位、不记账、不广播）
        let Some(entry) = self.modules.get(name) else {
            return Rr3Death::Broadcast { plan: None }; // unregister 之后的收尾：照今天广播 unregistered
        };
        if entry.phase == Rr3Phase::Failed {
            return Rr3Death::Silent;
        }
        if entry.src_task != src_task {
            return Rr3Death::Silent;
        }
        if self.owned.contains(name) {
            return Rr3Death::DeferredToExitStatus;
        }
        self.rr3_reg_call_gc(src_task);
        self.rr3_death_fail(name, clean_exit)
    }

    /// 测试便利入口：按**当前在册实例**记账（等价于"这条连接就是当前实例"）。
    ///
    /// 生产路径不得使用它：conn 收尾必须传自己握着的 `me.task`——旧连接晚到的 EOF
    /// 按名字记账会拿新一代开刀（见 [`Self::rr3_reg_death`] 的身份面）。本函数只为
    /// 不追踪 task 的表级用例保留"当前实例死亡"的写法。
    #[cfg(test)]
    pub fn rr3_reg_death_cur(&mut self, name: &str, clean_exit: bool, now_ms: u64) -> Rr3Death {
        match self.modules.get(name).map(|e| e.src_task) {
            Some(task) => self.rr3_reg_death(name, task, clean_exit, now_ms),
            None => self.rr3_reg_death(name, 0, clean_exit, now_ms),
        }
    }

    /// 判死后落账：摘发送端 → 标 failed → 按策略记重启账。
    fn rr3_death_fail(&mut self, name: &str, clean_exit: bool) -> Rr3Death {
        // 条目在 `rr3_reg_death` 已确认；单次可变借用内改相位并取 facts 副本，
        // 守卫随 `rr3_death_mark` 返回释放，后面的 `rr3_charge` 才拿得到 `&mut self`。
        let Some(facts) = self.rr3_death_mark(name) else {
            // 结构性不可达：语义与"unregister 之后的收尾"同路（广播 unregistered，不记账）。
            return Rr3Death::Broadcast { plan: None };
        };
        Rr3Death::Broadcast {
            plan: self.rr3_charge(&facts, clean_exit),
        }
    }

    /// 置 Failed、摘发送端并回 facts 副本（借用守卫在返回前释放）。
    fn rr3_death_mark(&mut self, name: &str) -> Option<Rr3ManifestFacts> {
        let e = self.modules.get_mut(name)?;
        e.tx = None;
        e.phase = Rr3Phase::Failed;
        e.reborn = false;
        Some(e.facts.clone())
    }

    /// 标记"新一轮启动已发起、尚未注册"（批527）：只对仍停在上一世 `Failed` 的条目
    /// 生效。收尸据此把"本世已被 watchdog 记过"（`Silent`）与"上一世的账"分开——
    /// 没有这一笔，"第一世注册过、后续各世在注册前就失败"的模块会在第一次重启后
    /// 静默消失。spawn 成功与起进程失败两条路都要打这一笔（后者同样吃预算）。
    /// 活条目无需标记：它们的收尸本来就走正常记账分支。
    pub fn rr3_reg_reborn(&mut self, name: &str) {
        if let Some(e) = self.modules.get_mut(name) {
            if e.phase == Rr3Phase::Failed {
                e.reborn = true;
            }
        }
    }

    pub fn rr3_reg_remove(&mut self, name: &str) -> bool {
        match self.modules.remove(name) {
            Some(e) => {
                self.by_task.remove(&e.src_task);
                self.rr3_drop_exposes(&e.facts, e.src_task);
                self.rr3_reg_call_gc(e.src_task);
                // D-4：显式退场（unregister RPC）记进 stopped——之后这条 name 的子进程退出码
                // 不得被收尸路当成一次崩溃记账。rr3_reg_add 会把它移回。
                self.stopped.insert(name.to_string());
                true
            }
            None => false,
        }
    }

    /// 按实例身份退场：只有 `name` 当前登记的就是 `task` 才摘除。
    /// 旧连接晚到的 unregister 不得摘掉同名新实例（批616 同口径）。
    pub fn rr3_reg_remove_task(&mut self, name: &str, task: u64) -> bool {
        if self.modules.get(name).map(|e| e.src_task) != Some(task) {
            return false;
        }
        self.rr3_reg_remove(name)
    }

    /// 所有权标记（D-3）：name ∈ owned ⟺ "这个进程是我起的，它的退出码才是死因的权威"。
    /// 写入方是 Task 11b 的 supervisor（`rr3_boot_spawn` 在 `Command::spawn` **之前** own，
    /// 次序理由见该函数文档），清除方有两处：起进程失败时当场 `rr3_reg_unown`，以及
    /// `rr3_reg_child_exit` 收完这一次尸时撤下（同名新实例的 EOF 不该等一个不再来的退出码）。
    /// 11a 之前生产路径无人调用它，conn 见 EOF 因此永不走 `DeferredToExitStatus`。
    pub fn rr3_reg_own(&mut self, name: &str) {
        self.owned.insert(name.to_string());
    }

    pub fn rr3_reg_unown(&mut self, name: &str) {
        self.owned.remove(name);
    }

    pub fn rr3_reg_is_owned(&self, name: &str) -> bool {
        self.owned.contains(name)
    }
}

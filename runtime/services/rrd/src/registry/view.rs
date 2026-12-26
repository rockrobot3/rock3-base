// SPDX-License-Identifier: Apache-2.0
//! registry 的只读视图与转发面：存活/名字/事实查询、广播扇出与留痕闸、
//! 快照与健康行、点名路由的候选选择。写入路径在 lifecycle.rs。
use super::*;
use rr_ipc::Rr3Frame;
use std::sync::Arc;

/// 点名投递失败原因（批625）：`Gone` = 不在册/已判死/写线程已亡；`Full` =
/// 连接活着但接收队列满（慢消费者）。路由面必须分开点名——"忙"不是"死"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3SendMiss {
    Gone,
    Full,
}

impl RrdRegistry {
    pub fn rr3_reg_live(&self, name: &str) -> bool {
        self.modules
            .get(name)
            .map(|e| e.phase != Rr3Phase::Failed && e.tx.is_some())
            .unwrap_or(false)
    }

    /// 按 task 反查名字。生产路径**不用它**：发布归属取连接的登记期身份 `me.name`
    /// （`conn/publish.rs` 的 `rr3_publish`），`src_task` 由分发段强制等于 `me.task`；
    /// 本函数是测试读面，用来断言 `by_task` 在收尸/重注册后不残留旧映射。
    pub fn rr3_reg_name_of(&self, src_task: u64) -> Option<String> {
        self.by_task.get(&src_task).cloned()
    }

    /// 取某模块的 facts（Task 11 的 spawn 序要用 start_priority 与 entry）
    pub fn rr3_reg_facts(&self, name: &str) -> Option<Rr3ManifestFacts> {
        self.modules.get(name).map(|e| e.facts.clone())
    }

    /// 发布身份门：这条连接是否仍是 `name` 的**在世实例**。
    ///
    /// 归属四道门判的是"名字能不能发这个主题"（`rr3_reg_pub_check`，关联函数，
    /// 看不见在册表）；本函数判的是另一件事："这条连接还配不配代表这个名字"。
    /// 心跳早已是这个口径（`rr3_reg_beat` 按 `by_task` 查 task，被换代/判死的
    /// 一律 `Rejected`），发布面原先只认名字，于是两种旧连接仍能上行 Event：
    /// ① watchdog 判死后条目还在、`src_task` 没变；② 同身份重注册把旧条目整体
    /// 替换（`rr3_reg_add`），旧连接的 task 已从 `by_task` 摘掉。它们发出去的帧
    /// 会以**已不在册的 task** 署名进总线，还能与新实例同主题并存——两个来源、
    /// 一个名字，消费侧无从分辨。判据取"task 相等 + 相位非 Failed"：Degraded 仍
    /// 在世（只是依赖断供），不挡。
    ///
    /// 拒因按 [`Rr3Stale`] 分开返回（批763）：换代 / 判死 / 条目摘除是三种不同的
    /// 运维动作，日志不得再把它们合成一句。换代优先于判死——名字已被新实例接替时，
    /// 读日志的人先要知道"现在是谁"。
    pub fn rr3_reg_pub_gate(&self, name: &str, src_task: u64) -> Result<(), Rr3Stale> {
        let Some(e) = self.modules.get(name) else {
            return Err(Rr3Stale::Absent);
        };
        if e.src_task != src_task {
            return Err(Rr3Stale::Replaced {
                live_task: e.src_task,
            });
        }
        if e.phase == Rr3Phase::Failed {
            return Err(Rr3Stale::Failed);
        }
        Ok(())
    }

    /// 投给除 `exclude_task` 外的所有**活**连接；返回成功入队数。接收者已 drop 不算错。
    /// **只做广播，不看 `frame.header.dst_task`**：该字段原样带上、本函数不读它，所以
    /// 它**不是**单播入口（`expired_fanout` 就把这条事实编码了：
    /// 帧的 dst 写的是已判死的 simb，实际收到的是 sima）。要点名发给某一个模块，请由
    /// conn 层直接用那条连接的 `Sender`，别指望本函数过滤。
    ///
    /// 有界队列的满侧策略（0.0.8b 审计 B-5 初版；本轮审计修正）：`try_send`
    /// 非阻塞——`Full` = 这条连接的 writer 暂时追不上广播（对端主循环在长动作里，
    /// 如 interact 播放整段 TTS），此时**只丢当前帧、保留连接**并计数：
    /// 事件总线是尽力投递，丢帧可由模块侧 seq 缺口对账看见，队列腾空后自动续投。
    /// 旧行为把 `tx=None` 当"断投至重连"，但模块没有重连信号——心跳是独立的
    /// RPC 通道，连接看起来一直活着，于是模块会**永久失聪**直到因别的原因重启；
    /// 一次播放期积压就足以触发，属可用性缺陷。`Disconnected` 才是 writer 真亡，
    /// 才置 `tx=None`。
    /// 广播积压丢帧总数（连接鲁棒性读面）：`ctl.status` 的 `fan_dropped` 列来源，
    /// 事件总线的"尽力投递"必须可观测，不能只留在逐 64 帧一次的日志里。
    /// 点名行在锁内只进 `pending_logs`，由 [`super::rr3_reg_with`] 放锁后落盘。
    pub fn rr3_reg_fan_dropped(&self) -> u64 {
        self.modules.values().map(|e| e.fan_dropped).sum()
    }

    /// 取走锁内收集的待打印行（续轮十七）：由 [`super::rr3_reg_with`] 在放锁后
    /// 逐行落盘。取走即清空——同一行不会被两次临界区重复打印。
    pub fn rr3_logs_take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_logs)
    }

    /// 广播：**帧按值进、由本函数包成一份共享体**（`Rr3FanFrame`）。
    ///
    /// 入参取所有权而不是借用，是为了让"一份 payload 只存在一次"成立：调用方
    /// 每次广播本就新建一帧，借进来再深拷反而多一次分配。
    pub fn rr3_reg_fanout(&mut self, frame: Rr3Frame, exclude_task: u64) -> usize {
        let frame = Arc::new(frame);
        let mut n = 0;
        for (name, e) in &mut self.modules {
            if e.src_task == exclude_task {
                continue;
            }
            let Some(tx) = e.tx.as_ref() else {
                continue;
            };
            match tx.try_send(Arc::clone(&frame)) {
                Ok(()) => n += 1,
                Err(TrySendError::Disconnected(_)) => e.tx = None,
                Err(TrySendError::Full(_)) => {
                    e.fan_dropped = e.fan_dropped.saturating_add(1);
                    // 每 64 帧点名一次：满队列期间不刷屏，又不把丢帧静默掉。
                    // 只入待打印列，落盘在 `rr3_reg_with` 放锁后做（锁内零文件 I/O）。
                    if e.fan_dropped % 64 == 1 {
                        self.pending_logs.push(format!(
                            "广播积压丢帧 {name}：收件队列满（{RR3_FAN_CAP} 帧上界），已丢 {} 帧——保留连接，主循环恢复读取后自动续投",
                            e.fan_dropped
                        ));
                    }
                }
            }
        }
        n
    }

    /// 广播面影子统计（广播面架构 ADR 前哨，0.0.8c）：按各在册模块 manifest
    /// `[events].subscribes` 统计本帧"本应被过滤"的目标连接数——**只记账与点名，
    /// 不改投递行为**（真实投递仍走 [`Self::rr3_reg_fanout`] 全量扇出）。
    /// 计数键：`fanout_shadow_frames`（含本应过滤目标的帧数）、`fanout_shadow_conns`
    /// （帧×连接总数）、`fanout_shadow/<topic>`（主题分账）。主题首次出现时点名
    /// 一条日志；后续由计数面读取，不逐帧刷屏。返回本帧本应过滤的连接数。
    pub fn rr3_reg_shadow(&mut self, topic: &str, exclude_task: u64) -> u64 {
        let n = self
            .modules
            .values()
            .filter(|e| {
                e.src_task != exclude_task
                    && e.tx.is_some()
                    && !e.facts.subscribes.iter().any(|t| t == topic)
            })
            .count() as u64;
        if n == 0 {
            return 0;
        }
        self.rr3_reg_ctr_bump("fanout_shadow_frames", 1);
        self.rr3_reg_ctr_bump("fanout_shadow_conns", n);
        let key = format!("fanout_shadow/{topic}");
        let first = !self.counters.contains_key(&key);
        self.rr3_reg_ctr_bump(&key, n);
        if first {
            self.pending_logs.push(format!(
                "影子统计（subscribes 过滤预演，不改投递）：{topic} 本应过滤 {n} 个连接；全量扇出照旧"
            ));
        }
        n
    }

    /// 广播转发留痕闸：返回 true = 该 topic 的接收连接数相对上次发生变化（含首次），
    /// 调用方据此才落日志。音频流每帧一条会把日志环/落盘冲垮，拓扑变化才值得记。
    pub fn rr3_reg_fan_changed(&mut self, topic: &str, n: usize) -> bool {
        match self.fanout_last.get(topic) {
            Some(&prev) if prev == n => false,
            _ => {
                self.fanout_last.insert(topic.to_string(), n);
                true
            }
        }
    }

    /// 快照按 **task 升序**（不是名字序）：状态广播与运维输出处要靠它对齐 task 号，
    /// 名字序纯属 `BTreeMap<String,_>` 的顺带结果，故必须显式排。
    pub fn rr3_reg_snapshot(&self) -> Vec<(String, u64, Rr3Phase)> {
        let mut v: Vec<(String, u64, Rr3Phase)> = self
            .modules
            .values()
            .map(|e| (e.name.clone(), e.src_task, e.phase))
            .collect();
        v.sort_by_key(|(_, t, _)| *t);
        v
    }

    /// 健康快照：与 `rr3_reg_snapshot` 同一排序（task 升序），每行多带心跳三数。
    /// 数据全部来自既有条目字段，不新增守护状态（ADR-0010 裁定 4）。
    pub fn rr3_reg_health(&self, now_ms: u64) -> Vec<Rr3HealthRow> {
        let mut v: Vec<Rr3HealthRow> = self
            .modules
            .values()
            .map(|e| {
                let streak = self.crash_streak.get(&e.name).copied().unwrap_or(0);
                Rr3HealthRow {
                    name: e.name.clone(),
                    src_task: e.src_task,
                    phase: e.phase,
                    heartbeat_ms: e.facts.heartbeat_ms,
                    watchdog_ms: e.facts.watchdog_ms,
                    since_beat_ms: now_ms.saturating_sub(e.last_beat_ms),
                    boot_ms: self.boot_ms.map(|b| e.registered_at_ms.saturating_sub(b)),
                    fan_dropped: e.fan_dropped,
                    beat_peak_ms: e.beat_peak_ms,
                    crash_streak: streak,
                    restart_exhausted: streak >= RR3_RESTART_FAILURE_CAP,
                }
            })
            .collect();
        v.sort_by_key(|r| r.src_task);
        v
    }

    /// 冷启动基准定格（daemon 启动一次）：`boot_ms` 列 = 注册时刻 - 本基准。
    /// 未定格时 health 的该列为 null（单元/后门路径），不拿 0 冒充"零耗时"。
    pub fn rr3_reg_boot_set(&mut self, boot_ms: u64) {
        self.boot_ms = Some(boot_ms);
    }

    /// 查 `rr3.call` 的被调方（M3 模块间请求路由的路由表读取口）。
    /// 被调条件：**在册且活着**（phase ≠ `Failed` 且 `tx` 存在，与 `rr3_reg_live` 同一判据）
    /// 且 manifest 的 `[rpc].exposes` 里登记了这个 topic——call 的路由表来自被调方
    /// 自己的声明，不走 topics.toml 的发布归属（那是 publish 的检查，与 call 无关）。
    /// 多个模块 exposes 同一 topic 时取 **src_task 最小者**：候选集来自注册期维护的
    /// [`RrdRegistry::exposes`] 索引（升序），首个存活者即最小者，路由不随名字序漂。
    pub fn rr3_reg_callee_for(&self, topic: &str) -> Option<(String, u64)> {
        for task in self.exposes.get(topic)? {
            let Some(name) = self.by_task.get(task) else {
                continue;
            };
            let Some(e) = self.modules.get(name) else {
                continue;
            };
            if e.phase != Rr3Phase::Failed && e.tx.is_some() {
                return Some((e.name.clone(), e.src_task));
            }
        }
        None
    }

    /// 点名投递：按 task 找到那条连接的 `Sender` 投一帧。
    /// 这是 `rr3_reg_fanout` 文档里"要点名请另用 Sender"的那个入口：fanout 的签名
    /// 冻结不动（它只广播），单播由本函数承担。
    ///
    /// 失败分两态（批625）：`Gone` = 不在册 / 已判死 / 写线程已亡；`Full` = 连接
    /// **活着但接收队列满**（慢消费者）。路由面据此分开点名——把"忙"报成"退场"
    /// 会让排障去追一个不存在的死亡；两者的处置也不同（继续等 vs 查死亡）。
    /// 登记一次 rr3.call 在途调用（调用方 task + JSON-RPC id → 被调方 task）。
    pub fn rr3_reg_call_bind(&mut self, caller: u64, id: u64, callee: u64) {
        if self.rpc_calls.len() >= 1024 {
            let first = self.rpc_calls.keys().next().copied();
            if let Some(k) = first {
                self.rpc_calls.remove(&k);
            }
        }
        self.rpc_calls.insert((caller, id), callee);
    }

    /// 应答回程核验并消费在途登记：仅当回包者 task 等于登记的被调方时放行。
    pub fn rr3_reg_call_take(&mut self, caller: u64, id: u64, callee: u64) -> bool {
        if self.rpc_calls.get(&(caller, id)) == Some(&callee) {
            self.rpc_calls.remove(&(caller, id));
            return true;
        }
        false
    }

    /// 清理某条连接（退场/判死）关联的在途 RPC 登记。
    pub(super) fn rr3_reg_call_gc(&mut self, task: u64) {
        self.rpc_calls
            .retain(|&(caller, _), callee| caller != task && *callee != task);
    }

    pub fn rr3_reg_send_to(&self, task: u64, frame: Rr3Frame) -> Result<(), Rr3SendMiss> {
        let Some(name) = self.by_task.get(&task) else {
            return Err(Rr3SendMiss::Gone);
        };
        let Some(entry) = self.modules.get(name) else {
            return Err(Rr3SendMiss::Gone);
        };
        if entry.phase == Rr3Phase::Failed {
            return Err(Rr3SendMiss::Gone);
        }
        let Some(tx) = entry.tx.as_ref() else {
            return Err(Rr3SendMiss::Gone);
        };
        match tx.try_send(Arc::new(frame)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(Rr3SendMiss::Full),
            Err(TrySendError::Disconnected(_)) => Err(Rr3SendMiss::Gone),
        }
    }

    /// 写入 boot 投递名单（批520）：daemon 在投完 boot 队列后一次性调用。
    /// 只收**成功投递**的名字——被仲裁拒绝、缺格跳过、预降级不 spawn 的都不在分母里。
    pub fn rr3_reg_boot_cohort(&mut self, names: Vec<String>) {
        self.boot_names = names;
    }

    /// boot 核对读数（批520，批522 增"已退场"）：以 **投递名单**为分母的四分账；
    /// 名单为空返回 `None`。
    ///
    /// "活着"与 [`Self::rr3_reg_live`] 同一判据（phase ≠ `Failed` 且 `tx` 存在）。
    /// 为什么不再用 `owned` − `modules` 的差集（批508/515 的旧读法）：`owned` 在
    /// 收尸时撤下、`modules` 在显式退场时摘除，**注册成功后失效**的模块会从两边
    /// 同时消失——差集为空、在册数变小，却没有任何一行点名它；分母（我原本起了
    /// 几个）也随之丢失，读者只剩一个无法对账的数字。名单是 boot 那一刻的定格，
    /// 不随生命周期缩水，故四分账的合计恒等于名单长度。
    /// 不在册时按 `stopped` 集区分"注册后显式退场"与"从未入册"（批522）——两者
    /// 处置入口不同，报同一句"未完成注册"会把正常退场误报成启动故障。
    pub fn rr3_reg_boot_view(&self) -> Option<Rr3BootReadout> {
        if self.boot_names.is_empty() {
            return None;
        }
        let mut up = 0_usize;
        let mut max = 0_u64;
        let (mut dead, mut left, mut absent) = (Vec::new(), Vec::new(), Vec::new());
        for name in &self.boot_names {
            let Some(e) = self.modules.get(name) else {
                if self.stopped.contains(name) {
                    left.push(name.clone());
                } else {
                    absent.push(name.clone());
                }
                continue;
            };
            if e.phase != Rr3Phase::Failed && e.tx.is_some() {
                up += 1;
                max = max.max(e.registered_at_ms);
            } else {
                dead.push(name.clone());
            }
        }
        Some(Rr3BootReadout {
            up,
            max_ms: max,
            dead,
            left,
            absent,
        })
    }
}

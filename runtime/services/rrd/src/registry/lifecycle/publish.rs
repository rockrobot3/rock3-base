// SPDX-License-Identifier: Apache-2.0
//! 发布归属判定（三层安全顺序）与拒绝计数、全局低电闸。

use super::super::*;

impl RrdRegistry {
    /// 主题首段（命名空间）：`a/b` → `a`，无分隔符即整串。
    fn rr3_pub_head(topic: &str) -> &str {
        topic.split('/').next().unwrap_or("")
    }

    /// 前三层安全判据的前两层：保留命名空间 → 前缀越权。
    fn rr3_pub_namespace(
        sender_name: &str,
        topic: &str,
        topics: &Rr3TopicSet,
    ) -> Result<(), Rr3PublishDeny> {
        if crate::topics_load::rr3_topics_reserved(topic) {
            return Err(Rr3PublishDeny::ReservedNamespace {
                topic: topic.to_string(),
            });
        }
        if Self::rr3_pub_head(topic) != sender_name {
            return Err(Rr3PublishDeny::ForeignPrefix {
                topic: topic.to_string(),
                owner: owner_for_echo(topics.rr3_topic_owner(topic)),
                sender: sender_name.to_string(),
            });
        }
        Ok(())
    }

    /// 发布归属判定。三层顺序即安全语义：下行冒充 → 前缀越权 → 未在册，`Ok` 之前再把
    /// 主题集里登记的 owner 与发送方比一次（见末段）。
    /// 关联函数（不碰 self），故生产路径与测试路径完全同码。
    ///
    /// 顺序不是洁癖：`rr3-runtime/*` 的冒充者在主题集里可以"合法在册"（owner 就写
    /// `rr3-runtime`），若先查前缀或先查在册，它会得到 ForeignPrefix/Ok 而不是"冒充"这条
    /// 最严重的定性。rrd 自己是该命名空间唯一合法发布者，走的是下行广播路径，不调本函数。
    ///
    /// **`sender_name` 的来源是调用方必须保证的前提，本函数无法替你保证**：签名收
    /// `&str`、不碰 `self`，所以它既不知道这个名字是否在册（从未注册、或已 `Failed`
    /// 的名字照样能拿到 `Ok`），也不知道它是不是报文里编出来的。唯一的防线建在调用侧：
    /// `sender_name` 必须是**这条连接的登记期身份**——`rr3_publish` 取 `me.name`
    /// （与 `me.task` 出自同一次 `rr3_reg_add`），分发段已强制帧上的 `src_task` 等于
    /// `me.task`；**绝不得取自帧体或注册报文里自称的 name 字段**。`rr3_reg_name_of`
    /// 是同一事实的反查读面，目前只用于测试断言 `by_task` 不残留旧映射，不在发布路径上。
    ///
    /// 末段的 owner 比对不是重复劳动：首段 == `sender_name` 只是主题串的**语法**事实，
    /// `rr3_topic_owner(topic) == sender_name` 才是**在册表登记的事实**。二者今天恒等，
    /// 是因为 `rr3_topic_check` 强制"首段 == owner"，而那条前置只在 `rr3_topics_load`
    /// 的装载路径上被强制；`rr3_topic_parse` 本身是 public，绕开 check
    /// 造一张"首段是 rr3-sima、登记 owner 是 rr3-simb"的表并不费力。安全判定不该押在
    /// "上游一定查过"上，故这里就地把两条都查一遍（多一次 O(log n) 查表，无副作用）。
    pub fn rr3_reg_pub_check(
        sender_name: &str,
        topic: &str,
        topics: &Rr3TopicSet,
    ) -> Result<(), Rr3PublishDeny> {
        Self::rr3_pub_namespace(sender_name, topic, topics)?;
        rr3_pub_registered(topic, topics)?;
        // 首段相符只说明主题串"写着是这个命名空间"；在册 owner 是别人就是越权。
        // 取不到 owner（登记表里 owner 缺失 = 没写这个键，解析成空串）同样按越权拒，
        // 绝不因"查不到"而放行；回显与另一条 ForeignPrefix 分支一致地写 `?`（同走
        // `owner_for_echo`）。
        rr3_pub_owner(sender_name, topic, topics)
    }

    /// 在册 owner 与发送方是否不符。
    pub(crate) fn rr3_owner_mismatch(owner: Option<&str>, sender: &str) -> bool {
        owner != Some(sender)
    }

    /// 记一次越权/被拒发布。只加计数：生命周期状态与别人的转发都不受影响。
    /// 饱和加：计数器撞顶（u32）后停在原值，绝不回绕成 0（回绕等于把审计线索抹平）。
    pub fn rr3_reg_note_denied(&mut self) {
        self.denied_publish = self.denied_publish.saturating_add(1);
    }

    /// 归属拒的记账 + 留痕（批81）：除总数外点名"谁、发了什么主题、被哪一层拒"。
    /// 首见必落一行、同一 (模块, 主题) 此后每 64 次再落一行——越权若来自写错的
    /// 模块，第一条就够定位；重复刷屏会把日志环冲垮（与广播丢帧同一节奏）。
    /// 行只进 `pending_logs`，由 [`crate::registry::rr3_reg_with`] 放锁后落盘。
    pub fn rr3_reg_note_deny(&mut self, name: &str, topic: &str, deny: &Rr3PublishDeny) {
        self.rr3_reg_note_denied();
        let Some(n) = self.rr3_deny_slot(format!("{name}\u{1}{topic}")) else {
            return;
        };
        if n % RR3_REJ_LOG_EVERY == 1 {
            self.pending_logs.push(format!(
                "发布被拒 {name}: {topic} —— {deny}（同名同题累计 {n} 次，此后每 {RR3_REJ_LOG_EVERY} 次再报）"
            ));
        }
    }

    pub fn rr3_reg_denied(&self) -> u32 {
        self.denied_publish
    }

    /// 身份面拒收（发布资格，批614；批763 按拒因分开点名）：连接已换代、已被
    /// 判死或名字已摘除时，Event 不入总线、低电兜底也不参与。只节流留痕，**不回帧**
    /// ——对端已不是这条名字的在世实例，回错误帧既无处可去，也可能把它的 reader
    /// 卡在写超时上。
    /// 与 `rr3_reg_note_deny` 共用节流表 `deny_logged`（键带 `task:` 前缀），且
    /// **不碰** `denied_publish`：那个数的口径只绑"被拒的越权发布"，身份面拒收
    /// 不是越权。`stale` 由 [`Self::rr3_reg_pub_gate`] 在同一临界区给出。
    pub fn rr3_reg_note_stale(&mut self, name: &str, src_task: u64, stale: &Rr3Stale) {
        let Some(n) = self.rr3_deny_slot(format!("{name}\u{1}task:{src_task}")) else {
            return;
        };
        if n % RR3_REJ_LOG_EVERY == 1 {
            self.pending_logs.push(format!(
                "发布拒收 {name}(task={src_task})：{stale}，Event 不入总线、低电兜底不参与（累计 {n} 次，此后每 {RR3_REJ_LOG_EVERY} 次再报）"
            ));
        }
    }

    /// 留痕闸槽（批769）：键由对端可控输入生成，表必须有上限——未达上限时
    /// 新建键并计数，到顶后**不再新建**（不逐键点名），仅返回 None；已有键
    /// 照常计数。两种键（`name␁topic` / `name␁task:N`）共用同一张表与上限。
    fn rr3_deny_slot(&mut self, key: String) -> Option<u64> {
        if !self.deny_logged.contains_key(&key) && self.deny_logged.len() >= RR3_DENY_LOG_MAX {
            self.rr3_deny_full_note();
            return None;
        }
        let slot = self.deny_logged.entry(key).or_insert(0);
        *slot = slot.saturating_add(1);
        Some(*slot)
    }

    /// 到顶点名（恰一次）：新键因表满被拒建时落一行，运维据此知道"后续新键
    /// 不再逐键点名"，而不是以为坏发布突然消失。
    fn rr3_deny_full_note(&mut self) {
        if !self.deny_full_noted {
            self.deny_full_noted = true;
            self.pending_logs.push(format!(
                "发布拒绝节流表已满 {RR3_DENY_LOG_MAX} 键：后续新键不再逐键点名（拒绝总数与应答照常）"
            ));
        }
    }

    /// 置全局低电旗。返回是否为**首次**置位（上升沿）——conn 用它保证同一次低电段
    /// 只广播一次 `rr3-runtime/system/power`（重复 battery/low 不重复点名）。
    /// `now_ms` 只在上升沿落账（置位时刻）；重复置位不刷新它，否则"置位多久"会被
    /// 同一低电段里重复到达的 battery/low 反复推到当下。
    pub fn rr3_reg_lp_raise(&mut self, now_ms: u64) -> bool {
        let rising = !self.low_power;
        self.low_power = true;
        if rising {
            self.lp_since_ms = Some(now_ms);
        }
        rising
    }

    /// 清全局低电旗（批N5 件二笔3，§17 运维留痕"low_power 旗补解除路径"）。
    /// 返回是否为真**下降沿**（此前确实在低电段）——conn 用它保证同一次低电段
    /// 只广播一次 `reason=battery-ok` 的解除点名（重复 battery/ok 不重复广播）。
    /// 与 raise 同一张表同一面：两个沿一个对，谁触发谁点名。置位时刻同批清掉，
    /// 下一段低电重新记——两段之间的时长不是"已置位"。
    pub fn rr3_reg_lp_lower(&mut self) -> bool {
        let falling = self.low_power;
        self.low_power = false;
        self.lp_since_ms = None;
        falling
    }

    /// 低电沿 + 身份门（同一临界区，批625）：发布转发与低电兜底分属两段锁，
    /// 中间恰逢同身份重注册时，旧连接仍能改全局低电旗——清旗会放行新 spawn，
    /// 安全兜底就交给了无主数据。把身份判据与旗动作并进同一把锁关死这个窗口。
    /// 返回 `None` = 本连接已不是在世实例（已按 [`Self::rr3_reg_note_stale`]
    /// 节流留痕）；`raise` 由 conn 按主题给出（低电置位 / 恢复清位）。
    pub fn rr3_reg_lp_edge(
        &mut self,
        name: &str,
        src_task: u64,
        raise: bool,
        now_ms: u64,
    ) -> Option<bool> {
        if let Err(stale) = self.rr3_reg_pub_gate(name, src_task) {
            self.rr3_reg_note_stale(name, src_task, &stale);
            return None;
        }
        Some(if raise {
            self.rr3_reg_lp_raise(now_ms)
        } else {
            self.rr3_reg_lp_lower()
        })
    }

    /// supervisor 的 spawn 漏斗（`rr3_boot_spawn`）每 spawn 前读这一问。
    pub fn rr3_reg_lp_is_set(&self) -> bool {
        self.low_power
    }

    /// 低电旗已置位多久（毫秒，单调轴）；未置位回 `None`。
    /// 只服务周期摘要的"卡住可判"——不参与任何 spawn/解除判定。
    pub fn rr3_reg_lp_age_ms(&self, now_ms: u64) -> Option<u64> {
        self.lp_since_ms.map(|at| now_ms.saturating_sub(at))
    }
}

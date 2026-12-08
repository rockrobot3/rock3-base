// SPDX-License-Identifier: Apache-2.0
//! registry 的类型模型：阶段/错误/回报枚举、到期与重启计划、上限常量与
//! 纯策略函数（退避档、退出码→相位）。本文件不持有状态、不碰 I/O——
//! 状态机本体在 lifecycle.rs，查询与扇出在 view.rs。
use super::RrdRegistry;
use rr_ipc::Rr3Frame;
use rr_registry::Rr3TopicSet;
use std::fmt;
use std::sync::Arc;

/// 在册模块上限（spec §10 K3：v0.0.1 目标 5+1 模块，留余量并拒超额）
pub const RR3_REG_MAX_MODULES: usize = 16;

/// 发布留痕闸键上限（批769）：键由对端可控输入生成（主题串、换代 task 号），
/// 不设上限等于把 rrd 内存交给坏客户端。在册模块 ≤16、每条 16 键余量已够覆盖
/// 正常故障面；到顶后新键不再逐键点名（拒绝总数与应答照常），并点一次名。
pub const RR3_DENY_LOG_MAX: usize = 256;

/// 拒绝点名节奏（批770）：首见（第 1 次）与其后每 N 次放行一行。注册表的两路
/// 留痕与 conn 的拒心跳/坏发布节流共用这一个数——各写各的 64 迟早漂成两种节奏。
pub const RR3_REJ_LOG_EVERY: u64 = 64;

/// 单连接广播收件队列上界（帧数）。有界化是 OOM 防线：不读 socket 却继续喂心跳的
/// 僵尸订阅者，无界队列会让 rrd 积压到进程被杀（0.0.8b 审计 B-5 实锤，Task 10
/// carry 本轮落地）。128 帧 × 音频片 ~11KB ≈ 1.4MB/连接最坏，×16 连接上限
/// ≈ 22MB——Pi/RK3566 量级可承受。队列满 = 该连接判慢，断投点名（见 fanout）。
pub const RR3_FAN_CAP: usize = 128;

/// 广播收件队列里的帧：**一份帧多连接共享**。
///
/// 队列元素曾是 `Rr3Frame` 本体，于是每次扇出都要为每个收件连接深拷一份 payload
/// （`Vec<u8>`）——一条 128ms 音频片约 11KB、六连接就是一帧 66KB 的复制，扇出
/// 锁还压在这段复制上。改共享后：**一份 payload 只存在一次**，每连接只加一次
/// 引用计数；帧在入队后不可变，读侧与写侧都是 `&Rr3Frame`，线上字节不变。
pub type Rr3FanFrame = Arc<Rr3Frame>;

/// 重启退避表（倍数 × restart_base_ms），末档封顶 60×base（spec §5.3）
pub const RR3_RESTART_BACKOFF: [u64; 7] = [1, 2, 4, 8, 16, 32, 60];

/// 连续失败上限：到顶即 failed 并永久停止重启（spec §5.3）
pub const RR3_RESTART_FAILURE_CAP: u32 = 5;

/// 达上限停止重启的统一文案：到期判死（挂死进程）与收尸（已退出）两条路共用，
/// 保证"停止重启"只有一种说法、两路都点名。
pub fn rr3_cap_note(name: &str, streak: u32) -> String {
    format!(
        "停止重启 {name}：连续崩溃 {streak} 次达上限（{RR3_RESTART_FAILURE_CAP}），运行时不再自动拉起——修复根因后重启 rrd 才会重新装载（spec §5.3）"
    )
}

/// 到期原因。`Rr3Expiry::reason` 是 `&'static str`，让日志与集成测试可以逐字比对；
/// 注册完成前超时（`pre_register_timeout_ms`）的判定在 conn 层，届时新增取值即可。
pub const RR3_EXPIRE_HEARTBEAT_TIMEOUT: &str = "heartbeat_timeout";

/// 生命周期阶段。本文件**当前可发生**的转移：
/// `registered → running`（`rr3_reg_beat` 回报 `Rr3Beat::Promoted`）、
/// `registered | running → failed`（`rr3_reg_expire` 超时、`rr3_reg_death` 退出、
/// `rr3_reg_child_exit` 收尸）、`running → degraded`（`rr3_reg_degrade`：required
/// 能力的提供者全灭，ADR-0009 裁定 3）、`degraded → running`（`rr3_reg_undegrade`：
/// 任一提供者回 Running 且全部 required 能力重新就位）。
/// `Degraded` 的语义 = 既有兜底：心跳只续命不升级（`rr3_reg_beat` 归 `Kept`，一颗心跳
/// 不许把降级标注抹平）；降级**不**重启、不吃预算、不经 supervisor（裁定 4——下游进程
/// 没病，重启治不了依赖缺失）。
/// failed 之后同身份可重注册（换新 task 号），旧条目整体替换。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3Phase {
    /// 已注册、尚未收到任何心跳：此刻不判活（legacy 教训 76c0ad8）
    Registered,
    Running,
    /// required 能力的全部提供者离开 Running（ADR-0009 裁定 3；写入方
    /// `rr3_reg_degrade`，解除方 `rr3_reg_undegrade`）
    Degraded,
    Failed,
}

impl Rr3Phase {
    /// 下行广播 `rr3-runtime/module/state` 里回显的阶段名（spec §5.0）
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Running => "running",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3RegisterError {
    Duplicate { name: String, src_task: u64 },
    ReservedName { name: String },
    Capacity { limit: usize },
}

impl fmt::Display for Rr3RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate { name, src_task } => {
                write!(f, "模块 {name} 已在册（task={src_task}），拒绝重复注册")
            }
            Self::ReservedName { name } => {
                write!(f, "模块名 {name} 属内建命名空间保留号，拒绝注册")
            }
            Self::Capacity { limit } => write!(f, "在册模块已达上限 {limit}，拒绝注册"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3PublishDeny {
    ReservedNamespace {
        topic: String,
    },
    /// `owner` 回显主题集里登记的 owner；**取不到就回显 `?`**——主题根本不在册、或在册但
    /// 登记文本没写 owner（解析成空串）都算取不到，两条分支同一写法（两处构造点共用
    /// `owner_for_echo`），不留"一会儿空串一会儿 `?`"的两种未知。
    /// 两条都是**终判拒绝**（这一条发布已经被拒了），不是"owner 未知、待定再查"——
    /// 日志读者别把 `owner=?` 读成待办事项。
    ForeignPrefix {
        topic: String,
        owner: String,
        sender: String,
    },
    /// "未注册"指的是**主题**不在主题集里（首段与发送方相符、名字却拼错或没登记），
    /// **不是**指发送方那个模块没在册：本函数是关联函数、不碰 `self`，看不见在册表。
    NotRegistered {
        topic: String,
    },
}

impl fmt::Display for Rr3PublishDeny {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedNamespace { topic } => write!(
                f,
                "拒绝 {topic}：rr3-runtime/* 是守护进程的下行广播，模块不得冒充"
            ),
            Self::ForeignPrefix {
                topic,
                owner,
                sender,
            } => {
                write!(f, "越权发布 {topic}（owner={owner}，发送方={sender}）")
            }
            Self::NotRegistered { topic } => write!(f, "未注册主题 {topic}，拒绝发布"),
        }
    }
}

/// 发布身份门的拒因（批763）：三种拒因的运维动作不同，日志必须能分开。
/// 旧口径把三者写在同一句"已换代或已被判死"里——读日志的人还要再查在册表
/// 才知道该查换代跟进、崩溃账还是摘除原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3Stale {
    /// 在册表已无此名字（注销后摘除、上限回收等）
    Absent,
    /// 同名已被新实例接替：`live_task` 是在册实例的 task
    Replaced { live_task: u64 },
    /// 本实例还在册，但相位已是 `Failed`（判死/退出，待 supervisor 处置）
    Failed,
}

impl fmt::Display for Rr3Stale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => write!(f, "本名字已不在册（条目已摘除）"),
            Self::Replaced { live_task } => {
                write!(f, "本连接已换代（在册实例 task={live_task}）")
            }
            Self::Failed => write!(f, "本实例已被判死（相位 failed，待 supervisor 处置）"),
        }
    }
}

/// watchdog 到期回报。`elapsed_ms` / `watchdog_ms` 必须由**判定处**一并交出：
/// 线程侧要在日志里写清"距上次心跳 501ms ≥ 超时 500ms"，而表外的人拿不到 `last_beat_ms`
/// （`rr3_reg_facts` 只给 manifest 事实，不给心跳时刻）。少了这两个字段，日志就只能写
/// "判死了"，线上用例便无法把"判得对不对"钉成内容断言，只能靠掐时间——那是随机红的来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3Expiry {
    pub name: String,
    pub src_task: u64,
    pub reason: &'static str,
    pub elapsed_ms: u64,
    pub watchdog_ms: u64,
    /// 到期那一路的记账结果（D-8）：`always`/`on-failure` 都给计划，`never` 给 None。
    /// 11a 的 daemon 侧**只收下不使用**（`let _ = ex.restart;`）——真正接管它的是 11b 的
    /// supervisor；11a 若在这条路上打"重启计划"日志会当场打死 `e2e_watchdog` 的 W4。
    pub restart: Option<Rr3RestartPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3RestartPlan {
    pub name: String,
    pub attempt: u32,
    pub delay_ms: u64,
    pub entry: String,
    /// 本计划被低电旗拒绝后重新入表的次数（0 = 从未被拒）。**只服务打点限流**，
    /// 不参与重启预算（被拒不记账）与退避计算（重试间隔固定）；旗解除后计划
    /// 照原样执行一次。没有它时"拒绝 spawn"每 5s 两行，一个被扣模块约
    /// 3.5 万行/天（批679 实测面）。
    pub holds: u32,
}

/// boot 核对读数（批520，批522 增"已退场"一类）：以 **boot 投递名单**为分母的四分账。
///
/// 为什么不是两个数（批515 的 owned 在册数）：`owned` 在子进程收尸时就被撤下，
/// `modules` 在显式退场时被摘除——"注册成功后又死掉"的模块在核对点既不算 owned
/// 也不在差集里，于是旧读数会把它从两边同时抹掉，日志只剩一个比 `已投递` 小的
/// 在册数，没有名字。本结构把名单里的每一项归入且仅归入一类：
/// `up`（在册且活着）＋ `dead`（在册但无活连接）＋ `left`（注册后显式退场）
/// ＋ `absent`（从未入册）＝ 名单长度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3BootReadout {
    /// 在册且活着（phase ≠ Failed 且 tx 存在，与 `rr3_reg_live` 同一判据）的个数
    pub up: usize,
    /// 上述模块里最晚的注册时刻（同一单调毫秒轴；`up == 0` 时为 0，不冒充耗时）
    pub max_ms: u64,
    /// 在册但已无活连接的模块名（注册后失效：崩溃判死/收尸后的 Failed 条目）
    pub dead: Vec<String>,
    /// 注册后**显式退场**（unregister）的模块名：`stopped` 集里有它、核对点已不在册。
    /// 与 `absent` 分开（批522）——这类模块完成过注册，报"未完成注册"是错的。
    pub left: Vec<String>,
    /// boot 名单里从未出现在在册表中的模块名（没连上总线或握手失败）
    pub absent: Vec<String>,
}

/// `rr3.ctl.health` 的一行（ADR-0010 裁定 4）：快照行 + 心跳/看门狗配置 + 距上次心跳。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3HealthRow {
    pub name: String,
    pub src_task: u64,
    pub phase: Rr3Phase,
    pub heartbeat_ms: u64,
    pub watchdog_ms: u64,
    /// 判定处回显 `now - last_beat_ms`（与 `Rr3Expiry.elapsed_ms` 同一条理据：
    /// 表外的人拿不到 `last_beat_ms`，少回显就只能靠掐时间，那是随机红的来源）
    pub since_beat_ms: u64,
    /// 注册完成距 daemon 起点的毫秒数（冷启动观测；基准未定格时为 None——
    /// 后门/单元构造路径不造假值，与降级原因 null 同口径）。
    pub boot_ms: Option<u64>,
    /// 该模块收件队列满导致的广播丢帧累计（连接鲁棒性：慢消费者要能点名，
    /// 不能只留一个全局总数）。
    pub fan_dropped: u64,
    /// 稳态心跳间隔峰值（实时性长尾）：点读 `since_beat_ms` 会错过两次采样之间的
    /// 抖动，峰值把"曾经逼近看门狗"这件事留在表里（首拍不计，见 Entry 注释）。
    pub beat_peak_ms: u64,
    /// 连续崩溃连击（跨重注册）：达 `RR3_RESTART_FAILURE_CAP` 即永久停止重启。
    pub crash_streak: u32,
    /// 是否已达重启上限：运行级终态（不再自动拉起），外部据此判定"永久降级"。
    pub restart_exhausted: bool,
}

/// 心跳回报（D-6）：11b 要"广播一次 running"，而"一次"必须建立在
/// "这是注册后被接受的第一颗心跳"上，故 `rr3_reg_beat` 不能只回 bool。
/// 拒因两态（批764）：不在册（`Rejected`）与已判死（`Expired`）的下一步不同——
/// 前者重连重注册，后者退出等 supervisor 重启（补心跳不能复活）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3Beat {
    /// 不在册的 task（已注销、已换代、或从未分配）
    Rejected,
    /// 条目在册但相位已是 `Failed`：拒绝续命/升级
    Expired,
    /// 已经是 running（或未来的 degraded）：只刷新到期基准
    Kept,
    /// registered → running：**只有这一条**让 conn 广播一次 state
    Promoted,
}

/// 死亡处理的终态回报（conn 收尾那一路）。三条公开路（conn EOF / watchdog 到期 / 子进程退出码）
/// 的记账都在 `rr3_charge` 汇成唯一一本账；本枚举只描述"调用方该不该广播、要不要等退出码"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3Death {
    /// 本守护起的模块：conn 一句都不广播，退出码那一路负责整条终态
    DeferredToExitStatus,
    /// 已被 watchdog 判死，或这条连接已被同身份新实例接替（换代）：不重复广播、
    /// 不重复记账（ledger R-A4 在这一条上结清；换代的判据是 task 不符，批616）
    Silent,
    /// 刚由 live 转终态（或本就不在册 = unregister 后的收尾）：调用方须广播一条 state
    Broadcast { plan: Option<Rr3RestartPlan> },
}

impl Rr3Death {
    /// 取出重启计划：只有 `Broadcast` 携带计划，其余一律 None
    pub fn rr3_plan(self) -> Option<Rr3RestartPlan> {
        match self {
            Rr3Death::Broadcast { plan } => plan,
            _ => None,
        }
    }
}

/// 子进程退出码那一路的回报（11b 的 supervisor 收尸用；11a 只把表级记账钉死）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3ChildExit {
    /// 条目还活着：已置 failed 并记账，调用方按 `rr3_phase_for_exit(clean_exit)` 广播
    Crashed {
        src_task: u64,
        clean_exit: bool,
        plan: Option<Rr3RestartPlan>,
    },
    /// 从未注册且已 stopped，或条目早已 failed：静默
    Silent,
    /// 子进程在注册成功之前就退出了：没有条目可广播，但已按 name 记过账
    EarlyExit { plan: Option<Rr3RestartPlan> },
}

/// 死因 → 下行 state 相位名的唯一映射（D-7）：conn 收尾与 11b 的 supervisor 两个广播点都必须
/// 经它。今天这条映射原来只写在 `conn.rs` 的 `if clean_exit` 里，11b 再加一个广播点就是两处真值。
pub fn rr3_phase_for_exit(clean_exit: bool) -> &'static str {
    if clean_exit {
        "unregistered"
    } else {
        "failed"
    }
}

/// `ForeignPrefix.owner` 的回显唯一写法：在册但登记文本没写 owner 键（解析成空串）与
/// 根本不在册（None）都渲染 `?`。`rr3_reg_pub_check` 的两处 `ForeignPrefix` 构造点
/// 都必须经它——任何一处绕过它就会把"同一种未知"写成两种回显（由
/// `foreign_mark_ctor` 钉住）。
pub(super) fn owner_for_echo(registered: Option<String>) -> String {
    registered
        .filter(|o| !o.is_empty())
        .unwrap_or_else(|| "?".to_string())
}

/// 主题在册判据（第三层归属门；未在册回 NotRegistered）。
pub(super) fn rr3_pub_registered(topic: &str, topics: &Rr3TopicSet) -> Result<(), Rr3PublishDeny> {
    if topics.rr3_topic_contains(topic) {
        return Ok(());
    }
    Err(Rr3PublishDeny::NotRegistered {
        topic: topic.to_string(),
    })
}

/// 在册 owner 与发送方比对（末段判据；取不到 owner 同样按越权拒）。
pub(super) fn rr3_pub_owner(
    sender: &str,
    topic: &str,
    topics: &Rr3TopicSet,
) -> Result<(), Rr3PublishDeny> {
    let owner = topics.rr3_topic_owner(topic);
    if RrdRegistry::rr3_owner_mismatch(owner.as_deref(), sender) {
        return Err(Rr3PublishDeny::ForeignPrefix {
            topic: topic.to_string(),
            owner: owner_for_echo(owner),
            sender: sender.to_string(),
        });
    }
    Ok(())
}

/// 运维计数聚合表的键数上界：模块自报键是**外部输入**（心跳 `counters`），
/// 键只增不减且随 write-through 落盘——故障模块每拍换键可把内存/计数器文件
/// 撑爆。六模块的静态键集远小于本值；越界即拒新键并一次性点名（既有键照常
/// 累加，不丢历史账）。
pub(crate) const RR3_CTR_KEY_CAP: usize = 4096;

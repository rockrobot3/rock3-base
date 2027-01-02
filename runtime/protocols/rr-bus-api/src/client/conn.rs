// SPDX-License-Identifier: Apache-2.0
//! 连接建立、注册、心跳线程与超时收尾。

use std::collections::{BTreeMap, HashMap};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// 原子计数器型（task 序号 / JSON-RPC id 两处单调计数器的承载型，批N8 件三）：
/// 64 位平台走 AtomicU64；32 位目标（xtensa esp32 的 espidf 档 std 无 64 位原子）
/// 退 AtomicU32——两处都是进程内单调计数器，esp32 档生命周期内不触回绕面。
#[cfg(target_pointer_width = "64")]
type AtomicCounter = std::sync::atomic::AtomicU64;
#[cfg(not(target_pointer_width = "64"))]
type AtomicCounter = std::sync::atomic::AtomicU32;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rr_core::runtime::Rr3ModuleRuntime;
use rr_core::{rr3_frame_compose, RR3_TASK_RRD, RR3_TRACE_ID_DIRECT};
use rr_ipc::{
    opcode, rr3_body_encode, Rr3Frame, Rr3PayloadType, RR3_BUS_PATH_ENV, RR3_UDS_PATH_DEFAULT,
};
use serde_json::{json, Value};

use super::parse::{rr3_entry_absolutize, rr3_manifest_ident, Rr3BusIdentity};
use super::sub::rr3_reader_loop;

mod hb;
mod io;
mod reg;
use hb::rr3_spawn_hb;
use io::rr3_open_sock;
use reg::{rr3_register, Rr3ReaderGuard};

/// 注册应答等待上界：注册是连接的第一件事，卡死在这里没有观察价值
const RR3_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// 写帧超时（对端不读时 5s 内必须显形）：与 rrd 出向写超时、心跳 RPC 超时同档。
const RR3_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// 心跳**连续失败拍数**上界（超限才退出交给 supervisor 裁定）。
///
/// 旧版单拍失败即 `process::exit(1)`：一次 5s RPC 超时（rrd 瞬时负载、GC/STW、
/// 调度抖动、对端短暂忙）就把整个模块杀掉重启——重启本身又要重注册，故障被
/// 放大成周期性抖动。心跳的语义是"我还活着"，短时失联应由下一拍自然修复；
/// 连丢 3 拍（≈3×心跳周期 + 3×5s 超时上界）才是真失联，此时退出仍由
/// restart_policy 接管。
const RR3_HEARTBEAT_MAX_MISSES: u32 = 3;

/// 收件箱（非应答帧）队列上界（帧数，0.0.8b 审计 B-6 立规，2026-11-22 修满侧策略）。
///
/// 旧策略"满箱 → reader 阻塞在 send"有两个致命后果：① reader 连心跳应答也读不到，
/// 一次合法的长动作（Pi 实测 brain ASR 超时重试 16.8s；interact 播放整段 TTS 同理）
/// 被放大成"心跳连续 3 拍失败 → 模块自杀"；② rrd 侧 writer 被回压拖住，广播队列
/// 连带积压丢帧（同一故障被记两遍）。总线对 Event 的契约本来就是**尽力投递**
/// （rrd 的 fanout 满队列同样只丢帧不拖连接），客户端没有理由把尽力投递升级成
/// 阻塞回压。
///
/// 现策略：inbox 走无界通道 + 显式 `inbox_len` 水位——满箱时 **Event/Stream 帧
/// 丢弃并记 [`RR3_COUNTER_INBOX_BACKLOG_DROP`]**，Request/Notification 一律入箱
/// （控制面不丢），reader 永不停在 send 上。最坏驻留 ≈ 256 帧（~2.8MB），事件
/// 缺口由计数显式可见，模块主循环恢复后按序排空积压帧。
pub(super) const RR3_INBOX_CAP: usize = 256;

/// 满箱丢弃计数键（随心跳 counters 上行，`rr3-ctl counters` 可见）。
/// 非零 = 主循环曾被长动作占住、事件面出现缺口——显式记账，不静默。
pub(super) const RR3_COUNTER_INBOX_BACKLOG_DROP: &str = "inbox_backlog_drop";

/// 单调时基（0.0.5 批I A-2）：ADR-0018 裁定 3"单调时基"的 **std 驱动器侧供给**
/// ——`Instant` 锚点起的相对毫秒，墙钟回拨/跳变不影响拍点判定。旧实现用
/// `SystemTime` 却自称"单调"是误称，本型纠正；与 rrd 侧 watchdog 的 ms 语义
/// 同构（rrd 同样是进程内单调毫秒）。`rr3.heartbeat` 的 `timestamp_ns` 仍走
/// 墙钟（契约规定 CLOCK_REALTIME，见 [`rr3_now_ns`]）。
/// `Clone`/`Copy`（0.0.8 批844 C3a）：只含 `Instant` 锚点，副本与原值同一时基——
/// 轮次工作线程持副本算唤醒窗与轮末基准，与事件泵读到的毫秒同轴（不另起锚点）。
#[derive(Clone, Copy)]
pub struct Rr3TimeBase {
    anchor: Instant,
}

impl Rr3TimeBase {
    /// 以当下为锚点新建
    pub fn rr3_time_base_new() -> Self {
        Self {
            anchor: Instant::now(),
        }
    }

    /// 锚点起的单调毫秒（机制核 [`Rr3ModuleRuntime`] 注入时钟的 std 供给；
    /// 模块业务线程的限速门/节拍同用此型，只看间隔不看绝对值）
    pub fn rr3_now_ms(&self) -> u64 {
        self.anchor.elapsed().as_millis() as u64
    }
}

pub(super) struct Rr3Inner {
    pub(super) task: AtomicCounter,
    pub(super) name: String,
    /// 写半边（reader 线程持有读半边的另一个句柄）
    pub(super) sock: Mutex<UnixStream>,
    /// 独立收尾句柄（shutdown 不需取 `sock` 锁，写阻塞时收尾不被卡住）
    ctl: UnixStream,
    /// 本连接写超时（错误点名与超时后收尾共用）
    wr_timeout: Duration,
    /// JSON-RPC id → 应答邮箱（先注册后写帧，杜绝"应答先到邮箱不存在"的竞态）
    pub(super) pending: Mutex<HashMap<u64, SyncSender<Result<Value, String>>>>,
    /// 非应答帧（Event / Notification / 点名 Request）的去处；`Arc` 使 poll 取 &self
    pub(super) inbox: Mutex<Receiver<Rr3Frame>>,
    /// inbox 水位（reader 入箱 +1 / `rr3_poll*` 取走 −1）：满箱判定只读这个原子
    /// 值，reader 不在锁上等消费侧——见 [`RR3_INBOX_CAP`] 的满侧策略。
    pub(super) inbox_len: AtomicUsize,
    /// 运维计数表（0.0.4 批B，Q1 裁定）：模块业务线程经 [`Rr3BusClient::rr3_counter_bump`]
    /// 自愿累加，心跳线程每拍发「自上一拍以来」的**增量**（b3c 2026-10-21 语义钉死：
    /// rrd 归并侧按增量累加，聚合表 = 生命周期累计——旧实现每拍发全量快照被 rrd
    /// 当增量再收一遍，pcm_frames 跑出 40 亿量级）——非空则心跳 params 带
    /// `{"counters": {...}}`，空则维持 `{}`（旧 rrd 兼容）。键是模块内部运维词汇，
    /// 归属表落各模块 README。
    pub(super) counters: Mutex<BTreeMap<String, u64>>,
    /// 已发水位镜像（与 `counters` 同型）：键 → 最近一次**成功发出**心跳里的累计值。
    /// 心跳线程独占读写；增量 = 本拍快照 − 水位（水位只会 ≤ 当前值，模块进程内计数
    /// 单调），仅在该拍发出成功后推进到本拍快照值——被拒/超时拍不推进，下一拍把漏发
    /// 增量重带上（单拍抖动自愈语义同 `RR3_HEARTBEAT_MAX_MISSES`）；仅连续失败达上界
    /// 随进程退场的那几拍不再补发。
    pub(super) counters_sent: Mutex<BTreeMap<String, u64>>,
    /// 机制核运行时状态机（批D₂）：心跳拍点真值——std 驱动器只做平台事
    /// （sleep 等拍点、socket 收发），连接→注册→心跳→分发→节拍的决策在
    /// rr-core（ADR-0018 裁定 1/3）。锁内即放，无嵌套锁。
    pub(super) rt: Mutex<Rr3ModuleRuntime>,
    next_id: AtomicCounter,
    pub(super) stop: AtomicBool,
}

impl Rr3Inner {
    /// 运维计数自增（reader 线程满箱丢流帧时记账；业务侧仍走
    /// [`Rr3BusClient::rr3_counter_bump`]，同一张 counters 表、同一条心跳增量）。
    pub(super) fn rr3_counter_add(&self, key: &str, by: u64) {
        let mut t = self.counters.lock().unwrap_or_else(|p| p.into_inner());
        t.entry(key.to_string())
            .and_modify(|v| *v = v.saturating_add(by))
            .or_insert(by);
    }

    /// 上行 Request 一次一答。先占邮箱再发帧：应答不可能落在邮箱就位前。
    pub(super) fn rr3_call_inner(
        &self,
        src_task: u64,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.rr3_next_id();
        let (tx, rx) = mpsc::sync_channel(1);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let frame = rr3_frame_compose(
            opcode::SEND,
            0,
            RR3_TRACE_ID_DIRECT,
            rr3_now_ns(),
            src_task,
            RR3_TASK_RRD,
            rr3_body_encode(Rr3PayloadType::Request, body.to_string().as_bytes()),
        );
        if let Err(e) = self.rr3_write_frame(frame) {
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            return Err(e);
        }
        match rx.recv_timeout(timeout) {
            Ok(v) => v,
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                Err(format!("RPC {method} 等应答超时（{timeout:?}）"))
            }
        }
    }

    fn rr3_next_id(&self) -> u64 {
        // 32 位目标（xtensa espidf）计数器退 AtomicU32，出界面对齐协议 u64——
        // 转换必须在本层做，调用方拿到的永远是宽口径。
        rr3_cnt_u64(self.next_id.fetch_add(1, Ordering::Relaxed)) + 1
    }

    /// 计数快照（心跳线程每拍取一次）：本拍增量计算与成功后水位推进共用同一基准。
    pub(super) fn rr3_counters_snap(&self) -> BTreeMap<String, u64> {
        self.counters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 本拍增量（只读计算，不推进水位）：对每键算「快照累计 − 已发水位」，零增量键
    /// 不上线（空闲模块的心跳维持 `{}` 旧形状）。两把锁各自成段不嵌套——bump 只碰
    /// `counters`，增量与水位只在心跳线程，快照后的 bump 自然落到下一拍。
    pub(super) fn rr3_counters_delta(&self, cur: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
        let sent = self.counters_sent.lock().unwrap_or_else(|p| p.into_inner());
        let mut delta = BTreeMap::new();
        for (k, v) in cur {
            let base = sent.get(k).copied().unwrap_or(0);
            // 模块进程内计数单调，水位只可能 ≤ 当前值；saturating 是防御形状
            let d = v.saturating_sub(base);
            if d > 0 {
                delta.insert(k.clone(), d);
            }
        }
        delta
    }

    /// 发出成功后推进水位到本拍快照值（失败不推进，下一拍重带；快照后新 bump 留到
    /// 下拍——水位只覆盖已上线的那份快照，不吞未发增量）。
    pub(super) fn rr3_counters_mark(&self, cur: &BTreeMap<String, u64>) {
        let mut sent = self.counters_sent.lock().unwrap_or_else(|p| p.into_inner());
        for (k, v) in cur {
            sent.insert(k.clone(), *v);
        }
    }

    pub(super) fn rr3_task(&self) -> u64 {
        rr3_cnt_u64(self.task.load(Ordering::Relaxed))
    }
}

/// 计数器型 → 协议宽口径 u64：64 位恒等，32 位显式加宽（消除跨目标 lint 豁免）。
#[cfg(target_pointer_width = "64")]
fn rr3_cnt_u64(v: u64) -> u64 {
    v
}

/// 32 位目标计数器为 AtomicU32，出界面对齐协议 u64。
#[cfg(not(target_pointer_width = "64"))]
fn rr3_cnt_u64(v: u32) -> u64 {
    u64::from(v)
}

/// 总线端点裁决：`RR3_BUS_PATH` 未设走缺省端点；坏值点名拒（不静默回落缺省总线）。
pub(super) fn rr3_bus_path(raw: Option<std::ffi::OsString>) -> Result<String, String> {
    rr_ipc::rr3_bus_env(raw).map(|o| o.unwrap_or_else(|| RR3_UDS_PATH_DEFAULT.to_string()))
}

/// 模块侧总线客户端。`Clone` 是同一连接的另一个句柄（Arc 共享；句柄计数令牌
/// 决定"最后一个句柄析构才拆连接"——短生命周期线程的克隆不得带走整条连接）。
pub struct Rr3BusClient {
    pub(super) inner: Arc<Rr3Inner>,
    /// 句柄计数：存活句柄数（reader/心跳线程持 `inner` 而非本计数，故不能用
    /// `inner` 判末句柄——批844 C3a 根因：轮次线程克隆析构触发无条件 shutdown，
    /// 主 reader 读到 EOF，模块被 supervisor 判死）。`fetch_sub` 返回值判末句柄，
    /// 并发析构无窗口。
    handles: Arc<AtomicUsize>,
}

impl Clone for Rr3BusClient {
    fn clone(&self) -> Self {
        self.handles.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: self.inner.clone(),
            handles: Arc::clone(&self.handles),
        }
    }
}

impl Rr3BusClient {
    /// 生命周期累计快照（只读口，批974）：与 rrd `rr3.ctl.counters` 聚合表同语义，
    /// 模块侧调试/健康读口——不占用上行通道，不动心跳水位。
    pub fn rr3_counter_snap(&self) -> BTreeMap<String, u64> {
        self.inner
            .counters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 一站式连接：读环境变量 → 取身份 → 绝对化 entry → 连接 → 注册 → 起心跳。
    /// 模块 main 的第一行就该是它；失败即返回 `Err`，由调用方决定退出。
    pub fn rr3_connect(manifest_text: &str) -> Result<Self, String> {
        rr3_bus_path(std::env::var_os(RR3_BUS_PATH_ENV))
            .and_then(|path| Self::rr3_connect_at(&path, manifest_text))
    }

    /// 显式端点的一站式连接（`rr3_connect` 的路径注入口）：默认路径的选取策略
    /// 仍只在上面一处，工具按 `--bus-path` 指定端点时走本函数，不复制身份/entry
    /// 的装配流程。
    pub fn rr3_connect_at(path: &str, manifest_text: &str) -> Result<Self, String> {
        let identity = rr3_manifest_ident(manifest_text)?;
        let exe = std::env::current_exe().map_err(|e| format!("取 current_exe 失败: {e}"))?;
        let wire = rr3_entry_absolutize(manifest_text, &exe)?;
        Self::rr3_connect_with(path, identity, &wire)
    }

    /// 测试与特殊部署的注入口：路径、身份、线上 manifest 三者显式给定。
    pub(super) fn rr3_connect_with(
        path: &str,
        identity: Rr3BusIdentity,
        wire_manifest: &str,
    ) -> Result<Self, String> {
        Self::rr3_connect_timeout(path, identity, wire_manifest, RR3_CONNECT_TIMEOUT)
    }

    /// 连接本体：注册等待上界显式注入（生产走 [`RR3_CONNECT_TIMEOUT`]，单测
    /// 用短档钉"静默对端必须快速失败且 reader 线程被收掉"）。B9：连接 = 建面 →
    /// reader 上路 → 注册 → 心跳上路四段，段体各自成函数。
    pub(super) fn rr3_connect_timeout(
        path: &str,
        identity: Rr3BusIdentity,
        wire_manifest: &str,
        connect_timeout: Duration,
    ) -> Result<Self, String> {
        Self::rr3_connect_limits(
            path,
            identity,
            wire_manifest,
            connect_timeout,
            RR3_WRITE_TIMEOUT,
        )
    }

    /// 连接本体 + 写超时注入口（单测用短档钉"对端不读时写阻塞必须超时收场"）。
    pub(super) fn rr3_connect_limits(
        path: &str,
        identity: Rr3BusIdentity,
        wire_manifest: &str,
        connect_timeout: Duration,
        write_timeout: Duration,
    ) -> Result<Self, String> {
        let (stream, writer, ctl) = rr3_open_sock(path, write_timeout)?;
        let (tx, rx) = mpsc::channel::<Rr3Frame>();
        let inner = Arc::new(Rr3Inner {
            task: AtomicCounter::new(0),
            name: identity.name,
            sock: Mutex::new(writer),
            ctl,
            wr_timeout: write_timeout,
            pending: Mutex::new(HashMap::new()),
            inbox: Mutex::new(rx),
            inbox_len: AtomicUsize::new(0),
            counters: Mutex::new(BTreeMap::new()),
            counters_sent: Mutex::new(BTreeMap::new()),
            rt: Mutex::new(Rr3ModuleRuntime::rr3_runtime_new(identity.heartbeat_ms)),
            next_id: AtomicCounter::new(0),
            stop: AtomicBool::new(false),
        });
        // reader 必须先于注册帧上路：注册应答也走 pending 路由
        let mut reader = Rr3ReaderGuard::rr3_start(stream, &inner, tx)?;
        let task = rr3_register(&inner, &mut reader, wire_manifest, connect_timeout)?;
        // 单调时基（批I A-2）：拍点全链（注册首拍 + 心跳判定）同一 Instant 锚点
        let tb = Rr3TimeBase::rr3_time_base_new();
        // 机制核状态机转移 Registering → Online，首拍 = 此刻 + heartbeat_ms
        inner
            .rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_mark_registered(task, tb.rr3_now_ms());
        if let Err(e) = rr3_spawn_hb(&inner, tb) {
            reader.rr3_abort();
            return Err(format!("起心跳线程失败: {e}"));
        }
        Ok(Self {
            inner,
            handles: Arc::new(AtomicUsize::new(1)),
        })
    }

    /// rrd 分配的本模块 task 号
    pub fn rr3_task(&self) -> u64 {
        self.inner.rr3_task()
    }
}

impl Drop for Rr3BusClient {
    fn drop(&mut self) {
        // 末句柄才拆连接：短命线程（轮次/临时发布）克隆析构不得触发 shutdown，
        // 否则主 reader 读 EOF、整个模块被 supervisor 判死（批844 C3a 根因）。
        // fetch_sub 的旧值 == 1 即本句柄是最后一个（并发析构无 race 窗口）。
        if self.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        // 停心跳 + 关 socket 解阻塞 reader。不 join：Drop 不该等线程收尾，
        // reader 看到 EOF 自行退出并唤醒所有 pending。不取 `sock` 锁——写线程
        // 可能正持锁阻塞在对端不读的写里，收尾走独立句柄 shutdown 才能立即生效。
        self.inner.rr3_shutdown();
    }
}

pub(super) fn rr3_now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

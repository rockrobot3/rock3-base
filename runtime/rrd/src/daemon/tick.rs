// SPDX-License-Identifier: Apache-2.0
//! 时钟、心跳与看门狗节拍：到期判死、广播与降级传播。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rr_bus::{RR3_BROADCAST_DST_TASK, RR3_TASK_RRD};
use rr_ipc::{opcode, rr3_body_encode, Rr3Frame, Rr3Header};
use serde_json::json;

use crate::period::Rr3Win;
use crate::registry::{rr3_cap_note, Rr3Expiry, Rr3Phase, RrdRegistry};
use crate::supervisor::Rr3Supervisor;
use crate::{rr3_lock, rr3_log};

use super::notify::{rr3_notify_watchdog, NOTIFY_MS};

/// 看门狗拍超时累计（进程级）：health 读回，避免"只有日志、没有数字"。
static WD_OVERRUNS: AtomicU64 = AtomicU64::new(0);

/// 时钟早于 UNIX_EPOCH 的一次性告警闸（避免每拍刷屏）。
static PRE_EPOCH_WARNED: AtomicBool = AtomicBool::new(false);

/// 帧路径只置位（`rr3_now_ns` 在 route/publish/reply 的组帧处），点名由看门狗拍做：
/// 那里确认在锁外，不会把日志环锁带进帧路径（批448 复核 446 的锁纪律）。
static PRE_EPOCH_SEEN: AtomicBool = AtomicBool::new(false);

/// 看门狗拍超时累计（ctl.health 的顶层列）。
pub fn rr3_wd_overruns() -> u64 {
    WD_OVERRUNS.load(Ordering::Relaxed)
}

/// 相对进程起点的单调毫秒：在册表的时钟单位（Task 5"时钟约定"）
pub fn rr3_now_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// 头里的 `timestamp_ns`：契约规定 CLOCK_REALTIME 纳秒（envelope.schema.json offset 16）
///
/// 时钟早于 UNIX_EPOCH（无 RTC 板首次上电、RTC 电池耗尽）时返回 0 **并置位**；
/// 全零时间戳会让 TLS 证书有效期判定、证据时间与跨进程对时同时不可信，静默归零
/// 会把排障引向错误方向（出厂镜像时间面是 status 敞口，时钟就绪门只管云调用）。
/// 本函数在组帧热路径上，只置原子位不写日志——点名见 [`rr3_pre_epoch_report`]。
pub fn rr3_now_ns() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as u64,
        Err(_) => {
            PRE_EPOCH_SEEN.store(true, Ordering::Relaxed);
            0
        }
    }
}

/// 时钟早于 UNIX_EPOCH 的一次性点名（看门狗拍调用）：只在锁外做 I/O，
/// 同一进程只点一次；时钟修复后不再重复（已点名的事实保留在日志里）。
pub fn rr3_pre_epoch_report() {
    if PRE_EPOCH_SEEN.load(Ordering::Relaxed) && !PRE_EPOCH_WARNED.swap(true, Ordering::Relaxed) {
        rr3_log("系统时钟早于 UNIX_EPOCH：timestamp_ns 记 0，TLS/证据时间不可信——先校时再判");
    }
}

/// 唯一的 watchdog 监视线程（spec §5.0"心跳"段）。
///
/// 为什么是一条、不是每连接一条：到期判定要比全表 `last_beat_ms`，而连接线程只看得见
/// 自己那条；每连接一条既分不清"对端不喂狗"与"对端刚注册完还没喂第一颗"，又会把
/// failed 广播放大成 O(连接数)。tick 由 `--watchdog-tick-ms` 决定（生产 200，
/// 集成测试要么 20 要么 1 小时，见 `RR3_QUIET_WATCHDOG_TICK_MS`）。
///
/// 先睡后扫：注册完成那一刻不必立刻扫一遍，第一拍在 t+tick。
/// 每拍为扫描只锁一次（每个到期回报再锁一次做广播）：`rr3_reg_expire` 持锁期间 accept 线程与
/// conn 线程都在等同一把锁，所以锁的粒度就是全表扫描本身（≤ `RR3_REG_MAX_MODULES` = 16 条，有硬上界）。
/// 广播在锁外做（`rr3_reg_fanout` 自己再锁一次）：判死与广播之间不持锁，
/// 避免"持锁 sleep"那种把整个守护卡住的写法。
///
/// 放锁与广播之间有一个窗口：同一身份可在 `Failed` 之后被重新注册（`rr3_reg_add` 允许），
/// 新连接的 `task` 与 `ex.src_task` 不同，于是 `exclude_task` 挡不住它——它会收到一条
/// 关于**自己上一世**的 failed。11b 把重启落地之后这条窗口**确实有人踩**（重启正是"同身份
/// 新 task"的量产现场），但要点是它窄到需要"新实例恰好在判死与 fanout 之间完成注册"：
/// 到期那一路的 fanout 在同一次循环里紧随判死，而重启还要过退避表（E-4）与 `rr3_reg_live`
/// 检查，所以新实例的注册永远排在这条广播之后。真正的修法要给 task 加"世代号"并让
/// `exclude_task` 按世代排除 —— 那是契约级改动，本轮**不做**，只在 `supervisor.rs` 的
/// 已知边界之外把它记成一条未收的账（见实施报告）。
///
/// panic 面：循环体里唯一会 panic 的是 `rr3_lock` 的毒锁 unwrap，与 conn 线程同一口径，
/// 本任务不额外加 catch_unwind。**11b 没有改变这个决定**：重启不在这条线程里做，
/// `sup.rr3_restart(plan)` 只做一次 `mpsc::send`（不 spawn、不睡眠、不 wait），
/// 起进程与退避全部串行在 `supervisor.rs` 那一条线程上（E-5）。
///
/// 到期判死**走记账**（Task 11a 的 registry 收口）：`rr3_reg_expire` 在判死那一拍调
/// `rr3_charge` 给出一条重启计划（`Rr3Expiry.restart`）。11b 起这一路**交出去**：计划投给
/// supervisor，由它按"是不是我起的"决定起还是跳过（E-1）。于是 ledger R-A4 那条"同一身份被记
/// 两次死"的双计隐患**在表上已结清**——被 watchdog 判死后，它的连接后来真断开时走 `conn.rs` 的
/// `rr3_conn_finish` → `rr3_reg_death`，那条有 skip-failed 护栏（返回 `Rr3Death::Silent`），
/// 既不重复广播也不重复记账；它收尸那一路同样有护栏（`rr3_reg_child_exit` 对 failed 条目回
/// `Silent`）。
///
/// **为什么这一路不打"重启计划"日志**：计划的内容（attempt/延迟/entry）在 `conn.rs` 收尾那一路
/// 已经点名过，watchdog 这一路重复打只是把同一件事说两遍；而 A-5③ 的 needle 口径要求
/// "重启计划"这四个字**只有一个来源**，否则 `跳过重启`/`spawn ` 这些判据就要先分辨是哪一路打的。
pub(super) fn rr3_spawn_watchdog(
    shared: Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    tick_ms: u64,
    sup: Rr3Supervisor,
) {
    thread::spawn(move || {
        // 日志在线程内打：harness 每个用例都等这一行（`support` 的
        // `rr3_spawn_with_overlay`），打在 spawn 之前它就只能证明"走到了这一行"，
        // 打在这里它证明的是"线程真的跑起来过"。文案与格式一字不改（needle 依赖它）。
        rr3_log(&format!("watchdog 启动 tick={tick_ms}ms"));
        // 起线程即喂一次：rrd boot 可能超过 WatchdogSec，systemd 的计时从服务
        // 启动就开始，不能等第一拍扫描完才喂。
        rr3_notify_watchdog();
        let tick = Duration::from_millis(tick_ms);
        rr3_watchdog_loop(&shared, t0, tick, &sup);
    });
}

/// 看门狗节拍本体：每 tick 判死一拍，逐条到期交广播/重启/降级。
///
/// 拍漂移观测（续轮十三，续轮十九改固定栅格）：本线程一旦被长动作或锁竞争
/// 拖慢，判死时刻就整体后移（watchdog 语义从"tick 粒度"退化成"tick + 拖慢量"），
/// 而 health 的 `since_beat_ms` 只在扫描时刻采样，看不出一条"判死晚了"。
/// 现在按**固定栅格**排下一拍（`deadline + tick`），扫描耗时不再逐拍累加进周期；
/// 单拍扫描超过 tick 时点名一次（连续超时每 60 拍再点，不刷屏）。判死基准仍按
/// 实际扫描时刻算，不补跳积压的拍——补跳只会把扫描风暴带进来。
fn rr3_watchdog_loop(
    shared: &Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    tick: Duration,
    sup: &Rr3Supervisor,
) {
    let notify_every = Duration::from_millis(NOTIFY_MS);
    let mut deadline = Instant::now() + tick;
    let mut over_streak: u32 = 0;
    let mut last_notify = Instant::now();
    // 稳态摘要（批715）：watchdog 是判死唯一线程，它停摆时没有任何周期证据。
    let mut note = Rr3WdNote::rr3_wd_note_new(tick, Instant::now());
    loop {
        // 唤醒点取"扫描死线"与"下一次喂狗"的小者（批634）：tick 可配到 1h
        // （CLI 上界），而 distro 的 `WatchdogSec=30` 只看喂狗间隔。只按死线睡的话，
        // tick > WatchdogSec 时两拍之间 systemd 就会把 rrd 判死重启——外部看门狗
        // 被内部扫描周期拖垮。喂狗节奏与扫描节奏必须解耦。
        let notify_at = last_notify + notify_every;
        let wake = rr3_next_wake(deadline, notify_at);
        thread::sleep(wake.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        if now >= notify_at {
            rr3_notify_watchdog();
            last_notify = now;
        }
        // 只为喂狗醒的：扫描拍未到，回睡（不补跑、不算超时）。
        if now < deadline {
            continue;
        }
        rr3_pre_epoch_report();
        let started = Instant::now();
        let expiries = rr3_lock(shared).rr3_reg_expire(rr3_now_ms(t0));
        let n_exp = expiries.len() as u64;
        for ex in expiries {
            rr3_expiry_fan(shared, sup, ex);
        }
        let done = Instant::now();
        let over = rr3_wd_over_note(started, done, tick, &mut over_streak);
        if let Some(line) =
            note.rr3_wd_tick(done, done.saturating_duration_since(started), n_exp, over)
        {
            rr3_log(&line);
        }
        deadline = rr3_next_deadline(deadline, done, tick);
    }
}

/// 拍超时点名（批713 前身的限流口径不变）：超时累计全局加一，连续第 1 拍与
/// 其后每 60 拍各打一行；返回本拍是否超时（摘要计数要用）。
fn rr3_wd_over_note(
    started: Instant,
    done: Instant,
    tick: Duration,
    over_streak: &mut u32,
) -> bool {
    if !rr3_tick_over(started, done, tick) {
        *over_streak = 0;
        return false;
    }
    let total = WD_OVERRUNS.fetch_add(1, Ordering::Relaxed) + 1;
    if *over_streak % 60 == 0 {
        rr3_log(&format!(
            "watchdog 拍超时：本拍扫描耗时 {}ms > tick={}ms——判死按实际扫描时刻，下一拍按固定栅格重排（累计 {total} 次）",
            done.saturating_duration_since(started).as_millis(),
            tick.as_millis()
        ));
    }
    *over_streak = over_streak.saturating_add(1);
    true
}

/// 稳态摘要累加器（批715）：窗口与计数归它，循环只喂"这拍扫了多久/判死几条/是否超时"；
/// 每窗口末交出一行（None = 未到期）。只在扫描拍末判窗口——长 tick 下"只喂狗"的
/// 唤醒不产出摘要（否则每 10s 一条"扫描=0"的刷屏），扫描与摘要节奏因此天然同源。
struct Rr3WdNote {
    win: Rr3Win,
    tick: Duration,
    scans: u64,
    over: u64,
    expired: u64,
    worst: Duration,
}

impl Rr3WdNote {
    fn rr3_wd_note_new(tick: Duration, at: Instant) -> Self {
        Self {
            win: Rr3Win::rr3_win_new(Duration::from_millis(crate::period::rr3_note_ms()), at),
            tick,
            scans: 0,
            over: 0,
            expired: 0,
            worst: Duration::ZERO,
        }
    }

    fn rr3_wd_tick(
        &mut self,
        now: Instant,
        scan: Duration,
        expired: u64,
        over: bool,
    ) -> Option<String> {
        self.scans += 1;
        self.expired += expired;
        self.worst = self.worst.max(scan);
        if over {
            self.over += 1;
        }
        if !self.win.rr3_win_due(now) {
            return None;
        }
        let line = rr3_wd_note(
            self.win.rr3_win_span(),
            self.tick,
            self.scans,
            self.over,
            self.expired,
            self.worst,
        );
        self.scans = 0;
        self.over = 0;
        self.expired = 0;
        self.worst = Duration::ZERO;
        Some(line)
    }
}

/// 下一次醒来：扫描死线与"下一次喂狗"取小者——喂狗节奏不随 tick 放宽
/// （tick > `NOTIFY_MS` 时每 `NOTIFY_MS` 醒一次，只喂狗不扫描）。
fn rr3_next_wake(deadline: Instant, notify_at: Instant) -> Instant {
    deadline.min(notify_at)
}

/// 单拍扫描是否超过一个 tick（判死周期被本拍吃穿）。
fn rr3_tick_over(started: Instant, done: Instant, tick: Duration) -> bool {
    done.saturating_duration_since(started) > tick
}

/// 稳态摘要行（批715，纯格式化）：一行答"还在扫吗、本窗口判死了几条、最慢一次扫描"。
/// 与 supervisor 的摘要同一窗口口径（[`crate::period`]），但计数全归本线程。
fn rr3_wd_note(
    window: Duration,
    tick: Duration,
    scans: u64,
    over: u64,
    expired: u64,
    worst: Duration,
) -> String {
    format!(
        "watchdog 稳态 窗口={}s 节拍={}ms 扫描={scans} 超时={over} 判死={expired} 最慢扫描={}us",
        window.as_secs(),
        tick.as_millis(),
        worst.as_micros()
    )
}

/// 下一拍死线：按固定栅格推进（`deadline + tick`）；本拍收尾已越过下一拍
/// （扫描超时/被抢占）则从收尾时刻重新起算 `done + tick`——不补跳已错过的拍。
fn rr3_next_deadline(deadline: Instant, done: Instant, tick: Duration) -> Instant {
    let next = deadline + tick;
    if next <= done {
        done + tick
    } else {
        next
    }
}

/// 单条到期判死：点名、广播 failed、交重启计划、降级传播。
fn rr3_expiry_fan(shared: &Arc<Mutex<RrdRegistry>>, sup: &Rr3Supervisor, ex: Rr3Expiry) {
    rr3_log(&format!(
        "watchdog 判死 {} task={} 距上次心跳 {}ms ≥ 超时 {}ms",
        ex.name, ex.src_task, ex.elapsed_ms, ex.watchdog_ms
    ));
    let frame = rr3_state_frame(&ex.name, Rr3Phase::Failed.as_str(), ex.src_task);
    // 阶段名取自 `Rr3Phase::as_str()`，不写字面量 "failed"：那是第二个真值
    // （as_str 改了而广播没改，`rr3_read_state(.., "failed")` 会替我们抓到，
    // 但抓到的是一条本该不必存在的失败）。
    let n = crate::registry::rr3_reg_with(shared, |g| g.rr3_reg_fanout(frame, ex.src_task));
    rr3_log(&format!("watchdog 广播 failed 到 {n} 个连接"));
    // D-8 的落点（11b）：到期那一路的记账结果交给 supervisor。
    // `rr3_restart` 只做一次 send，绝不在这条线程里 spawn/睡眠。
    if let Some(p) = ex.restart {
        sup.rr3_restart(p);
    } else {
        // 挂死进程被判死时预算可能恰好到顶：收尸路径只在进程退出后才打印
        // "停止重启"，进程不退出就永远没有这一行——到期路径在此补同源点名。
        // 先 `let` 绑再打日志（锁内 I/O 门：guard 不得跨进日志调用）。
        let capped = rr3_lock(shared).rr3_reg_cap_streak(&ex.name);
        if let Some(streak) = capped {
            rr3_log(&rr3_cap_note(&ex.name, streak));
        }
    }
    // ADR-0009 裁定 3：提供者离开 Running（到期判死这一路，死亡已在
    // `rr3_reg_expire` 里落账）→ 降级传播。只置位与广播，不产计划、
    // 不经 supervisor（裁定 4：降级不是崩溃）。
    let degraded = rr3_lock(shared).rr3_reg_degrade(&ex.name);
    rr3_fan_degraded(shared, &ex.name, degraded);
}

/// 降级传播的**唯一**实现（conn 收尾 / supervisor 收尸 / watchdog 到期三路共用）：
/// 逐个依赖者广播 degraded。排除项 `RR3_TASK_RRD` = 不排除——依赖者自己也必须收到
/// 自己的 degraded（ADR-0009 实施补裁①：它没有别的途径查自己的相位）。批631 前
/// 三路各写一份，conn 那一路误把依赖者自身排掉，同一转移的听众随死亡路径漂移。
pub(crate) fn rr3_fan_degraded(
    shared: &Arc<Mutex<RrdRegistry>>,
    provider: &str,
    degraded: Vec<(String, u64)>,
) {
    for (dep, task) in degraded {
        let n = crate::registry::rr3_reg_with(shared, |g| {
            g.rr3_reg_fanout(
                rr3_state_frame(&dep, Rr3Phase::Degraded.as_str(), task),
                RR3_TASK_RRD,
            )
        });
        rr3_log(&format!(
            "{dep} 依赖断供 → degraded（提供者 {provider} 离开 Running）广播到 {n} 个连接"
        ));
    }
}

/// `rr3-runtime/module/state` 下行广播帧：owner 是内建命名空间，只许 rrd 发（spec §5.0）
pub fn rr3_state_frame(name: &str, phase: &str, src_task: u64) -> Rr3Frame {
    let body = json!({
        "topic": "rr3-runtime/module/state",
        "module": name,
        "phase": phase,
        "src_task": src_task,
    })
    .to_string()
    .into_bytes();
    let payload = rr3_body_encode(rr_ipc::Rr3PayloadType::Notification, &body);
    Rr3Frame {
        header: Rr3Header {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: rr3_now_ns(),
            src_task: RR3_TASK_RRD,
            dst_task: RR3_BROADCAST_DST_TASK,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    }
}

/// `rr3-runtime/system/power` 下行广播帧：低电兜底点名（0.0.2 方案 Q4 裁定，
/// D3 随批 append 的内建命名空间主题）。owner 是内建命名空间，只许 rrd 发；
/// `reason` 由调用方给词（"battery-low" 置旗 / "battery-ok" 解除，批N5 件二笔3），
/// percent/voltage_mv 从触发它的 battery 事件体透传（取不到按 0 回缺省）。
pub fn rr3_power_frame(reason: &str, percent: u64, voltage_mv: u64) -> Rr3Frame {
    let body = json!({
        "topic": "rr3-runtime/system/power",
        "reason": reason,
        "percent": percent,
        "voltage_mv": voltage_mv,
    })
    .to_string()
    .into_bytes();
    let payload = rr3_body_encode(rr_ipc::Rr3PayloadType::Notification, &body);
    Rr3Frame {
        header: Rr3Header {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: rr3_now_ns(),
            src_task: RR3_TASK_RRD,
            dst_task: RR3_BROADCAST_DST_TASK,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 摘要行形（批715）：窗口/节拍/扫描/超时/判死/最慢扫描六项齐全，单位固定。
    #[test]
    fn wd_note_shape() {
        let s = rr3_wd_note(
            Duration::from_secs(600),
            Duration::from_millis(200),
            3000,
            2,
            1,
            Duration::from_micros(187),
        );
        assert!(s.starts_with("watchdog 稳态 "), "行首须可 grep: {s}");
        for needle in [
            "窗口=600s",
            "节拍=200ms",
            "扫描=3000",
            "超时=2",
            "判死=1",
            "最慢扫描=187us",
        ] {
            assert!(s.contains(needle), "缺 {needle}: {s}");
        }
    }

    /// 单拍扫描判据：恰一个 tick 不算超时，超过 1ms 即点名；扫描耗时不含等待。
    #[test]
    fn tick_past_tick() {
        let tick = Duration::from_millis(200);
        let base = Instant::now();
        assert!(!rr3_tick_over(base, base + tick, tick), "恰 tick 不算超时");
        assert!(rr3_tick_over(
            base,
            base + tick + Duration::from_millis(1),
            tick
        ));
    }

    /// 固定栅格：不超时按 deadline 推进（周期不随扫描耗时累加）；已越过下一拍
    /// 则从收尾时刻重排，不补跑积压的拍。
    #[test]
    fn next_grid_overrun() {
        let tick = Duration::from_millis(200);
        let base = Instant::now();
        let deadline = base + tick;
        assert_eq!(
            rr3_next_deadline(deadline, base + tick / 2, tick),
            deadline + tick,
            "按栅格推进：扫描耗时 100ms 不再叠加进下一拍"
        );
        assert_eq!(
            rr3_next_deadline(deadline, deadline + tick, tick),
            deadline + tick + tick,
            "收尾已越过下一拍：从 done 重排，不补跳"
        );
    }

    /// 长 tick 也必须按 `NOTIFY_MS` 醒（批634）：tick 的 CLI 上界是 1h，而 distro
    /// 的 `WatchdogSec=30` 只看喂狗间隔——只按扫描死线睡会让外部看门狗在两拍之间
    /// 把 rrd 判死重启。短 tick 仍以扫描死线为准（喂狗点更远）。
    #[test]
    fn wake_notify_first() {
        let base = Instant::now();
        let notify = base + Duration::from_millis(NOTIFY_MS);
        assert_eq!(
            rr3_next_wake(base + Duration::from_secs(3600), notify),
            notify,
            "tick 1h：必须先按喂狗点醒"
        );
        let deadline = base + Duration::from_millis(200);
        assert_eq!(
            rr3_next_wake(deadline, notify),
            deadline,
            "tick 200ms：扫描死线更近，按它醒"
        );
    }
}

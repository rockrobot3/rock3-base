// SPDX-License-Identifier: Apache-2.0
//! rrd 日志的落盘臂：常持句柄 + 进程内字节预算（续轮十四）。
//!
//! 原实现每行 `stat + open + write + close`（4 次系统调用，`rr3_log_rotate` 的
//! metadata 每行一次）。事件级频率下不算贵，但 fanout 满队列点名发生在 registry
//! 锁内、watchdog 判死也逐行落盘——锁内系统调用越少越好。现改为：定格时打开一次
//! 句柄，每行一次 `write_all`（1 次系统调用，仍无用户态缓冲——"打过的行当场就在
//! 文件里"的崩溃判据不变），轮转按进程内累计字节触发。`rr3_log_rotate` 保留给
//! supervisor 的 per-unit 文件（那是每次打开/关闭的独立文件面）。
//!
//! 未定格（Windows / `--manifest` 前段）= 纯内存；写失败进入 10s 冷却重试
//! （续轮二十三：瞬时故障不再永久关掉落盘，成功即回 `on`，只在转入/恢复时点名）。
//! 外部删除已打开文件时本进程继续写旧 inode
//! （句柄语义的已知边界）：轮转仍按累计字节发生，重启后回到新文件。
//! 回填只读尾块：当期文件不足环容量时补读上一代 `<名>.1` 的 64KiB 尾块
//! （批740）——崩溃恰在轮转后也能取回上一代最后若干行；两代都读不到才为空。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use super::rr3_line_bytes;
use crate::rr3_lock;

mod perm;

pub(crate) use perm::rr3_log_dir_ensure;
pub use perm::rr3_unit_log_dir;

/// rrd 自身日志的落盘文件路径（批N5 件二笔2，§17 运维留痕）：OnceLock 首份胜出，
/// daemon 装配链后定格一次。未定格（启动早于接线 / `--manifest` 前段 / Windows）
/// = 纯内存，`rr3_log` 行为与笔1 之前一字不变。回填读口用它。
static RR3_LOG_SINK: OnceLock<PathBuf> = OnceLock::new();

/// 落盘失败后的重试冷却（续轮二十三）：原口径"失败一次即本进程不再重试"会把
/// 一次瞬时故障（写抖动 / 暂时 ENOSPC / 目录被短暂挪走）变成"崩溃取证面永久关闭，
/// 只能重启恢复"。现改为有界重试：失败后冷却 10s，到点先重开句柄再试一行；
/// 成功即回 `on`，失败顺延一个冷却窗（只在转入降级与恢复时各点名一次）。
const RR3_SINK_RETRY_MS: u64 = 10_000;

/// 冷却比较用的进程内单调时钟（懒定格；零点与 daemon 起点无关，只做间隔比较）。
static RR3_SINK_T0: OnceLock<Instant> = OnceLock::new();

/// 冷却比较与写耗时共用的一次取钟（批745）：每行原先取两次 `Instant::now`
/// （冷却基准 + 写耗时起点），第二次没有独立用途。返回 (进程内毫秒, 起点)。
fn rr3_sink_clock() -> (u64, Instant) {
    let t0 = Instant::now();
    let base = *RR3_SINK_T0.get_or_init(Instant::now);
    (t0.saturating_duration_since(base).as_millis() as u64, t0)
}

/// 单次落盘耗时窗口（续轮二十五）：日志写发生在模块线程与 registry 调用链上，
/// "写一行的阻塞窗"就是观测通道对业务主路的实际干扰。判据可证伪：稳态下
/// `max_us` 应远小于 50ms（`slow` 恒 0）；磁盘抖动时 `slow` 增长可读。
const RR3_SINK_SLOW_US: u64 = 50_000;

#[derive(Debug, Default)]
struct Rr3SinkLat {
    max_us: u64,
    slow: u64,
}

impl Rr3SinkLat {
    fn observe(&mut self, us: u64) {
        self.max_us = self.max_us.max(us);
        if us >= RR3_SINK_SLOW_US {
            self.slow = self.slow.saturating_add(1);
        }
    }
}

/// 落盘可用性闸：`down_until_ms` = 0 健康；非 0 表示冷却到该时刻再试。
#[derive(Debug, Default)]
struct Rr3SinkGate {
    down_until_ms: u64,
}

impl Rr3SinkGate {
    fn due(&self, now_ms: u64) -> bool {
        self.down_until_ms == 0 || now_ms >= self.down_until_ms
    }

    fn down(&self) -> bool {
        self.down_until_ms != 0
    }

    /// 记一次失败；返回是否**首次**转入降级（点名口径：转入时打一行，冷却期内静默）。
    fn on_fail(&mut self, now_ms: u64) -> bool {
        let first = self.down_until_ms == 0;
        self.down_until_ms = now_ms.saturating_add(RR3_SINK_RETRY_MS);
        first
    }

    /// 记一次成功；返回是否从降级恢复。
    fn on_ok(&mut self) -> bool {
        let was = self.down_until_ms != 0;
        self.down_until_ms = 0;
        was
    }

    fn state(&self) -> &'static str {
        if self.down_until_ms == 0 {
            "on"
        } else {
            "dead"
        }
    }
}

/// 单日志文件体量上界（0.0.8c 审计 B-8）：SD 卡设备上 append 无界 = 磁盘耗尽
/// 炸弹（错误循环模块 10KB/s ≈ 900MB/天，盘满后 journal/OTA/配置写全灭）。
/// 2MiB×（rrd + ≤16 单元）×2 代 ≈ 68MB 最坏驻留，装机可承受。
pub(crate) const RR3_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 常持句柄的落盘面（续轮十四）：`written` 含打开时的既有大小，越界即单代轮转。
/// 一把锁同时保护句柄与计数——多线程 `rr3_log` 的整行写仍靠 O_APPEND + 持锁，
/// 与旧实现"单次 write 落整行"的判据同源（见 `log::tests::log_line_write`）。
static RR3_LOG_SINK_FILE: OnceLock<Mutex<Rr3LogSink>> = OnceLock::new();

struct Rr3LogSink {
    file: std::fs::File,
    path: PathBuf,
    written: u64,
    gate: Rr3SinkGate,
    lat: Rr3SinkLat,
    /// 轮转失败态（批771）：rename 失败后置位，失败/恢复各点一次名。置位期间
    /// 文件会越过 [`RR3_LOG_MAX_BYTES`] 上限并逐行重试轮转——这一行是运维唯一
    /// 的显形面（旧实现把 rename 错误整个吞掉，容量上限在故障期静默失效）。
    rot_fail: bool,
    /// 待点名的备注（锁内只置字段，锁外由 [`rr3_log_sink_append`] 落日志：
    /// 锁内再调 `rr3_log` 会重入本锁）。
    note: Option<String>,
}

impl Rr3LogSink {
    /// 打开（create + append）并把既有大小记入预算：上一进程崩溃前留下的超界文件
    /// 在第一行落盘后立即轮转，不把无界增长带过来。
    fn rr3_open(path: PathBuf) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            file,
            path,
            written,
            gate: Rr3SinkGate::default(),
            lat: Rr3SinkLat::default(),
            rot_fail: false,
            note: None,
        })
    }

    /// 冷却到点的重开：写失败常见诱因是句柄坏 / 文件被挪走，重开一次比继续撞
    /// 旧句柄更可能恢复；预算按重开后的实际大小重记。
    fn rr3_reopen(&mut self) -> std::io::Result<()> {
        self.file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(())
    }

    fn rr3_append(&mut self, line: &str) -> std::io::Result<()> {
        let bytes = rr3_line_bytes(line);
        self.file.write_all(&bytes)?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        if self.written > RR3_LOG_MAX_BYTES {
            self.rr3_rotate()?;
        }
        Ok(())
    }

    /// 单代轮转：rename 到 `<名>.1`（旧 `.1` 被覆盖）后重开新文件、预算按重开后的
    /// 实际大小重记。rename 失败不阻断（观测通道不打断业务主路）：重开的是**原
    /// 文件**，预算必须保留实际大小——旧实现无条件清零，会让下一轮再写满 2MiB
    /// 才重试，容量上限在"rename 持续失败"的故障期失效（SD 卡耗尽炸弹）。
    /// 重开失败才向上抛（调用方置降级位）。
    fn rr3_rotate(&mut self) -> std::io::Result<()> {
        let mut renamed = true;
        if let Some(name) = self.path.file_name().and_then(|s| s.to_str()) {
            renamed =
                std::fs::rename(&self.path, self.path.with_file_name(format!("{name}.1"))).is_ok();
        }
        self.file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        // 成功时新文件为 0；失败时是原文件实际大小，下一次 append 立即再试轮转。
        self.written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
        self.rr3_rot_note(renamed);
        Ok(())
    }

    /// 轮转结果留痕（批771）：rename 失败 ⇒ 文件越过 2MiB 上限后逐行重试，
    /// 失败与恢复各点一次名（转入/恢复一行，冷却期内不刷屏；锁内只置字段）。
    fn rr3_rot_note(&mut self, renamed: bool) {
        if !renamed && !self.rot_fail {
            self.rot_fail = true;
            self.note = Some(format!(
                "日志轮转失败（{}）：旧代无法让位，文件越过 2MiB 上限后继续逐行重试（恢复时再点一行）",
                self.path.display()
            ));
        } else if renamed && self.rot_fail {
            self.rot_fail = false;
            self.note = Some(format!("日志轮转恢复（{}）", self.path.display()));
        }
    }
}

/// 定格 rrd 自身日志落盘（批N5 件二笔2）：`<socket>.log/rrd.log`，与 per-unit
/// 文件同目录同派生单点（[`rr3_unit_log_dir`]）。目录建不出 / 文件打不开 = 返回
/// Err，调用方点名降级纯内存——观测通道故障降级、不放大成可用性故障。`bus_path`
/// 必须已绝对化（main 的 [`crate::cli::rr3_socket_abs`]）——相对路径就是链条
/// 上游破了，fail-closed 拒定格（与 supervisor 的 `rr3_unit_open_log` 同一口径）。
/// 成功返回定格路径（批759）：启动横幅据此点名"崩溃取证面在哪"，免去运维按
/// socket 规则自推。
#[cfg(unix)]
pub fn rr3_log_sink_set(bus_path: &Path) -> Result<PathBuf, String> {
    if !bus_path.is_absolute() {
        return Err("socket 路径非绝对（上游绝对化失效）".into());
    }
    if RR3_LOG_SINK.get().is_some() {
        return Err("落盘路径已定格过（首份胜出，重复定格被拒）".into());
    }
    let dir = rr3_log_dir_ensure(bus_path).map_err(|e| format!("建日志目录失败: {e}"))?;
    let path = dir.join("rrd.log");
    let sink = Rr3LogSink::rr3_open(path.clone()).map_err(|e| format!("打开落盘文件失败: {e}"))?;
    RR3_LOG_SINK
        .set(path.clone())
        .map_err(|_| "落盘路径已定格过（首份胜出，重复定格被拒）".to_string())?;
    let _ = RR3_LOG_SINK_FILE.set(Mutex::new(sink));
    Ok(path)
}

/// 落盘路径读口（回填用）：未定格返回 None，不造假值。
pub(super) fn rr3_log_sink_path() -> Option<&'static Path> {
    RR3_LOG_SINK.get().map(PathBuf::as_path)
}

/// 落盘读面（`ctl.status`）：状态 + 单次写阻塞窗（`max_us` 行长）与超阈次数。
/// 写失败进入冷却（续轮二十三），`dead` 是"此刻不可用"而非终态。
/// `path`（批747）是远程取证位：`ctl.status` 回显文件路径，运维不必按 socket
/// 规则自己推；未定格 = None，与 `off` 同源。
#[derive(Debug, Clone, Copy)]
pub struct Rr3LogSinkInfo {
    pub state: &'static str,
    pub max_us: u64,
    pub slow: u64,
    pub path: Option<&'static Path>,
}

pub fn rr3_log_sink_info() -> Rr3LogSinkInfo {
    let Some(sink) = RR3_LOG_SINK_FILE.get() else {
        return Rr3LogSinkInfo {
            state: "off",
            max_us: 0,
            slow: 0,
            path: None,
        };
    };
    let g = rr3_lock(sink);
    Rr3LogSinkInfo {
        state: g.gate.state(),
        max_us: g.lat.max_us,
        slow: g.lat.slow,
        path: RR3_LOG_SINK.get().map(PathBuf::as_path),
    }
}

/// `rr3_log` 的落盘臂：一行一次 `write_all`，不缓冲不批写——"崩溃前最后 N 行"的
/// 判据要求打过的行当场就在文件里（无用户态缓冲，写即入内核）。写失败进入冷却：
/// 冷却期内静默退纯内存（不逐行撞盘），到点先重开再试一行，成功即恢复。
/// 健康路径每行只有行字节一次分配：路径串只在确实要点名时格式化（批745）。
pub(super) fn rr3_log_sink_append(line: &str) {
    let Some(sink) = RR3_LOG_SINK_FILE.get() else {
        return;
    };
    let (now, t0) = rr3_sink_clock();
    let mut sink = rr3_lock(sink);
    if !sink.gate.due(now) {
        return;
    }
    if sink.gate.down() {
        let _ = sink.rr3_reopen();
    }
    let mut note = None;
    let res = sink.rr3_append(line);
    sink.lat.observe(t0.elapsed().as_micros() as u64);
    match res {
        Ok(()) => {
            if sink.gate.on_ok() {
                note = Some(format!("日志落盘恢复（{}）", sink.path.display()));
            }
        }
        Err(e) => {
            if sink.gate.on_fail(now) {
                // 先记账再点名：rr3_log 会再进本函数，此刻已在冷却窗内 → 只走
                // stdout 与日志环，不会再碰出错的落盘路径（无递归、无重入锁）。
                note = Some(format!(
                    "日志落盘写失败（{}）: {e} —— {RR3_SINK_RETRY_MS}ms 后重试，成功即恢复",
                    sink.path.display()
                ));
            }
        }
    }
    let extra = sink.note.take();
    drop(sink);
    // 两路备注（轮转失败/恢复、落盘降级/恢复）锁外各落一行；循环写法比两个
    // if-let 省一个判定点，也保证两行都出去（批771）。
    for n in [extra, note].into_iter().flatten() {
        crate::rr3_log(&n);
    }
}

/// 单代轮转（per-unit 文件面，supervisor 每次打开/关闭时调用）：文件超上界即
/// rename 到 `<名>.1`（旧 `.1` 被覆盖），下一段写新文件。**失败点名不阻断**（批771）：
/// 观测通道绝不允许因磁盘抖动打断业务主路，但"rename 失败"必须显形——否则文件
/// 越过上限继续长，容量判据静默失效。本函数不持任何锁，可直接落日志。
pub(crate) fn rr3_log_rotate(path: &std::path::Path) {
    let Ok(md) = std::fs::metadata(path) else {
        return;
    };
    if md.len() <= RR3_LOG_MAX_BYTES {
        return;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    if let Err(e) = std::fs::rename(path, path.with_file_name(format!("{name}.1"))) {
        crate::rr3_log(&format!(
            "日志轮转失败（{}）: {e} —— 文件将越过 2MiB 上限继续增长，下次打开/关闭时再试",
            path.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rr3-rrd-sink-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 状态读口（续轮十七）：单测进程不定格 sink，必须是 off 而不是 on/dead。
    #[test]
    fn sink_off_until_fixed() {
        assert_eq!(rr3_log_sink_info().state, "off");
        assert_eq!(rr3_log_sink_info().max_us, 0, "未定格无写耗时");
        assert_eq!(
            rr3_log_sink_info().path,
            None,
            "未定格无路径（off 与无路径同源）"
        );
    }

    /// 写阻塞窗（续轮二十五）：max 只记峰值、不在窗口内回落；≥50ms 才计一次慢写。
    #[test]
    fn sink_lat_slow_count() {
        let mut l = Rr3SinkLat::default();
        l.observe(120);
        assert_eq!((l.max_us, l.slow), (120, 0), "低于阈只记峰值");
        l.observe(30);
        assert_eq!(l.max_us, 120, "峰值不回落到最近一次");
        l.observe(RR3_SINK_SLOW_US);
        assert_eq!((l.max_us, l.slow), (RR3_SINK_SLOW_US, 1), "到阈计一次慢写");
        l.observe(80_000);
        assert_eq!((l.max_us, l.slow), (80_000, 2));
    }

    /// 落盘冷却闸（续轮二十三）：失败后一个冷却窗内不重试（不逐行撞盘），到点
    /// 到期再试；成功即恢复；点名只在"首次转入降级"与"恢复"各一次。
    #[test]
    fn sink_then_recovers() {
        let mut g = Rr3SinkGate::default();
        assert!(g.due(0), "健康时随时可写");
        assert!(!g.down());
        assert!(g.on_fail(1_000), "首次失败要点名");
        assert!(g.down() && g.state() == "dead");
        assert!(!g.due(1_000 + RR3_SINK_RETRY_MS - 1), "冷却窗内不重试");
        assert!(g.due(1_000 + RR3_SINK_RETRY_MS), "冷却到点再试");
        assert!(!g.on_fail(2_000), "降级中的再次失败不再点名");
        assert!(g.on_ok(), "成功要从降级恢复（点名一次）");
        assert!(!g.down() && g.state() == "on");
        assert!(!g.on_ok(), "健康时成功不点名");
    }

    /// 单代轮转（B-8，per-unit 面）：超上界 rename 到 `.1`（旧 `.1` 覆盖），未超界
    /// 不动；文件不存在 = 静默返回。批771：rename 失败必须进日志环（容量上限失效
    /// 不许静默）。
    #[test]
    fn log_rotate_cap() {
        let dir = tmpdir("rot");
        let f = dir.join("u.log");
        std::fs::write(&f, b"short").unwrap();
        rr3_log_rotate(&f);
        assert!(f.exists() && !dir.join("u.log.1").exists(), "界内不轮转");
        std::fs::write(&f, vec![b'x'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
        rr3_log_rotate(&f);
        assert!(!f.exists(), "超界原文件已让位");
        assert_eq!(
            std::fs::read(dir.join("u.log.1")).unwrap().len(),
            RR3_LOG_MAX_BYTES as usize + 1
        );
        // 失败留痕（批771）：`.1` 被目录占住 → rename 失败必须进日志环
        std::fs::remove_file(dir.join("u.log.1")).unwrap();
        std::fs::create_dir(dir.join("u.log.1")).unwrap();
        std::fs::write(&f, vec![b'x'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
        rr3_log_rotate(&f);
        assert!(f.exists(), "rename 失败时原文件不得被移走");
        let needle = f.display().to_string();
        assert!(
            crate::rr3_log_query(&needle, 1)
                .iter()
                .any(|l| l.contains("日志轮转失败")),
            "rename 失败必须显形"
        );
        std::fs::remove_dir(dir.join("u.log.1")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 常持句柄（续轮十四）：一行一次写、内容逐行完整；打开时既有大小计入预算，
    /// 超界在第一行后即轮转（上一进程留下的超界文件不把无界增长带过来）。
    #[test]
    fn sink_byte_budg() {
        let dir = tmpdir("append");
        let path = dir.join("rrd.log");
        std::fs::write(&path, vec![b'y'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
        let mut sink = Rr3LogSink::rr3_open(path.clone()).expect("应能打开");
        sink.rr3_append("rrd: 第一行").expect("写应成功");
        let rotated = dir.join("rrd.log.1");
        assert_eq!(
            std::fs::metadata(&rotated).unwrap().len(),
            RR3_LOG_MAX_BYTES + 1 + "rrd: 第一行\n".len() as u64,
            "打开时既有大小计入预算，首行写入后立即轮转"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "",
            "轮转后的新文件从零开始"
        );
        sink.rr3_append("rrd: 第二行").expect("写应成功");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "rrd: 第二行\n",
            "常持句柄逐行追加"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 轮转失败预算不许清零（批733）：用同名目录占住 `.1` 制造 rename 失败，
    /// 重开后预算必须按原文件实际大小重记，下一次 append 立即再试轮转。
    /// 批771：失败/恢复各点一次名——容量上限失效必须显形。
    #[test]
    fn sink_rotate_fail_keeps_budget() {
        let dir = tmpdir("rotfail");
        let path = dir.join("rrd.log");
        std::fs::write(&path, vec![b'z'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
        std::fs::create_dir(dir.join("rrd.log.1")).unwrap();
        let mut sink = Rr3LogSink::rr3_open(path.clone()).expect("应能打开");
        sink.rr3_append("rrd: 行").expect("轮转失败不阻断本行");
        assert!(
            sink.written > RR3_LOG_MAX_BYTES,
            "rename 失败后预算必须按实际大小重记（清零会让上限在故障期失效）"
        );
        assert!(dir.join("rrd.log.1").is_dir(), "占位目录未被 rename 顶掉");
        let fail = sink.note.as_deref().unwrap_or("");
        assert!(fail.contains("轮转失败"), "失败必须留痕: {fail}");
        // 让位障碍移除后下一次轮转成功：恢复点名一次，此后不再重复
        std::fs::remove_dir(dir.join("rrd.log.1")).unwrap();
        sink.rr3_append("rrd: 再来一行").expect("写应成功");
        let back = sink.note.take().unwrap_or_default();
        assert!(back.contains("轮转恢复"), "恢复必须留痕: {back}");
        sink.rr3_append("rrd: 第三行").expect("写应成功");
        assert!(sink.note.is_none(), "健康轮转不点名");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// SPDX-License-Identifier: Apache-2.0
//! rrd 日志面：stdout / 文件落盘 / 内存环三面同源，含启动回填与启动摘要/降级快照。
//!
//! 2026-11-17 自 `lib.rs` 结构化拆分（纯移位）：公开路径由 `lib.rs` 的 re-export
//! 保持，`crate::rr3_log*` 调用点零改动；落盘**先于** stdout 的顺序见 [`rr3_log`]。
//! 2026-11-18 续轮十四把落盘臂（句柄 / 轮转 / 路径派生）拆到 `sink`，本文件只留
//! 出口、环、回填与启动快照；落盘从"每行 4 系统调用"改为常持句柄的 1 次写。

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Mutex, OnceLock};

use crate::rr3_lock;

#[cfg(unix)]
mod sink;
#[cfg(unix)]
pub(crate) use sink::{rr3_log_dir_ensure, rr3_log_rotate};
#[cfg(unix)]
pub use sink::{rr3_log_sink_info, rr3_log_sink_set, rr3_unit_log_dir};

/// 行字节（单点）：文本 + 换行一次成片。**分行两次 write 会在多线程日志下交错**
/// （A 行头 + B 行头 + 两个换行 ⇒ 排障看到被吞并的半行），且每次 write 各自
/// 一次系统调用；O_APPEND 的单次 write 是"行完整性"的唯一保证。
fn rr3_line_bytes(line: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(line.len() + 1);
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
    buf
}

/// 统一日志出口：stdout、行首 `rrd: `。集成测试的可观察面全靠它。
/// 走 `io::Write` 逐行写（行缓冲，管道里也按行 flush），父进程逐行读得到。
///
/// ADR-0010 裁定 5：stdout 行为一字不动，同一行**追加**一份进固定容量日志环；
/// `rr3.ctl.logs` 读环的尾部副本。环在这里单点落——rr3_log 是全 daemon 唯一日志出口，
/// 在别的调用点各存一份迟早分叉。
///
/// 批N5 件二笔2（§17 运维留痕）：sink 已定格时同一行再同步 append 进
/// `<socket>.log/rrd.log`——stdout/环/文件三面同源，重启回填见 [`rr3_log_backfill`]。
pub fn rr3_log(msg: &str) {
    let line = format!("rrd: {}", rr3_log_redact(msg));
    // **落盘先于 stdout**：stdout 是可观察面，文件是崩溃后的取证面——若先打 stdout，
    // "看到了这行"不等于"这行已在文件里"，关停/崩溃窗口会把已打过的行从取证面丢掉
    // （2026-11-17 macOS 腿实证：收尸行先到 stdout，紧随的 SIGTERM 让第二世回填缺行）。
    // 落盘失败只降级自身（`rr3_log_sink_append` 内点名一次），不挡 stdout 与环。
    #[cfg(unix)]
    sink::rr3_log_sink_append(&line);
    // stdout 是观测通道：管道关闭（EPIPE）时 `println!` 会 panic，主线程/收件线程
    // 一 panic 就把整个守护带走——与落盘臂"通道故障降级、不放大成可用性故障"的
    // 纪律相悖。写失败静默降级，环照常。
    let _ = rr3_log_emit(&mut std::io::stdout(), &line);
    let mut ring = rr3_lock(rr3_log_ring());
    rr3_ring_push(&mut ring, line, rr3_log_ring_cap());
}

fn rr3_log_tok(tok: &str) -> String {
    let lower = tok.to_ascii_lowercase();
    for k in ["token", "password", "secret", "api_key"] {
        let Some(pos) = lower.find(k) else {
            continue;
        };
        let after = &tok[pos + k.len()..];
        let trimmed = after.strip_prefix('"').unwrap_or(after);
        let Some(rest) = trimmed
            .strip_prefix('=')
            .or_else(|| trimmed.strip_prefix(':'))
        else {
            continue;
        };
        let sep_end = tok.len() - rest.len();
        return format!("{}***", &tok[..sep_end]);
    }
    tok.to_string()
}

const RR3_LOG_KEY: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

fn rr3_log_sk(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(pos) = rest.find("sk-") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 3..];
        let n = tail.bytes().take_while(|b| RR3_LOG_KEY.contains(b)).count();
        let (keep, cut) = if n < 6 { ("sk-", 0) } else { ("sk-***", n) };
        out.push_str(keep);
        rest = &tail[cut..];
    }
    out.push_str(rest);
    out
}

fn rr3_log_redact(msg: &str) -> String {
    let masked = rr3_log_sk(msg);
    masked
        .split(' ')
        .map(rr3_log_tok)
        .collect::<Vec<_>>()
        .join(" ")
}

/// 打点限流判据（批679）：连续前 3 次全打，其后每 30 次留一条摘要。
/// `n` = 本轮之前的连续次数（0 起）。低电期"拒绝 spawn"这类稳态等待
/// 每 5s 一拍，无限流时每个被扣模块 3.5 万行/天；限流只压日志，
/// 拒绝/保留计划的动作照走。与桥侧同名判据同形——两个交付物各自独立，
/// 判据在各自 crate 内单点（本函数即 rrd 侧唯一实现）。
pub fn rr3_log_gate(n: u32) -> bool {
    n < 3 || n.saturating_add(1) % 30 == 0
}

/// 单行写出（含换行与 flush，**一次 write 落整行**——见 [`rr3_line_bytes`]）：
/// 返回 false = 观测通道写失败，调用方降级不 panic。
fn rr3_log_emit(out: &mut dyn Write, line: &str) -> bool {
    out.write_all(&rr3_line_bytes(line))
        .and_then(|()| out.flush())
        .is_ok()
}

/// 日志环容量兜底值（行数）。512 行对"运维看刚才发生了什么"足够，内存成本有界；
/// 满了丢最旧（环形语义，不是"到顶即停"）。装配单正门由 daemon 启动读
/// `[runtime].log_ring_cap` 一次定格（[`rr3_log_ring_cap_set`]，批N5 件二 F-30——
/// 判据"环容量 ∈ 装配单键集，装载期缺即红"）；`--manifest` 调试路径与装载完成前
/// 先打的行按本值收。
const RR3_LOG_RING_CAP_FALLBACK: usize = 512;

/// 日志环容量的进程级定格点（OnceLock 首份胜出，与装配快照同语义）。
static RR3_LOG_RING_CAP: OnceLock<usize> = OnceLock::new();

/// 定格日志环容量（行数）。daemon 装配链装载成功后调一次；重复调用失败返回
/// `false`——容量是 boot 期事实，运行期不改。0 拒定格：入环的"满则丢最旧"在
/// 0 容量下无元素可丢，会持环锁死转；解析侧已把 0 判红，这里守 API 边界。
pub fn rr3_log_ring_cap_set(cap: usize) -> bool {
    cap > 0 && RR3_LOG_RING_CAP.set(cap).is_ok()
}

/// 当前生效的环容量：定格值未落（未走装配单路径/尚未装载完）按兜底值收。
fn rr3_log_ring_cap() -> usize {
    *RR3_LOG_RING_CAP.get().unwrap_or(&RR3_LOG_RING_CAP_FALLBACK)
}

/// 日志环的单点入环：满则先丢最旧再入队。独立成纯函数（环 + 容量都是参数），
/// 裁剪语义才能在无全局态的单测里钉死——OnceLock 一进程只 set 得上一次，
/// 直接打全局的用例会互相污染。容量调小的一次性收敛也在本循环：环长超过
/// 新容量时连丢到容量以内，不会出现"只丢一个、环永远缩不回去"的僵局。
fn rr3_ring_push(ring: &mut VecDeque<String>, line: String, cap: usize) {
    while ring.len() >= cap {
        ring.pop_front();
    }
    ring.push_back(line);
}

static RR3_LOG_RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

/// 本次装配摘要的一行定格：daemon 启动时 set 一次，`rr3.ctl.status` 读回。
/// 远程诊断不必先翻日志；首份胜出（进程内装配事实，运行期不改）。
#[cfg(unix)]
static RR3_BOOT_SUMMARY: OnceLock<String> = OnceLock::new();

/// 定格启动摘要（daemon 装配完成后调一次）；重复调用被拒。
#[cfg(unix)]
pub fn rr3_boot_summary_set(line: String) -> bool {
    RR3_BOOT_SUMMARY.set(line).is_ok()
}

/// 读启动摘要：未定格（非装配路径/尚未启动完）返回 None，不造假值。
#[cfg(unix)]
pub fn rr3_boot_summary_get() -> Option<String> {
    RR3_BOOT_SUMMARY.get().cloned()
}

/// 降级原因定格（模块, 类别, 点名文案）：daemon 装配完成后 set 一次，
/// `rr3.ctl.health` 读回。与启动摘要同源同刻；未定格返回 None（后门路径），不造假值。
#[cfg(unix)]
static RR3_DEGRADE_NOTES: OnceLock<serde_json::Value> = OnceLock::new();

/// 定格降级原因（daemon 装配完成后调一次）；重复调用被拒。
#[cfg(unix)]
pub fn rr3_degrade_set(v: serde_json::Value) -> bool {
    RR3_DEGRADE_NOTES.set(v).is_ok()
}

/// 读降级原因：未定格返回 None，不造假值。
#[cfg(unix)]
pub fn rr3_degrade_get() -> Option<serde_json::Value> {
    RR3_DEGRADE_NOTES.get().cloned()
}

fn rr3_log_ring() -> &'static Mutex<VecDeque<String>> {
    RR3_LOG_RING.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 日志环查询（`rr3.ctl.logs` 的数据源）：`prefix` 非空时只回包含该子串的行，
/// `tail > 0` 时只回最后 tail 行（0 = 不限）。只有 `conn`（`#[cfg(unix)]`）读它，
/// 所以本函数同样 cfg——Windows 侧无人调用，不 cfg 就是 `dead_code` 警告。
#[cfg(unix)]
pub fn rr3_log_query(prefix: &str, tail: usize) -> Vec<String> {
    rr3_log_filter(&rr3_lock(rr3_log_ring()), prefix, tail)
}

/// 查询的纯函数核（锁外可测）：过滤与尾行裁剪，不改环。
///
/// `tail > 0` 时**只从环尾往回收 tail 条**再反转——旧写法先全量 `cloned()` 再
/// `drain` 头部，大环（装配单 `log_ring_cap` 可调大）配小 tail 会白拷一遍全环。
#[cfg(unix)]
fn rr3_log_filter(lines: &VecDeque<String>, prefix: &str, tail: usize) -> Vec<String> {
    let hit = |line: &&String| prefix.is_empty() || line.contains(prefix);
    if tail == 0 {
        return lines.iter().filter(hit).cloned().collect();
    }
    let mut out: Vec<String> = lines.iter().rev().filter(hit).take(tail).cloned().collect();
    out.reverse();
    out
}

/// 启动回填（批N5 件二笔2，§17 运维留痕同轨判据）：读落盘文件尾，把崩溃前的最后
/// 若干行**静默**置回环头——不 println、不再落盘（行已在文件里）。未定格 sink =
/// no-op。次序语义：文件行必比本次启动已打的行旧，[`rr3_backfill_lines`] 给出的
/// 消费序保证 push_front 后最旧行恰在环头；超容量由下面的裁剪收敛，环恒是
/// "最后 cap 行"。
#[cfg(unix)]
pub fn rr3_log_backfill() {
    let Some(path) = sink::rr3_log_sink_path() else {
        return;
    };
    let cap = rr3_log_ring_cap();
    let mut order = rr3_backfill_order(path, cap);
    if order.len() < cap {
        // 轮转边界（批740）：崩溃恰在轮转后时，上一代尾部在 `<名>.1`——当前
        // 文件不足 cap 行才补读；两个文件各限 64KiB 尾块，总读取仍有界。
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            let old = path.with_file_name(format!("{name}.1"));
            let need = cap - order.len();
            order = rr3_backfill_merged(order, rr3_backfill_order(&old, need), cap);
        }
    }
    let mut ring = rr3_lock(rr3_log_ring());
    for line in order {
        ring.push_front(line);
    }
    while ring.len() > cap {
        ring.pop_front();
    }
}

/// 一个文件的回填序（最新在前，最多 cap 行）；读不到/空文件回空。
fn rr3_backfill_order(path: &std::path::Path, cap: usize) -> Vec<String> {
    let Some((text, partial)) = rr3_backfill_tail(path) else {
        return Vec::new();
    };
    rr3_backfill_lines(&text, partial, cap)
}

/// 两代合并（纯函数）：`new`/`old` 都是"最新在前"，合并后截到 cap。
/// push_front 的消费序 = 当前代新→旧、再上一代新→旧；环里最终是旧代在前。
fn rr3_backfill_merged(mut new: Vec<String>, old: Vec<String>, cap: usize) -> Vec<String> {
    new.extend(old);
    new.truncate(cap);
    new
}

/// 回填尾块字节数（有界 64KB）：512 行兜底 × 常见行长 ~80B 满配有余。读量由
/// 本常量决定，不由文件体量或读取期间的追加决定（批833）。
const RR3_LOG_BACKFILL_TAIL_BYTES: u64 = 64 * 1024;

/// 读日志尾块（有界 64KB）：返回（有损解码文本，块首是否残行）；任何 IO 失败
/// 回 None——回填是观测面兜底，不阻断 boot。
fn rr3_backfill_tail(path: &std::path::Path) -> Option<(String, bool)> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // 从尾块取（append 不轮转下文件无界，整读违背"有界"本意）；起点不在文件头
    // 时块首行可能截断，丢弃（rr3_backfill_lines 的 drop_first）。
    let start = len.saturating_sub(RR3_LOG_BACKFILL_TAIL_BYTES);
    // 起点前一个字节决定块首行是否残行：上一行以 '\n' 收尾即块首行完整，
    // 不必丢（旧序无条件丢，每重启白丢一行历史）；读不到按残行保守处理。
    let mut prev = None;
    if start > 0 {
        let mut one = [0u8; 1];
        if f.seek(SeekFrom::Start(start - 1)).is_ok() && f.read_exact(&mut one).is_ok() {
            prev = Some(one[0]);
        }
    }
    f.seek(SeekFrom::Start(start)).ok()?;
    let bytes = rr3_tail_read(&mut f)?;
    // 有损解码：尾块起点常落在多字节字符中间（中文日志每行都可能是），旧序
    // `read_to_string` 遇非 UTF-8 边界整块 Err，回填被静默跳过＝重启后环里没有
    // 崩溃前的行；块首残行由 drop_first 丢弃。
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Some((text, rr3_tail_partial(prev, start)))
}

/// 尾块读尽（至多一块）：读取量由块常量封顶，不由文件体量或读取期间的追加
/// 决定——旧序 `read_to_end` 在"算完 start 后别处仍在 append"时会把新增量一并
/// 读进内存，"有界 64KB"只写在注释里、不在代码里。
fn rr3_tail_read(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    r.take(RR3_LOG_BACKFILL_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// 尾块首行是否残行（纯函数）：起点在文件头不算；否则看起点前一字节——上一行
/// 以 '\n' 收尾即块首行完整。读不到前一字节（`prev=None`）按残行保守处理。
fn rr3_tail_partial(prev: Option<u8>, start: u64) -> bool {
    start > 0 && prev != Some(b'\n')
}

/// 回填行集（纯函数）：文本按行取尾 `cap` 行，按 push_front 消费序返回——
/// 最新在前，依次 push_front 后时序与文件一致（最旧在环头）。`drop_first` =
/// 尾块起点不在文件头：块首行可能是截断的半行，丢弃。独立纯函数是为单测能
/// 无全局态地钉选取序（同 [`rr3_ring_push`] 的理由）。
fn rr3_backfill_lines(text: &str, drop_first: bool, cap: usize) -> Vec<String> {
    let mut lines: Vec<&str> = text.lines().collect();
    if drop_first && !lines.is_empty() {
        lines.remove(0);
    }
    lines.reverse();
    lines.into_iter().take(cap).map(str::to_string).collect()
}

#[cfg(test)]
mod tests;

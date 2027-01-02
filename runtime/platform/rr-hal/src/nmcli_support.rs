// SPDX-License-Identifier: Apache-2.0
//! nmcli 子进程承载的公共机制层（0.0.5 批M M-γ，MC-6 抽共享）：terse 转义/字段
//! 提取与"spawn + 超时守护 + 管道读"的执行函数，自 [`crate::linux_link`] 原样迁入——
//! NM terse 协议语义与子进程超时守护各是一个事实，一个事实一个真值点，不允许
//! 链路读数与配网凭据存储（MC-6 [`crate::provision_store`]）两处各抄一份。
//!
//! 编译门 `cfg(any(target_os = "linux", test))`：linux 全编译（两个后端消费）；
//! macOS 非 test 面不编译（无消费方——选择函数 linux 分支体在非 linux 平台被
//! cfg 剔除）；macOS test 面编译——MC-6 的"NMCONF_HOME 夹具主机可测"判据要求
//! 凭据存储用例在门禁主机直跑（linux_link 的单重平台门不让测试上主机，MC-6
//! 不能沿用）。

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::{Rr3ErrText, Rr3HalError};

/// 子进程存活轮询间隔：超时判定的分辨率。nmcli 正常毫秒级返回，10 ms 轮询
/// 的空转代价可忽略；比它粗会让超时迟到，比它细纯烧 CPU。
pub(crate) const RR3_NM_POLL: Duration = Duration::from_millis(10);

/// 夹具/冒烟用例的 nmcli 子进程超时档（**非计时用例**用）：假脚本与真 nmcli
/// 都毫秒级返回，本档只防"夹具真挂死"，取生产 config `timeout_ms` 同档
/// （`rock3-modules/rr3-connect/config.toml` = 20000）。此前各逻辑用例硬写 5 s，
/// 假脚本 spawn 在 macOS 并行负载下偶发超 5 s，会让 parse/持久化语义用例假红
/// （0.0.5 批M MC-10 前置修）。**超时守护本体**由各 `*_timeout_kills_slow_child`
/// 用例以 100 ms 档独立钉，不用本档。
#[cfg(test)]
pub(crate) const RR3_TEST_NM_TIMEOUT: Duration = Duration::from_secs(20);

/// terse 值的反转义：NM terse 模式把值里的 `:` 与 `\` 分别转义成 `\:`
/// 与 `\\`（否则冒号分隔表无法承载含冒号的 SSID）。
pub(crate) fn rr3_nm_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            rr3_nm_esc(chars.next(), &mut out);
        } else {
            out.push(c);
        }
    }
    out
}

/// 反斜杠后的一个字符：`\:`/`\\` 与其余字符都原样落账，无后继则不产出。
fn rr3_nm_esc(next: Option<char>, out: &mut String) {
    out.extend(next);
}

/// terse 输出里取一个字段值：逐行找 `key:` 前缀，冒号后整段返回
/// （值内可能有转义冒号，不能再 split；取值后调用方自行反转义）。
pub(crate) fn rr3_nm_field<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    out.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
}

/// 管道置非阻塞（linux）：读线程据此按 deadline 轮询收敛，不被幸存孙进程
/// 持写端拖死；失败只退化阻塞读，不阻断执行。非 linux 无 libc 依赖（退化
/// 阻塞读，假件不 fork 孙进程，EOF 立到）。
#[cfg(target_os = "linux")]
fn rr3_nm_nonblock(pipe: &impl std::os::fd::AsRawFd) {
    // SAFETY：pipe 在其生命周期内给出有效 raw fd；F_GETFL/F_SETFL 不带指针参数，
    // 失败只是拿不到/设不上非阻塞位，下面的有界读循环仍按 deadline 收敛。
    unsafe {
        let f = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
        if f >= 0 {
            libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, f | libc::O_NONBLOCK);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn rr3_nm_nonblock(_pipe: &impl Read) {}

/// 子进程输出字节上限：nmcli 的 terse 输出是行文本（扫描表每 AP 一行），1 MiB
/// 已远超真实环境；设帽防"nmcli 被替换/异常刷屏"把内存吃穿（deadline 只管时间，
/// 不管字节量——2026-11-09 静态审计）。
const RR3_NM_OUT_CAP: usize = 1 << 20;

/// 读循环终止条件：到点或到字节帽。
fn rr3_nm_stop(out: &[u8], deadline: Instant) -> bool {
    Instant::now() >= deadline || out.len() >= RR3_NM_OUT_CAP
}

/// 一次读错误后的处置：WouldBlock 睡一轮重试、Interrupted 立刻重试、其余终止。
fn rr3_nm_retry(kind: std::io::ErrorKind) -> bool {
    if kind == std::io::ErrorKind::WouldBlock {
        std::thread::sleep(RR3_NM_POLL);
    }
    matches!(
        kind,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
    )
}

/// 两平台共用的读循环主体：EOF/到点/超帽/错误四出口。超帽截断返回，调用方按
/// 自身的解析/报错路径处理残文（不在这里判业务语义）。
fn capped_loop(s: &mut impl Read, deadline: Instant) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while !rr3_nm_stop(&out, deadline) && rr3_nm_step(s, &mut buf, &mut out) {}
    out
}

/// 一次读步：EOF/不可重试错误回 `false`（循环终止），读到内容或可重试错误回
/// `true`（继续读）。
fn rr3_nm_step(s: &mut impl Read, buf: &mut [u8], out: &mut Vec<u8>) -> bool {
    match s.read(buf) {
        Ok(0) => false,
        Ok(n) => {
            let room = RR3_NM_OUT_CAP - out.len();
            out.extend_from_slice(&buf[..n.min(room)]);
            true
        }
        Err(e) => rr3_nm_retry(e.kind()),
    }
}

/// 凭据键判定：`psk` / `password` / `*.psk`（裸键与等号式键同一判据）。
fn rr3_nm_secret(key: &str) -> bool {
    ["psk", "password"].contains(&key) || key.ends_with(".psk")
}

/// 等号形式单个参数：凭据键值打码，其余原样。
fn rr3_nm_pair(a: &str, k: &str) -> String {
    if rr3_nm_secret(k) {
        format!("{k}=***")
    } else {
        a.to_string()
    }
}

/// 错误文案里的 argv 脱敏：Wi-Fi 凭据只以 `psk`/`password` 键的下一项或
/// `*.psk=...` 形式出现；超时/非零错误不得把口令写进日志（凭据泄漏面）。
fn rr3_nm_redact(args: &[&str]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut mask_next = false;
    for a in args {
        mask_next = rr3_nm_mask(a, &mut out, mask_next);
    }
    out.join(" ")
}

/// 单个 argv 的脱敏步：上一项是凭据键则整体打码，否则按键判定；返回下一项
/// 是否须整体打码。
fn rr3_nm_mask(a: &str, out: &mut Vec<String>, mask_next: bool) -> bool {
    if mask_next {
        out.push("***".to_string());
        return false;
    }
    rr3_nm_arg(a, out)
}

/// 单个 argv 脱敏：等号形式按键判定是否打码，裸项原样；返回下一项是否须整体
/// 打码（`psk`/`password` 类键的值是独立的下一项）。
fn rr3_nm_arg(a: &str, out: &mut Vec<String>) -> bool {
    if let Some((k, _)) = a.split_once('=') {
        out.push(rr3_nm_pair(a, k));
        return false;
    }
    out.push((*a).to_string());
    rr3_nm_secret(a)
}

/// 单管道读线程：spawn 后立刻并发排空，防子进程写满 64KiB 管道缓冲后卡在
/// write 上、父进程又在 `try_wait` 上等它退出的互锁死锁（先 wait 后读的旧序）。
fn rr3_nm_reader(
    pipe: Option<Box<dyn Read + Send>>,
    deadline: Instant,
) -> Result<Receiver<Vec<u8>>, Rr3HalError> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("rr3-nm-rd".into())
        .spawn(move || {
            let out = pipe
                .map(|mut s| capped_loop(&mut s, deadline))
                .unwrap_or_default();
            let _ = tx.send(out);
        })
        .map_err(|e| {
            Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                "nmcli 管道读线程起不来: {e}"
            )))
        })?;
    Ok(rx)
}

/// 单管道读线程的输出通道
type Rr3NmOut = Receiver<Vec<u8>>;

/// 两条管道同时起读线程（stdout/stderr 各一，避免单向读让另一向写满卡住）；
/// 任一起线程失败即收尸子进程，不留下无人回收的 nmcli。
fn rr3_nm_pipes(
    child: &mut std::process::Child,
    deadline: Instant,
) -> Result<(Rr3NmOut, Rr3NmOut), Rr3HalError> {
    if let Some(s) = child.stdout.as_ref() {
        rr3_nm_nonblock(s);
    }
    if let Some(s) = child.stderr.as_ref() {
        rr3_nm_nonblock(s);
    }
    let out = child
        .stdout
        .take()
        .map(|s| Box::new(s) as Box<dyn Read + Send>);
    let err = child
        .stderr
        .take()
        .map(|s| Box::new(s) as Box<dyn Read + Send>);
    match (rr3_nm_reader(out, deadline), rr3_nm_reader(err, deadline)) {
        (Ok(out_rx), Ok(err_rx)) => Ok((out_rx, err_rx)),
        (Err(e), _) | (_, Err(e)) => {
            rr3_nm_kill(child);
            Err(e)
        }
    }
}

/// 起 nmcli 子进程：ETXTBSY（26）为瞬态（测试刚写假脚本/并行负载），有界重试 2 次
fn rr3_nm_spawn(nmcli: &Path, args: &[&str]) -> Result<std::process::Child, Rr3HalError> {
    for tries in 0..3 {
        let spawned = Command::new(nmcli)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        match spawned {
            Ok(c) => return Ok(c),
            Err(e) => {
                if tries < 2 && e.raw_os_error() == Some(26) {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
                    &format!("起 nmcli 失败: {e}（NetworkManager/nmcli 不在位？）"),
                )));
            }
        }
    }
    unreachable!()
}

/// 起一次 nmcli 子进程（terse 模式由调用方的 args 自带），带超时守护：
/// spawn 后立即起两条读线程并发排空管道，再轮询 `try_wait`；到点 kill 并
/// 显式回错（0.0.5 批I N-2）。超时分支回错即走，读线程按 deadline 自收敛
/// （linux 非阻塞有界；幸存孙进程持写端不再拖垮超时兜底）。正常退出后从
/// 通道收齐两条管道（线程按退出后一档 deadline 收敛），非零退出点名回错。
pub(crate) fn rr3_nm_run(
    nmcli: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, Rr3HalError> {
    let mut child = rr3_nm_spawn(nmcli, args)?;
    let deadline = Instant::now() + timeout;
    let drain_end = deadline.checked_add(timeout).unwrap_or(deadline);
    let (out_rx, err_rx) = rr3_nm_pipes(&mut child, drain_end)?;
    let status = rr3_nm_await(&mut child, deadline, timeout, args)?;
    rr3_nm_finish(status, args, &out_rx, &err_rx)
}

/// 正常退出后的收尾：收齐两条管道输出，非零退出即点名回错，成功回 stdout。
fn rr3_nm_finish(
    status: Option<std::process::ExitStatus>,
    args: &[&str],
    out_rx: &Receiver<Vec<u8>>,
    err_rx: &Receiver<Vec<u8>>,
) -> Result<String, Rr3HalError> {
    let stdout = out_rx.recv().unwrap_or_default();
    let stderr = err_rx.recv().unwrap_or_default();
    if !status.map(|s| s.success()).unwrap_or(false) {
        return Err(rr3_nm_exit_err(args, &stderr));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// 等退出并裁超时：超时即回错（`None` 状态只属超时路径，已在上游折错）。
fn rr3_nm_await(
    child: &mut std::process::Child,
    deadline: Instant,
    timeout: Duration,
    args: &[&str],
) -> Result<Option<std::process::ExitStatus>, Rr3HalError> {
    let (status, timed_out) = rr3_nm_wait(child, deadline)?;
    if timed_out {
        return Err(rr3_nm_timeout_err(timeout, args));
    }
    Ok(status)
}

/// 超时回错（文案带超时档与脱敏 argv——口令不进日志）。
fn rr3_nm_timeout_err(timeout: Duration, args: &[&str]) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
        "nmcli 超时（>{}ms）被终止: {}",
        timeout.as_millis(),
        rr3_nm_redact(args),
    )))
}

/// 退出非零回错（文案带脱敏 argv 与 stderr 原文）。
fn rr3_nm_exit_err(args: &[&str], stderr: &[u8]) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
        "nmcli 退出非零（{}）: {}",
        rr3_nm_redact(args),
        String::from_utf8_lossy(stderr).trim()
    )))
}

/// 等子进程退出：到点 kill 并标记超时（`(status, timed_out)`），等待失败即回错。
fn rr3_nm_wait(
    child: &mut std::process::Child,
    deadline: Instant,
) -> Result<(Option<std::process::ExitStatus>, bool), Rr3HalError> {
    loop {
        let Some(done) = rr3_nm_poll(child, deadline)? else {
            continue;
        };
        return Ok(done);
    }
}

/// 一拍轮询：已退出/到点即回终局，否则睡一轮后回 `None`（继续等）。
fn rr3_nm_poll(
    child: &mut std::process::Child,
    deadline: Instant,
) -> Result<Option<(Option<std::process::ExitStatus>, bool)>, Rr3HalError> {
    match child.try_wait() {
        Ok(Some(st)) => Ok(Some((Some(st), false))),
        Ok(None) => rr3_nm_idle(child, deadline),
        Err(e) => Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
            &format!("nmcli 等待失败: {e}"),
        ))),
    }
}

/// 未退出一拍：到点收尸并标超时，否则睡一轮等下一拍。
fn rr3_nm_idle(
    child: &mut std::process::Child,
    deadline: Instant,
) -> Result<Option<(Option<std::process::ExitStatus>, bool)>, Rr3HalError> {
    if Instant::now() >= deadline {
        rr3_nm_kill(child);
        return Ok(Some((None, true)));
    }
    std::thread::sleep(RR3_NM_POLL);
    Ok(None)
}

/// 到点收尸：kill 直子进程并回收（孙进程不在守护面内）。
fn rr3_nm_kill(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 超时/非零错误里的 argv 必须脱敏：ssid 与非凭据值保留，psk 值打码。
    #[test]
    fn redact_wifi_psk() {
        let args = [
            "con",
            "modify",
            "rr3-provision",
            "802-11-wireless.ssid",
            "Home",
            "802-11-wireless-security.psk",
            "s3cret",
            "802-11-wireless-security.key-mgmt",
            "wpa-psk",
        ];
        let s = rr3_nm_redact(&args);
        assert!(s.contains("Home"), "ssid 保留: {s}");
        assert!(s.contains("wpa-psk"), "非凭据值保留: {s}");
        assert!(!s.contains("s3cret"), "口令不得出现: {s}");
        assert!(s.contains("***"), "凭据位必须打码: {s}");
        let eq = rr3_nm_redact(&["con", "modify", "x", "802-11-wireless-security.psk=s3cret"]);
        assert!(
            !eq.contains("s3cret") && eq.contains("802-11-wireless-security.psk=***"),
            "等号形式同样脱敏: {eq}"
        );
    }

    /// 读帽：源源不断的输入也只收到 1MiB（deadline 管时间，帽管字节量）。
    #[test]
    fn read_stops_byte_cap() {
        let mut src = std::io::repeat(b'x').take((RR3_NM_OUT_CAP as u64) * 4);
        let out = capped_loop(&mut src, Instant::now() + Duration::from_secs(5));
        assert_eq!(out.len(), RR3_NM_OUT_CAP, "超帽即截断");
    }
}

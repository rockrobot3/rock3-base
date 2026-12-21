// SPDX-License-Identifier: Apache-2.0
//! 读侧循环与静默上界（ADR-0025 裁定 1/4）：注册后的逐帧读取、读错分流与
//! 空闲回收。父模块 `conn.rs` 只留连接主流程与收尾，本文件不碰协议路由
//! （`rr3_serve_frame` 仍在父模块，是唯一入口）。
//!
//! 上界语义：静默上界 = 该模块自己申报的 `watchdog_ms × 2`。2 倍是归属裁定
//! ——保证看门狗先到期，连接收尾走 `Silent`，判死/广播/重启预算只归看门狗
//! 一拍。健康模块按 heartbeat_ms 喂狗（< watchdog_ms），正常业务永远触不到
//! 这条界。

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rr_ipc::{rr3_frame_read_cap, Rr3FrameError, RR3_FRAMING_PLEN_CAP_DEFAULT};

use super::{rr3_peer_gone, rr3_serve_frame, Rr3ConnCtx, Rr3Flow, Rr3Peer};
use crate::registry::RrdRegistry;
use crate::{rr3_lock, rr3_log};

/// 写向坏死的收尾原因（单点文案，两处判定共用）
const RR3_WRITE_DEAD: &str =
    "写向已坏（写超时或通道错误，字节流可能停在帧中间）：本连接回收，不在残帧流上继续服务";

/// 注册后读侧静默上界就位（ADR-0025 裁定 1/4），返回上界毫秒；0 = 不设上界。
///
/// 在册事实缺失或看门狗窗口为 0 时不设上界并留痕——宁可退化为无上界，也不拿
/// 错的上界误杀健康连接。
pub(super) fn rr3_conn_idle_set(
    stream: &UnixStream,
    shared: &Arc<Mutex<RrdRegistry>>,
    name: &str,
) -> Result<u64, String> {
    let idle_ms = rr3_lock(shared)
        .rr3_reg_facts(name)
        .map(|f| f.watchdog_ms.saturating_mul(2))
        .unwrap_or(0);
    rr3_idle_arm(stream, name, idle_ms)?;
    Ok(idle_ms)
}

/// 按上界落位：有窗口即设读超时，无窗口走无上界分支。
///
/// 设超时失败但对端已走（macOS 对已断开的 UNIX socket 设 `SO_RCVTIMEO` 返回 EINVAL，
/// 与连接建立窗口同一根因）：不必再设上界，读循环会立刻读到 EOF 并按**干净收尾**
/// 记账——不能把这当成故障，否则一次正常断开会被记成崩溃（非 owned 连接会多记
/// 一次失败并广播 failed）。其余失败照旧点名。
fn rr3_idle_arm(stream: &UnixStream, name: &str, idle_ms: u64) -> Result<(), String> {
    if idle_ms > 0 {
        if let Err(e) = stream.set_read_timeout(Some(Duration::from_millis(idle_ms))) {
            if !rr3_peer_gone(stream) {
                return Err(format!("set_read_timeout 失败: {e}"));
            }
        }
        Ok(())
    } else {
        rr3_idle_unbounded(stream, name)
    }
}

/// 无上界分支：留痕并清掉读超时（退化依赖对端断开）。清超时失败同 [`rr3_idle_arm`]：
/// 对端已走即放行，读循环的 EOF 会给出干净收尾。
fn rr3_idle_unbounded(stream: &UnixStream, name: &str) -> Result<(), String> {
    rr3_log(&format!(
        "{name} 无可用看门狗窗口（在册事实缺失或为 0），读侧不设静默上界——\
         连接回收退化为依赖对端断开"
    ));
    if let Err(e) = stream.set_read_timeout(None) {
        if !rr3_peer_gone(stream) {
            return Err(format!("清读超时失败: {e}"));
        }
    }
    Ok(())
}

/// 注册后的读循环：逐帧读、逐帧处理，直到干净收尾或带原因断开。
/// EOF（对端关连接）与 `rr3.unregister` 都是 `QuitClean`；其余读错/处理错带原因返回。
///
/// `idle_ms` 是注册后静默上界（ADR-0025：2 × 该模块看门狗窗口，0 = 不设上界）。
/// 触发时文案点名空闲时长与归属——判死、广播、重启预算仍归看门狗那一拍，本循环
/// 只回收连接本身。
///
/// 每帧前先看写死标志（批615）：writer 或应答路径只要有一帧写失败，字节流就可能
/// 停在帧中间——继续读下去等于拿对端的下一个请求去配错位的长度前缀。此处按
/// 连接断开收尾，走标准死亡记账，不让连接"看起来还活着"。
pub(super) fn rr3_read_loop(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    reader: &mut UnixStream,
    idle_ms: u64,
) -> Result<Rr3Flow, String> {
    let mut last_frame = Instant::now();
    loop {
        if me.rr3_write_dead() {
            return Err(RR3_WRITE_DEAD.to_string());
        }
        // 逐帧读：`Some` = 该收尾了（干净或带原因），`None` = 继续下一帧。
        if let Some(done) = rr3_read_step(out, ctx, me, reader, &mut last_frame, idle_ms) {
            break done;
        }
    }
}

/// 静默上界读包装：按"上一完整帧 + idle_ms"的累计截止时间拦截慢滴字节流，
/// 防止每读一次就重置 SO_RCVTIMEO 的慢速半帧无限保活。
struct Rr3IdleReader<'a> {
    inner: &'a mut UnixStream,
    deadline: Option<Instant>,
}

impl Read for Rr3IdleReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "静默上界到期",
            ));
        }
        self.inner.read(buf)
    }
}

/// 读一帧并处理；`Some(结论)` = 收尾，`None` = 本帧已消化、继续读。
fn rr3_read_step(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    reader: &mut UnixStream,
    last_frame: &mut Instant,
    idle_ms: u64,
) -> Option<Result<Rr3Flow, String>> {
    let deadline = (idle_ms > 0).then(|| *last_frame + Duration::from_millis(idle_ms));
    let mut wrapped = Rr3IdleReader {
        inner: reader,
        deadline,
    };
    match rr3_frame_read_cap(&mut wrapped, RR3_FRAMING_PLEN_CAP_DEFAULT) {
        Ok(frame) => {
            *last_frame = Instant::now();
            // writer 可能在本次阻塞读期间写坏（并发置位）：这一帧不再服务——
            // 应答写进残帧流只会把对端的解析错位坐实。
            if me.rr3_write_dead() {
                return Some(Err(RR3_WRITE_DEAD.to_string()));
            }
            match rr3_serve_frame(out, ctx, me, &frame) {
                Ok(Rr3Flow::Keep) => None,
                Ok(Rr3Flow::QuitClean) => Some(Ok(Rr3Flow::QuitClean)),
                Err(reason) => Some(Err(reason)),
            }
        }
        Err(Rr3FrameError::Closed) => Some(Ok(Rr3Flow::QuitClean)),
        Err(e) => Some(Err(rr3_read_err(&e, *last_frame, idle_ms))),
    }
}

/// 读错文案：静默超时（上界 = 2 × 看门狗）与普通读错分流。
fn rr3_read_err(e: &Rr3FrameError, last_frame: Instant, idle_ms: u64) -> String {
    let idle = last_frame.elapsed().as_millis() as u64;
    if idle_ms > 0 && idle >= idle_ms {
        // 口径自洽（批761）：旧文案"上界 = 2 × 看门狗 {idle_ms}ms"会把上界本身
        // 当成看门狗窗口读；两个数一起给，读者不必自己做除法。
        let watchdog = idle_ms / 2;
        format!(
            "静默超时：{idle}ms 无完整帧（上界 {idle_ms}ms = 2 × 看门狗 {watchdog}ms），\
             本连接回收；判死与重启归看门狗一拍"
        )
    } else {
        format!("帧读取失败: {e:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 读错文案两分支（批761）：静默超时须同时给出上界与看门狗窗（口径自洽），
    /// 未到上界的读错走通用分支、不冒充超时。
    #[test]
    fn read_err_message_shape() {
        let old = Instant::now()
            .checked_sub(Duration::from_millis(2_500))
            .expect("时钟");
        let msg = rr3_read_err(&Rr3FrameError::Closed, old, 2_000);
        assert!(msg.contains("上界 2000ms"), "{msg}");
        assert!(msg.contains("看门狗 1000ms"), "上界须能让出看门狗窗: {msg}");
        let fresh = Instant::now();
        let plain = rr3_read_err(&Rr3FrameError::Closed, fresh, 2_000);
        assert!(!plain.contains("静默超时"), "未到上界不得冒充超时: {plain}");
    }

    /// 对端已走时设读上界失败（macOS EINVAL）不得判故障：放行让读循环拿 EOF，
    /// 收尾按干净断开记账。活对端与无上界分支同样 Ok。
    #[test]
    fn idle_arm_peer_gone_ok() {
        let (live, peer) = UnixStream::pair().expect("pair");
        drop(peer);
        assert!(
            rr3_idle_arm(&live, "m", 1000).is_ok(),
            "对端已走时设上界失败不得判故障"
        );
        assert!(
            rr3_idle_unbounded(&live, "m").is_ok(),
            "对端已走时清上界失败不得判故障"
        );
        let (live2, _peer2) = UnixStream::pair().expect("pair");
        assert!(rr3_idle_arm(&live2, "m", 1000).is_ok());
    }
}

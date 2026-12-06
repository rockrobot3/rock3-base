// SPDX-License-Identifier: Apache-2.0
//! watchdog 稳态摘要与拍超时点名（批715 立、批717 从 tick.rs 迁出）。
//!
//! 为什么单独成册：本册是"判死线程还在不在转"的观测面——摘要行（每窗口一次）与
//! 超时点名（限流：连续第 1 拍与其后每 60 拍）共用同一份拍耗时判据。tick.rs 只留
//! 循环机制与到期扇出，行数回到结构余量以内（<500 门）。
//!
//! 纪律：窗口判定归 `crate::period`（与 supervisor 摘要同源），计数只归本线程；
//! 摘要只在扫描拍末产出——长 tick 下"只喂狗"的唤醒不刷"扫描=0"。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{rr3_tick_over, WD_OVERRUNS};
use crate::period::{rr3_note_ms, Rr3Win};
use crate::rr3_log;

/// 拍超时点名：超时累计全局加一，连续第 1 拍与其后每 60 拍各打一行；
/// 返回本拍是否超时（摘要计数要用）。
pub(super) fn rr3_wd_over_note(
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

/// 稳态摘要累加器：窗口与计数归它，循环只喂"这拍扫了多久/判死几条/是否超时"；
/// 每窗口末交出一行（None = 未到期）。
pub(super) struct Rr3WdNote {
    win: Rr3Win,
    tick: Duration,
    scans: u64,
    over: u64,
    expired: u64,
    worst: Duration,
}

impl Rr3WdNote {
    pub(super) fn rr3_wd_note_new(tick: Duration, at: Instant) -> Self {
        Self {
            win: Rr3Win::rr3_win_new(Duration::from_millis(rr3_note_ms()), at),
            tick,
            scans: 0,
            over: 0,
            expired: 0,
            worst: Duration::ZERO,
        }
    }

    pub(super) fn rr3_wd_tick(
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

/// 摘要行（纯格式化）：一行答"还在扫吗、本窗口判死了几条、最慢一次扫描"。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 摘要行形：窗口/节拍/扫描/超时/判死/最慢扫描六项齐全，单位固定。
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
}

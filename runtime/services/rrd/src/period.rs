// SPDX-License-Identifier: Apache-2.0
//! 周期摘要窗口（批715）：rrd 内所有"每窗口一行"的循环共用同一个缺省与同一个
//! env，窗口判定只此一处实现。
//!
//! 为什么抽出来：supervisor 与 watchdog 是两条独立的生产循环（批702 要求每条都
//! 有两段日志）。窗口判定各写一份会出现"同一个 env 两种语义"，而判据本身只有三行
//! ——重复的是机制，不是策略；文案仍归各循环（[`crate::supervisor::note`] 与
//! `daemon::tick` 的 `rr3_wd_note`）。
//!
//! 纪律：窗口判定只在拍末做（调用方给拍起点时刻），窗口 0 = 关闭；`Rr3Win` 不读
//! 时钟、不睡、不打日志。

use std::time::{Duration, Instant};

/// 摘要窗口缺省 10min：一次整机启动加少量重启远短于此；稳态每 10min 一行不构成
/// 噪声，而出事时这行正是"距上次摘要多久没动静"的时间锚。
pub const RR3_NOTE_MS_DEFAULT: u64 = 600_000;

/// 窗口毫秒数（env `RR3_NOTE_MS`，非法值/未设回缺省，0 = 关闭）。
/// 批715 起由 `RR3_SUPER_NOTE_MS` 改名：同一窗口口径扩到 watchdog，名字不再限定
/// supervisor（旧名无外部使用者，改名不保留别名）。
pub fn rr3_note_ms() -> u64 {
    std::env::var("RR3_NOTE_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(RR3_NOTE_MS_DEFAULT)
}

/// 窗口计时器：`last` = 上次落行时刻；到期判定只读调用方给的 `now`。
pub struct Rr3Win {
    window: Duration,
    last: Instant,
}

impl Rr3Win {
    pub fn rr3_win_new(window: Duration, at: Instant) -> Self {
        Self { window, last: at }
    }

    /// 窗口长度（文案要印它；窗口只有这一份真值）。
    pub fn rr3_win_span(&self) -> Duration {
        self.window
    }

    /// 到期则返回 true 并把起点推到 `now`（同一窗口只落一行）；窗口 0 永不
    /// 到期——"关闭"必须能表达，不能靠 0ms 每拍都真。
    pub fn rr3_win_due(&mut self, now: Instant) -> bool {
        if self.window.is_zero() || now.saturating_duration_since(self.last) < self.window {
            return false;
        }
        self.last = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 窗口边界：窗口内静默、到期一次、落完重新计时；窗口 0 永不落。
    #[test]
    fn win_bounds() {
        let t0 = Instant::now();
        let mut w = Rr3Win::rr3_win_new(Duration::from_secs(10), t0);
        assert_eq!(w.rr3_win_span(), Duration::from_secs(10));
        assert!(!w.rr3_win_due(t0 + Duration::from_secs(9)), "窗口内静默");
        assert!(w.rr3_win_due(t0 + Duration::from_secs(10)), "到期一次");
        assert!(!w.rr3_win_due(t0 + Duration::from_secs(11)), "落完重新计时");
        assert!(w.rr3_win_due(t0 + Duration::from_secs(20)), "下一窗口再落");
        let mut off = Rr3Win::rr3_win_new(Duration::ZERO, t0);
        assert!(
            !off.rr3_win_due(t0 + Duration::from_secs(3600)),
            "窗口 0 = 关闭"
        );
    }
}

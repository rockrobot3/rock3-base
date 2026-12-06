// SPDX-License-Identifier: Apache-2.0
//! supervisor 周期摘要（批705，批702 日志两段纪律的第二段）。
//!
//! 稳态下 supervisor 只会打状态变化行（spawn / 收尸 / 停止重启）；一旦现场卡住，
//! 读日志的人无法回答"它还在转吗、现在欠着什么"。本文件只做一件事：每窗口末打
//! 一行快照——计划 / 存活 / 待启 + 模块三态计数 + 窗口内最慢一拍；窗口默认 10min，
//! env `RR3_SUPER_NOTE_MS` 可调（0 = 关闭，供取证时收紧）。
//!
//! 边界：节拍与收件归 supervisor.rs（机制），窗口与文案归本文件（策略）；摘要行
//! **绝不**逐拍打——稳态无输出是特性，不是缺陷。注册表快照只在窗口末取一次，锁
//! 不进热路径。窗口判定在每拍末做，故节拍大于窗口时按节拍推进（安静档 1h 节拍
//! 下等不到第一行；生产节拍 200ms，10min 窗口精度远高于此）。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::registry::{Rr3Phase, RrdRegistry};
use crate::{rr3_lock, rr3_log};

/// 摘要窗口缺省 10min：一次整机启动加少量重启远短于此；稳态每 10min 一行不构成
/// 噪声，而出事时这行正是"距上次摘要多久没动静"的时间锚。
pub const RR3_SUPER_NOTE_MS_DEFAULT: u64 = 600_000;

/// 窗口毫秒数（env `RR3_SUPER_NOTE_MS`，非法值/未设回缺省，0 = 关闭）。
pub fn rr3_note_ms() -> u64 {
    std::env::var("RR3_SUPER_NOTE_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(RR3_SUPER_NOTE_MS_DEFAULT)
}

/// 注册表三态计数：`up` = registered + running（尚未收到心跳的 registered 仍算在场，
/// 判活归心跳超时那条路），`degraded` / `failed` 各自点名。纯函数，供摘要与测试共用。
pub fn rr3_phase_tally(snap: &[(String, u64, Rr3Phase)]) -> (usize, usize, usize) {
    let mut up = 0;
    let mut degraded = 0;
    let mut failed = 0;
    for (_, _, phase) in snap {
        match phase {
            Rr3Phase::Registered | Rr3Phase::Running => up += 1,
            Rr3Phase::Degraded => degraded += 1,
            Rr3Phase::Failed => failed += 1,
        }
    }
    (up, degraded, failed)
}

/// 摘要行（纯格式化）：一行里给出"跑了多久、欠什么、有几个、刚才最慢多久"。
/// `uptime` 是守护启动至今（区分"刚重启"与"稳定数小时"），`worst` 只含本窗口；
/// `beat` 是扫尸节拍——它同时是每拍耗时的基线（稳态下一拍≈节拍），不印出来，
/// "最慢一拍=200000us"就无从判断是闲等还是真卡。
pub fn rr3_super_note(
    window: Duration,
    beat: Duration,
    uptime: Duration,
    sizes: (usize, usize, usize),
    phases: (usize, usize, usize),
    worst: Duration,
) -> String {
    let (jobs, alive, due) = sizes;
    let (up, degraded, failed) = phases;
    format!(
        "supervisor 稳态 窗口={}s 节拍={}ms 运行={}s 计划={jobs} 活={alive} 待启={due} 模块 up={up} degraded={degraded} failed={failed} 最慢一拍={}us",
        window.as_secs(),
        beat.as_millis(),
        uptime.as_secs(),
        worst.as_micros()
    )
}

/// 窗口计时器：挂在 supervisor 循环里，每拍喂一次耗时，窗口末落一行。
/// `worst` 只记窗口内的最慢一拍（窗口末清零），避免历史尖峰永久污染读数。
pub struct Rr3NoteWin {
    window: Duration,
    beat: Duration,
    last: Instant,
    worst: Duration,
}

impl Rr3NoteWin {
    pub fn rr3_note_new(window: Duration, beat: Duration, at: Instant) -> Self {
        Self {
            window,
            beat,
            last: at,
            worst: Duration::ZERO,
        }
    }

    /// 喂一拍；窗口到期时取一次注册表快照并落摘要行。返回是否落了这一行。
    /// `now` 由调用方给（同一拍的起点），窗口判定不读第二遍时钟；`t0` 是守护启动
    /// 基点，只用于算运行时长。
    pub fn rr3_note_feed(
        &mut self,
        now: Instant,
        elapsed: Duration,
        sizes: (usize, usize, usize),
        shared: &Arc<Mutex<RrdRegistry>>,
        t0: Instant,
    ) -> bool {
        self.worst = self.worst.max(elapsed);
        if self.window.is_zero() || now.saturating_duration_since(self.last) < self.window {
            return false;
        }
        let snap = rr3_lock(shared).rr3_reg_snapshot();
        rr3_log(&rr3_super_note(
            self.window,
            self.beat,
            now.saturating_duration_since(t0),
            sizes,
            rr3_phase_tally(&snap),
            self.worst,
        ));
        self.last = now;
        self.worst = Duration::ZERO;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 摘要行必须一次说清五件事：窗口、三个待处理计数、模块三态、最慢一拍；
    /// 且单位固定（秒 / 微秒），读者不必二次换算。
    #[test]
    fn note_line_shape() {
        let s = rr3_super_note(
            Duration::from_secs(600),
            Duration::from_millis(200),
            Duration::from_secs(8432),
            (4, 3, 1),
            (3, 1, 0),
            Duration::from_micros(187),
        );
        assert!(s.starts_with("supervisor 稳态 "), "行首须可 grep: {s}");
        for needle in [
            "窗口=600s",
            "节拍=200ms",
            "运行=8432s",
            "计划=4",
            "活=3",
            "待启=1",
            "up=3",
            "degraded=1",
            "failed=0",
            "最慢一拍=187us",
        ] {
            assert!(s.contains(needle), "缺 {needle}: {s}");
        }
    }

    /// registered 尚未起跳也必须在场（判活归心跳超时，不归摘要）；三态互斥且
    /// 计数总和 = 在册数——这是"摘要数不对"类问题的唯一判据。
    #[test]
    fn phase_tally_counts() {
        let snap = vec![
            ("a".into(), 1, Rr3Phase::Registered),
            ("b".into(), 2, Rr3Phase::Running),
            ("c".into(), 3, Rr3Phase::Degraded),
            ("d".into(), 4, Rr3Phase::Failed),
        ];
        assert_eq!(rr3_phase_tally(&snap), (2, 1, 1));
        assert_eq!(rr3_phase_tally(&[]), (0, 0, 0));
    }

    /// 窗口边界：窗口内不落、到期落一行、落完重新计时；最慢一拍按窗口清零，
    /// 窗口关闭（0）时永不落。
    #[test]
    fn feed_window_bounds() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
        let t0 = Instant::now();
        let beat = Duration::from_millis(200);
        let mut w = Rr3NoteWin::rr3_note_new(Duration::from_secs(10), beat, t0);
        let feed = |w: &mut Rr3NoteWin, at: Duration, ms: u64| {
            w.rr3_note_feed(t0 + at, Duration::from_millis(ms), (1, 1, 0), &shared, t0)
        };
        assert!(!feed(&mut w, Duration::from_secs(9), 5), "窗口内静默");
        assert!(feed(&mut w, Duration::from_secs(10), 7), "到期落一行");
        assert_eq!(w.worst, Duration::ZERO, "落完清零");
        assert!(
            !feed(&mut w, Duration::from_secs(11), 9),
            "同一窗口只许一行"
        );
        assert!(feed(&mut w, Duration::from_secs(21), 9), "下一窗口再落");
        let mut off = Rr3NoteWin::rr3_note_new(Duration::ZERO, beat, t0);
        assert!(
            !off.rr3_note_feed(
                t0 + Duration::from_secs(60),
                Duration::ZERO,
                (0, 0, 0),
                &shared,
                t0
            ),
            "窗口 0 = 关闭"
        );
    }
}

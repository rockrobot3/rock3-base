// SPDX-License-Identifier: Apache-2.0
//! supervisor 周期摘要（批705，批702 日志两段纪律的第二段）。
//!
//! 稳态下 supervisor 只会打状态变化行（spawn / 收尸 / 停止重启）；一旦现场卡住，
//! 读日志的人无法回答"它还在转吗、现在欠着什么"。本文件只做一件事：每窗口末打
//! 一行快照——计划 / 存活 / 待启 + 模块三态计数 + 窗口内最慢一拍；窗口由
//! `crate::period` 单点提供（env `RR3_NOTE_MS`，0 = 关闭，供取证时收紧）。
//!
//! 边界：节拍与收件归 supervisor.rs（机制），窗口与文案归本文件（策略）；摘要行
//! **绝不**逐拍打——稳态无输出是特性，不是缺陷。注册表快照只在窗口末取一次，锁
//! 不进热路径。窗口判定在每拍末做，故节拍大于窗口时按节拍推进（安静档 1h 节拍
//! 下等不到第一行；生产节拍 200ms，10min 窗口精度远高于此）。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::period::Rr3Win;
use crate::registry::{Rr3Phase, RrdRegistry};
use crate::{rr3_lock, rr3_log};

/// 注册表三态计数：`up` = registered + running（尚未收到心跳的 registered 仍算在场，
/// 判活归心跳超时那条路），`degraded` / `failed` 各自点名。纯函数，供摘要与测试共用。
///
/// 写法（批1208）：三态互斥且总和 = 在册数，所以只数两条、第三条用减——比
/// "循环里 match 累加三个计数器"少一层分支（圈复杂度 5→1）。这里的"事件"本来就是
/// 三个可数谓词，声明式表达比命令式更贴事实，也把判定点从本函数拿掉。
pub fn rr3_phase_tally(snap: &[(String, u64, Rr3Phase)]) -> (usize, usize, usize) {
    let up = snap
        .iter()
        .filter(|(_, _, p)| matches!(p, Rr3Phase::Registered | Rr3Phase::Running))
        .count();
    let failed = snap
        .iter()
        .filter(|(_, _, p)| matches!(p, Rr3Phase::Failed))
        .count();
    let degraded = snap.len() - up - failed;
    (up, degraded, failed)
}

/// 非 up 模块点名（批1208）：`degraded` / `failed` 时把**名字**带进摘要行。
///
/// 摘要此前只给计数——"降级了几个"看得见，"是哪几个"还得连总线问 `rr3-ctl health`；
/// 而 rrd 卡住时总线常常正是不可用那条路，日志于是成了唯一通道。稳态写"无"而不是
/// 省略（与本行 `低电=无` 同一口径：读者要能区分"没有"与"没印"）。
pub fn rr3_phase_offs(snap: &[(String, u64, Rr3Phase)]) -> String {
    let mut names: Vec<String> = snap
        .iter()
        .filter_map(|(name, _, phase)| match phase {
            Rr3Phase::Degraded => Some(format!("{name}(degraded)")),
            Rr3Phase::Failed => Some(format!("{name}(failed)")),
            Rr3Phase::Registered | Rr3Phase::Running => None,
        })
        .collect();
    names.sort();
    if names.is_empty() {
        return " 非up=无".to_string();
    }
    format!(" 非up={}", names.join(","))
}

/// 摘要行（纯格式化）：一行里给出"跑了多久、欠什么、有几个、低电段多久、刚才最慢多久"。
/// `uptime` 是守护启动至今（区分"刚重启"与"稳定数小时"），`worst` 只含本窗口；
/// `beat` 是扫尸节拍——它同时是每拍耗时的基线（稳态下一拍≈节拍），不印出来，
/// "最慢一拍=200000us"就无从判断是闲等还是真卡。`lp_age_ms` 是低电旗已置位
/// 毫秒数：spawn 全被拒时，这一格是"卡在低电段"与"另有原因"的分界线。
pub fn rr3_super_note(
    window: Duration,
    beat: Duration,
    uptime: Duration,
    sizes: (usize, usize, usize),
    phases: (usize, usize, usize),
    worst: Duration,
    lp_age_ms: Option<u64>,
) -> String {
    let (jobs, alive, due) = sizes;
    let (up, degraded, failed) = phases;
    // 低电段：未置位写"无"（不是省略——读者要能区分"没卡"与"没印"）；置位时给
    // 已置位秒数，这是"spawn 全被拒且迟迟不恢复"时唯一能自证的时长事实。
    // `map_or` 与 match 同义（批1208 顺手收掉两个判定点，给同批的点名面腾预算）。
    let lp = lp_age_ms.map_or_else(
        || "低电=无".to_string(),
        |ms| format!("低电=置位{}s", ms / 1000),
    );
    format!(
        "supervisor 稳态 窗口={}s 节拍={}ms 运行={}s 计划={jobs} 活={alive} 待启={due} 模块 up={up} degraded={degraded} failed={failed} {lp} 最慢一拍={}us",
        window.as_secs(),
        beat.as_millis(),
        uptime.as_secs(),
        worst.as_micros()
    )
}

/// 窗口计时器：挂在 supervisor 循环里，每拍喂一次耗时，窗口末落一行。
/// `worst` 只记窗口内的最慢一拍（窗口末清零），避免历史尖峰永久污染读数。
pub struct Rr3NoteWin {
    win: Rr3Win,
    beat: Duration,
    worst: Duration,
}

impl Rr3NoteWin {
    pub fn rr3_note_new(window: Duration, beat: Duration, at: Instant) -> Self {
        Self {
            win: Rr3Win::rr3_win_new(window, at),
            beat,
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
        if !self.win.rr3_win_due(now) {
            return false;
        }
        // 快照与低电旗时龄同一把锁取：分两问会在两次之间出现"快照说待启 1、
        // 旗说已解除"的错位摘录，摘要行宁可少一个数也不能自相矛盾。
        let (snap, lp) = {
            let g = rr3_lock(shared);
            let lp = g.rr3_reg_lp_age_ms(crate::daemon::rr3_now_ms(t0));
            (g.rr3_reg_snapshot(), lp)
        };
        rr3_log(&format!(
            "{}{}",
            rr3_super_note(
                self.win.rr3_win_span(),
                self.beat,
                now.saturating_duration_since(t0),
                sizes,
                rr3_phase_tally(&snap),
                self.worst,
                lp,
            ),
            rr3_phase_offs(&snap)
        ));
        self.worst = Duration::ZERO;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 摘要行必须一次说清六件事：窗口、三个待处理计数、模块三态、低电段、最慢
    /// 一拍；且单位固定（秒 / 微秒），读者不必二次换算。低电段两种形状都要出现
    /// （未置位写"无"、置位写秒数——"没印"不能冒充"没卡"）。
    #[test]
    fn note_line_shape() {
        let s = rr3_super_note(
            Duration::from_secs(600),
            Duration::from_millis(200),
            Duration::from_secs(8432),
            (4, 3, 1),
            (3, 1, 0),
            Duration::from_micros(187),
            None,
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
            "低电=无",
            "最慢一拍=187us",
        ] {
            assert!(s.contains(needle), "缺 {needle}: {s}");
        }
        let held = rr3_super_note(
            Duration::from_secs(600),
            Duration::from_millis(200),
            Duration::from_secs(8432),
            (4, 0, 4),
            (0, 0, 0),
            Duration::from_micros(187),
            Some(642_000),
        );
        assert!(
            held.contains("低电=置位642s"),
            "置位时长必须按秒落行（卡住时唯一能自证的时长事实）: {held}"
        );
    }

    /// 非 up 点名（批1208）：只列 degraded/failed、按名字排序、带前导空格；稳态写
    /// "无"而不是省略——与本行 `低电=无` 同口径，读者要能区分"没有"与"没印"。
    #[test]
    fn phase_offs_names() {
        let snap = vec![
            ("rr3-b".to_string(), 2, Rr3Phase::Degraded),
            ("rr3-a".to_string(), 1, Rr3Phase::Running),
            ("rr3-c".to_string(), 3, Rr3Phase::Failed),
        ];
        assert_eq!(
            rr3_phase_offs(&snap),
            " 非up=rr3-b(degraded),rr3-c(failed)",
            "点名须按名字排序且带状态"
        );
        assert_eq!(rr3_phase_offs(&[]), " 非up=无", "空注册表写无，不省略字段");
        let up_only = vec![("rr3-a".to_string(), 1, Rr3Phase::Registered)];
        assert_eq!(rr3_phase_offs(&up_only), " 非up=无", "稳态写无");
    }

    /// 三态计数与点名的分工（批1208）：计数答"几个"、点名答"哪几个"，两者由同一份
    /// 快照得出，必须互相自洽（点名的条数 = degraded + failed）。
    #[test]
    fn offs_matches_tally() {
        let snap = vec![
            ("rr3-b".to_string(), 2, Rr3Phase::Degraded),
            ("rr3-a".to_string(), 1, Rr3Phase::Running),
            ("rr3-c".to_string(), 3, Rr3Phase::Failed),
            ("rr3-d".to_string(), 4, Rr3Phase::Failed),
        ];
        let (_, degraded, failed) = rr3_phase_tally(&snap);
        let named = rr3_phase_offs(&snap).matches('(').count();
        assert_eq!(named, degraded + failed, "点名的条数与三态计数不一致");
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
        // 低电段端到端（批861）：旗置位后窗口末那一行必须带"低电=置位"——
        // 这是"spawn 全被拒且迟迟不恢复"时唯一能自证时长的出口。
        assert!(rr3_lock(&shared).rr3_reg_lp_raise(0), "首次置位是上升沿");
        assert!(feed(&mut w, Duration::from_secs(32), 3), "置位段照常落行");
        assert!(
            !crate::rr3_log_query("低电=置位", 1).is_empty(),
            "置位段的摘要行必须自证时长"
        );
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

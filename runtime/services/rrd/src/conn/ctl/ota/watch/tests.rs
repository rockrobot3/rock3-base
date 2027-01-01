// SPDX-License-Identifier: Apache-2.0
//! 周期检查调度纯函数单测：退避封顶/抖动范围/零抖动定格。

use super::*;

fn cfg(period_s: u64, jitter_s: u64) -> Rr3WatchCfg {
    Rr3WatchCfg {
        index_url: "https://example.test/rr3-index-stable.txt".into(),
        channel: "stable".into(),
        period_s,
        jitter_s,
        download: false,
        stage_dir: String::new(),
    }
}

#[test]
fn sleep_backoff_and_jitter_bounds() {
    let c = cfg(RR3_WATCH_PERIOD_S, RR3_WATCH_JITTER_S);
    let ok = rr3_watch_sleep(&c, 0);
    assert!(
        (RR3_WATCH_PERIOD_S - RR3_WATCH_JITTER_S..=RR3_WATCH_PERIOD_S + RR3_WATCH_JITTER_S)
            .contains(&ok),
        "成功拍应在周期 ±抖动内: {ok}"
    );
    let fail1 = rr3_watch_sleep(&c, 1);
    assert!((225..=375).contains(&fail1), "首败退避 300s ±25%: {fail1}");
    let deep = rr3_watch_sleep(&c, 30);
    assert!(
        (RR3_WATCH_PERIOD_S - RR3_WATCH_JITTER_S..=RR3_WATCH_PERIOD_S + RR3_WATCH_JITTER_S)
            .contains(&deep),
        "深败封顶在周期±抖动: {deep}"
    );
    let flat = cfg(600, 0);
    assert_eq!(rr3_watch_sleep(&flat, 0), 600, "零抖动应精确基准");
    assert_eq!(rr3_watch_sleep(&flat, 5), 600, "封顶=周期");
}

#[test]
fn note_counts_and_json() {
    let (c1, e1) = {
        let mut s = crate::rr3_lock(&WATCH);
        s.checks = 0;
        s.errors = 0;
        s.staged = 0;
        s.last_action.clear();
        s.last_error.clear();
        s.last_stage.clear();
        (s.checks, s.errors)
    };
    assert_eq!((c1, e1), (0, 0));
    rr3_watch_note("up-to-date", "ok", false);
    let v = rr3_watch_json();
    assert_eq!(v["checks"], 1);
    assert_eq!(v["errors"], 0);
    assert_eq!(v["last_action"], "up-to-date");
    assert_eq!(v["last_error"], "");
    rr3_watch_note("error", "DNS 失败", true);
    let v = rr3_watch_json();
    assert_eq!(v["checks"], 2);
    assert_eq!(v["errors"], 1);
    assert_eq!(v["last_error"], "DNS 失败");

    assert_eq!(rr3_watch_mode("download"), Some(true));
    assert_eq!(rr3_watch_mode("apply"), None);
    assert_eq!(rr3_watch_mode("unknown"), None);
    let ok = Rr3OtaRes::Ok(serde_json::json!({"action": "update-available"}));
    let bad = Rr3OtaRes::Err((crate::conn::Rr3StatusCode::Permission, "x".into()));
    let none = Rr3OtaRes::Ok(serde_json::json!({"action": "up-to-date"}));
    assert!(rr3_watch_avail(&ok));
    assert!(!rr3_watch_avail(&bad));
    assert!(!rr3_watch_avail(&none));
    assert_eq!(rr3_watch_stage_log(Ok("staged 0.0.9".into()), 0), 0);
    let v = rr3_watch_json();
    assert_eq!(v["staged"], 1);
    assert_eq!(v["last_stage"], "staged 0.0.9");
    assert_eq!(rr3_watch_stage_log(Err("boom".into()), 0), 1);
    let v = rr3_watch_json();
    assert_eq!(v["errors"], 2);
    assert!(v["last_stage"].as_str().unwrap_or("").contains("boom"));
}

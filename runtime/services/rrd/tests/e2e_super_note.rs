// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! supervisor 稳态摘要行的线上级证据（批705）：`RR3_SUPER_NOTE_MS` 窗口 + 小节拍
//! 必须真的把这一行打出来，并带上计划/存活/待启、模块三态与最慢一拍。
//!
//! 单测（`supervisor/note.rs`）只覆盖格式化与窗口判定；"读 env → 每拍喂耗时 →
//! 窗口末取快照落日志"这段接线只有线级用例能证——断线时症状正是本行永不出现，
//! 而那与"稳态无输出"在日志上无法区分。空装配单起法：零 boot 模块，几个计数全为 0，
//! 形状断言不受夹具干扰。

mod support;

use support::*;

#[test]
fn super_note_line() {
    let mut rrd = RrdTest::rr3_start_env_tick("note", E2E_TICK_MS, &[("RR3_NOTE_MS", "1000")]);
    let line = rrd.rr3_wait_log("supervisor 稳态");
    for needle in [
        "窗口=1s",
        "节拍=20ms",
        "计划=0",
        "活=0",
        "待启=0",
        "模块 up=0",
        "最慢一拍=",
    ] {
        assert!(line.contains(needle), "摘要行缺 {needle}: {line}");
    }
    // watchdog 同一窗口口径（批715）：判死线程停摆时没有任何周期证据，
    // 这一行是"还在扫"的唯一回答——接线断了必须在这一条上红。
    let wd = rrd.rr3_wait_log("watchdog 稳态");
    for needle in ["窗口=1s", "节拍=20ms", "扫描=", "判死=0", "最慢扫描="] {
        assert!(wd.contains(needle), "watchdog 摘要缺 {needle}: {wd}");
    }
}

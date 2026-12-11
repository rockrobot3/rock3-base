// SPDX-License-Identifier: Apache-2.0
//! 常驻类角色（批904 自 `sim_peer` 拆出）：`resident` 逐拍喂狗、
//! `go_silent` 一颗心跳后彻底静默、`silent_then_beat` 过期后连喂五次。
//! 收帧/喂狗原语在父册，本册只编排角色行为。

use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::{rr3_beat, rr3_beat_verdict};

/// `silent_then_beat` 的先静默时长：必须**显著大于**到期上界
/// （`watchdog_ms 500 + tick 20` = 520ms）。取 700ms 留 180ms 余量，而真正让判据
/// 不靠运气的是这条算式：本支在第 700/850/1000/1150/1300ms 各喂一次，
/// **只有最后一次的结果进判据**（见 W4），到那一刻已静默 ≥780ms，
/// watchdog 只要跑过任何一拍就必然已判死。
const SILENT_BEFORE_REVIVE: Duration = Duration::from_millis(700);
/// 复活尝试的喂狗间隔
const REVIVE_BEAT_GAP_MS: u64 = 150;
/// go_silent：喂一颗心跳后彻底静默（不读帧、不喂狗），直到被杀。
pub(super) fn rr3_peer_silent(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    rr3_beat(stream, task, 10)?;
    println!("sim-peer: 静默中（已喂 1 次）");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// silent_then_beat：静默到必然已过期，再连续喂 5 次并逐次打接受/被拒。
pub(super) fn rr3_peer_revive(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    rr3_beat(stream, task, 10)?;
    println!("sim-peer: 静默中（已喂 1 次）");
    std::thread::sleep(SILENT_BEFORE_REVIVE);
    rr3_beat_five(stream, task)?;
    println!("sim-peer: 已试喂 5 次");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// 连续喂 5 次并逐次打接受/被拒（观察"被拒之后是什么样"）。
fn rr3_beat_five(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    for n in 1..=5u64 {
        let accepted = rr3_beat_verdict(stream, task, 20 + n)?;
        println!(
            "sim-peer: 喂狗 #{n} {}",
            if accepted { "接受" } else { "被拒" }
        );
        std::thread::sleep(Duration::from_millis(REVIVE_BEAT_GAP_MS));
    }
    Ok(())
}

/// 常驻：按 manifest 的 heartbeat_ms 一直喂狗，直到被杀。
/// 里程碑只打一行（第 3 次），见约定 3。
pub(super) fn rr3_resident(
    stream: &mut UnixStream,
    task: u64,
    heartbeat_ms: u64,
) -> Result<(), String> {
    let mut id = 10u64;
    for beat in 1..=3u32 {
        rr3_beat(stream, task, id)?;
        if beat == 3 {
            println!("sim-peer: 连喂 {beat} 次均被接受");
        }
        id += 1;
        std::thread::sleep(Duration::from_millis(heartbeat_ms));
    }
    loop {
        rr3_beat(stream, task, id)?;
        id += 1;
        std::thread::sleep(Duration::from_millis(heartbeat_ms));
    }
}

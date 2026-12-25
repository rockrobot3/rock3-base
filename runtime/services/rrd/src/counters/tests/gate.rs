// SPDX-License-Identifier: Apache-2.0
//! counters 合并写闸门单测：窗口节流、拍数兜底、在飞位与回执记账。
//!
//! 拆分动因：`tests.rs` 加本批在飞脏账用例后触 400 行管理档；闸门语义自成一簇，
//! 纯移位到本文件（判据与断言不变，只补 mark_inflight 以贴合真实投递—回执序）。

use super::super::*;
use super::tmpdir;

/// R26 裁定判据（逐字）：1s 心跳拍 1000 拍、窗口 M=10s → 落盘次数
/// ≤ ceil(1000×间隔/M)+1 = 101（首拍即刷是那个 +1）。合并写的量化收益
/// 就钉在这条上：1000 → 100 次 fsync 整文件写。
#[test]
fn gate_heartbeats() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 64);
    let mut flushes = 0;
    for beat in 0..1000u64 {
        if g.rr3_on_change(beat * 1000) {
            flushes += 1;
            g.rr3_mark_inflight();
            g.rr3_on_flushed(beat * 1000);
        }
    }
    assert_eq!(flushes, 100, "10s 窗口 1000s 跨度应恰 100 次");
    assert!(
        flushes <= (1000 * 1000 + 10_000 - 1) / 10_000 + 1,
        "裁定判据上界 ceil(1000×间隔/M)+1"
    );
}

/// N 拍兜底：10ms 高频拍下 M 窗口（10s）拦不住，pending 攒到 64 强制透一次
/// （首拍 + 每 64 拍一次 = ceil 语义；兜底路径与窗口路径独立成立）。
#[test]
fn gate_floor_burst() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 64);
    let mut flushes = 0;
    for beat in 0..1000u64 {
        if g.rr3_on_change(beat * 10) {
            flushes += 1;
            g.rr3_mark_inflight();
            g.rr3_on_flushed(beat * 10);
        }
    }
    // 首拍（last=None）+ 此后每攒满 64 拍一次：(1000-1)/64 = 15 段 → 共 16
    assert_eq!(flushes, 16, "64 拍兜底应把 10ms 拍 × 1000 压到 16 次");
}

/// 落盘失败不记账：窗口判据下一拍仍成立（自然重试），成功才推进 last_flush
#[test]
fn gate_fail_next_beat() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 64);
    assert!(g.rr3_on_change(0), "首拍必刷");
    // 模拟 store 失败：不调 rr3_on_flushed → 下一拍仍在窗口内也照刷
    assert!(g.rr3_on_change(100), "失败后下一拍重试");
    g.rr3_on_flushed(100); // 这次成功
    assert!(
        !g.rr3_on_change(10_099),
        "窗口内不刷（last=100，窗口到 10_100）"
    );
    assert!(g.rr3_on_change(10_100), "窗口到照刷");
    g.rr3_on_flushed(10_100);
    assert!(!g.rr3_on_change(20_099), "第二个窗口内不刷");
    assert!(g.rr3_on_change(20_100), "第二个窗口到照刷");
}

/// 并发落盘（心跳闸门与 SIGTERM flush 同形）：固定 tmp 名的原子写序必须有
/// 单写者互斥，否则 create/truncate/rename 交错会留下半截 JSON（下次 boot 空账）。
#[cfg(unix)]
#[test]
fn concurrent_file() {
    let dir = tmpdir("conc");
    let path = dir.join("counters.json");
    let mut hs = Vec::new();
    for i in 0..8u64 {
        let p = path.clone();
        hs.push(std::thread::spawn(move || {
            for n in 0..20u64 {
                let mut t = BTreeMap::new();
                t.insert(format!("k{i}"), n);
                rr3_counters_store(&p, &t).expect("并发写应成功");
            }
        }));
    }
    for h in hs {
        h.join().expect("写线程不应 panic");
    }
    let (t, note) = rr3_counters_load(&path);
    assert!(note.is_none(), "落盘必须是可解析的完整 JSON: {note:?}");
    assert_eq!(t.len(), 1, "整表覆盖，最后写胜出: {t:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 在飞位（续轮十三）：投递与回执之间不排新的一轮——否则落盘期间到达的
/// 每一拍都会再触发一次 fsync，R26 的窗口节流被打回逐拍写。
#[test]
fn gate_until_receipt() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 64);
    assert!(g.rr3_on_change(0), "首拍该排一轮");
    g.rr3_mark_inflight();
    assert!(!g.rr3_on_change(1), "在飞未回执时不排新的一轮");
    assert!(!g.rr3_on_change(10_000), "窗口到点也由在飞的一轮覆盖");
    g.rr3_on_flushed(10_000);
    assert!(g.rr3_on_change(20_000), "回执后窗口已过，下一拍照排");
}

/// 失败回执：清在飞位但不推进窗口——下一拍立即重试，不白等一个窗口
#[test]
fn gate_fail_window() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 64);
    assert!(g.rr3_on_change(0));
    g.rr3_mark_inflight();
    g.rr3_on_failed();
    assert!(g.rr3_on_change(50), "失败后下一拍立即重试");
}

/// 在飞期间到达的变化不得随本轮回执被清零（快照取于轮首、fsync 在轮内，
/// 期间的新变化不在盘上）：保留计数让兜底拍数照常到点，不靠"再来一笔"才落盘。
#[test]
fn gate_inflight_dirty() {
    let mut g = Rr3CountersGate::rr3_new(10_000, 2);
    assert!(g.rr3_on_change(0), "首拍该排一轮");
    g.rr3_mark_inflight();
    assert!(!g.rr3_on_change(5), "在飞期间只记账不排新轮");
    g.rr3_on_flushed(10);
    assert!(
        g.rr3_on_change(20),
        "在飞期间那笔仍计待落盘：攒够兜底拍数即排下一轮"
    );
}

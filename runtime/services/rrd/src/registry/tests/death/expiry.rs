// SPDX-License-Identifier: Apache-2.0
//! 过期路径：到期扇出、边界包含、连接静默与不重启语义。

use super::super::*;

/// 到期后连接句柄被丢掉：之后 fanout 不再往死连接塞
#[test]
fn expired_fanout() {
    let mut r = RrdRegistry::new(1000);
    let (txa, rxa) = chan();
    let (txb, _rxb) = chan();
    r.rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), txa, 0)
        .unwrap();
    let b = r
        .rr3_reg_add(&facts("rr3-simb", 100, 300, "always"), txb, 0)
        .unwrap();
    r.rr3_reg_expire(400);
    assert_eq!(r.rr3_reg_fanout(frame_to(b), 0), 1, "只剩 sima 活着");
    assert!(rxa.try_recv().is_ok());
}

/// 判死边界（2026-11-27 批102）：`elapsed == watchdog` **即判死**（`>=` 口径），
/// `elapsed == watchdog - 1` 必须放行。把"≥ 还是 >"钉在用例上，而不是靠读代码——
/// 这一毫秒的差别决定"准点扫到"与"多等一拍"两种运维现象。
#[test]
fn expire_boundary_inclusive() {
    let mut r = RrdRegistry::new(1000);
    let (txa, _rxa) = chan();
    r.rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), txa, 0)
        .unwrap();
    assert!(r.rr3_reg_expire(499).is_empty(), "watchdog-1 必须放行");
    let e = r.rr3_reg_expire(500);
    assert_eq!(e.len(), 1, "恰等于 watchdog 即判死（>= 口径）");
    assert_eq!((e[0].elapsed_ms, e[0].watchdog_ms), (500, 500));
}

/// 到期那一路也记账，且**只记一次**：判死后 conn 再收尾不得双计（ledger R-A4 的收口）
#[test]
fn expiry_conn_silent() {
    let mut r = RrdRegistry::new(1000);
    let t = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 0)
        .unwrap();
    let _ = r.rr3_reg_beat(t, 100);
    let e = r.rr3_reg_expire(700).remove(0);
    assert_eq!((e.elapsed_ms, e.watchdog_ms), (600, 500));
    assert_eq!(
        e.restart.clone().map(|p| p.attempt),
        Some(1),
        "到期必须给出第 1 次重启计划"
    );
    assert_eq!(
        r.rr3_reg_death_cur("rr3-sima", true, 800),
        Rr3Death::Silent,
        "已判死的条目不得再广播一次终态"
    );
    assert_eq!(e.restart.map(|p| p.delay_ms), Some(1000));
    assert_eq!(r.rr3_reg_crash_streak("rr3-sima"), 1, "双路只记一次账");
}

/// `never` 策略下到期不给计划——`Rr3Expiry.restart` 不是装饰
#[test]
fn expiry_no_restart() {
    let mut r = RrdRegistry::new(1000);
    let t = r
        .rr3_reg_add(&facts("rr3-simb", 100, 500, "never"), chan().0, 0)
        .unwrap();
    let _ = r.rr3_reg_beat(t, 100);
    assert_eq!(r.rr3_reg_expire(700).remove(0).restart, None);
}

/// 挂死型失败同样吃崩溃预算（批633）：到期判死与恢复归零在同一拍、同一行上相遇。
/// 若先归零再判死，连击数会被清 0 后只记 1——watchdog 这一路（挂死的主要死法）
/// 永远到不了 `RR3_RESTART_FAILURE_CAP`，"停止重启"对该路径失效。
/// 每一世都被拉长到远超一个窗口（age ≫ watchdog）再挂死，确保归零条件在旧实现下
/// 必然成立；这是"归零不得抢在判死前"的最强判据。
#[test]
fn hang_counts_budget() {
    let mut r = RrdRegistry::new(1000);
    for i in 0..RR3_RESTART_FAILURE_CAP {
        let at = u64::from(i) * 10_000;
        let t = r
            .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, at)
            .unwrap();
        let _ = r.rr3_reg_beat(t, at + 1); // 唯一一颗心跳后挂死
        let e = r.rr3_reg_expire(at + 501).remove(0);
        assert_eq!(
            r.rr3_reg_crash_streak("rr3-sima"),
            i + 1,
            "第 {} 次挂死必须入连击（挂死不是“活满窗口”）",
            i + 1
        );
        assert!(
            e.restart.is_some(),
            "第 {} 次挂死仍给计划（上限在第 5 次之后）",
            i + 1
        );
    }
    // 第 6 次挂死：连击已满，必须停止重启
    let at = u64::from(RR3_RESTART_FAILURE_CAP) * 10_000;
    let t = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, at)
        .unwrap();
    let _ = r.rr3_reg_beat(t, at + 1);
    let e = r.rr3_reg_expire(at + 501).remove(0);
    assert!(e.restart.is_none(), "达上限后不得再给计划");
    assert_eq!(
        r.rr3_reg_cap_streak("rr3-sima"),
        Some(RR3_RESTART_FAILURE_CAP),
        "5 次挂死必须到上限、停止重启"
    );
}

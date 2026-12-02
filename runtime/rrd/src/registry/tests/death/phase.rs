// SPDX-License-Identifier: Apache-2.0
//! 相位与退场：整体摘除、owned 退出码定性、死亡序唯一、两词相位。

use super::super::*;

/// 移除后既不在快照里也不再是 fanout 目标，task 号也不回收
#[test]
fn removed_entirely() {
    let mut r = RrdRegistry::new(1000);
    let (txa, rxa) = chan();
    let a = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), txa, 0)
        .unwrap();
    assert!(r.rr3_reg_remove("rr3-sima"));
    assert!(!r.rr3_reg_remove("rr3-sima"), "重复移除必须返回 false");
    assert!(!r.rr3_reg_live("rr3-sima"));
    assert_eq!(r.rr3_reg_name_of(a), None);
    assert!(r.rr3_reg_snapshot().is_empty());
    let frame = frame_to(rr_bus::RR3_BROADCAST_DST_TASK);
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), 0),
        0,
        "已移除的连接不得再被投递"
    );
    assert!(rxa.try_recv().is_err(), "死条目还留着句柄就会被塞消息");
}

/// 所有权：owned 的连接断线时 conn 一路什么都不做（等退出码）
#[test]
fn owned_exit_status() {
    let mut r = RrdRegistry::new(1000);
    let f = facts("rr3-sima", 100, 500, "always");
    let t = r.rr3_reg_add(&f, chan().0, 0).unwrap();
    let _ = r.rr3_reg_beat(t, 10);
    r.rr3_reg_own("rr3-sima");
    assert_eq!(
        r.rr3_reg_death("rr3-sima", true, 20),
        Rr3Death::DeferredToExitStatus
    );
    assert_eq!(
        r.rr3_reg_snapshot()[0].2,
        Rr3Phase::Running,
        "deferred 不得改相位"
    );
    assert_eq!(r.rr3_reg_crash_streak("rr3-sima"), 0, "deferred 不得记账");
    // 收尸路接手：相位、句柄、账都在这一次到位
    match r.rr3_reg_child_exit(&f, false, 25) {
        Rr3ChildExit::Crashed {
            src_task,
            clean_exit,
            plan,
        } => {
            assert_eq!(src_task, t);
            assert!(!clean_exit);
            assert_eq!(plan.map(|p| p.attempt), Some(1));
        }
        other => panic!("退出码那一路必须给出 Crashed，实际 {other:?}"),
    }
    assert_eq!(r.rr3_reg_snapshot()[0].2, Rr3Phase::Failed);
    assert!(!r.rr3_reg_is_owned("rr3-sima"), "收过尸必须撤下所有权标记");
    // 撤标之后，同名新实例的 EOF 回到 conn 那一路（否则第二次崩溃会永远等一个不再来的退出码）
    let _t2 = r.rr3_reg_add(&f, chan().0, 30).unwrap();
    assert!(matches!(
        r.rr3_reg_death("rr3-sima", false, 40),
        Rr3Death::Broadcast { .. }
    ));
}

/// 两种到达次序都不许双计：到期先判死 vs conn 先 deferred
#[test]
fn death_order_once() {
    let f = || facts("rr3-sima", 100, 500, "always");
    // (a) watchdog 先判死并记账，收尸后到 → 收尸必须是 Silent（R-A4 的封印就在这半条）
    let mut a = RrdRegistry::new(1000);
    let ta = a.rr3_reg_add(&f(), chan().0, 0).unwrap();
    let _ = a.rr3_reg_beat(ta, 10);
    a.rr3_reg_own("rr3-sima");
    assert_eq!(
        a.rr3_reg_expire(600).remove(0).restart.map(|p| p.attempt),
        Some(1)
    );
    assert!(
        matches!(a.rr3_reg_child_exit(&f(), false, 610), Rr3ChildExit::Silent),
        "已判死的条目被收尸不得再记一次、也不得再广播一次"
    );
    assert_eq!(a.rr3_reg_crash_streak("rr3-sima"), 1);
    // (b) conn 先 deferred（什么都不做），收尸后到 → 只有收尸记一次
    let mut b = RrdRegistry::new(1000);
    let tb = b.rr3_reg_add(&f(), chan().0, 0).unwrap();
    let _ = b.rr3_reg_beat(tb, 10);
    b.rr3_reg_own("rr3-sima");
    assert_eq!(
        b.rr3_reg_death("rr3-sima", true, 20),
        Rr3Death::DeferredToExitStatus
    );
    assert_eq!(
        b.rr3_reg_crash_streak("rr3-sima"),
        0,
        "deferred 一路不许先记账"
    );
    assert!(matches!(
        b.rr3_reg_child_exit(&f(), false, 25),
        Rr3ChildExit::Crashed { .. }
    ));
    assert_eq!(b.rr3_reg_crash_streak("rr3-sima"), 1);
}

/// 从未注册的子进程：没有条目可广播，但账必须记（否则坏 entry 能把机器转着圈地重起）
#[test]
fn child_reg_name_cap() {
    let mut r = RrdRegistry::new(1000);
    let f = facts("rr3-sima", 100, 500, "always");
    for i in 0..RR3_RESTART_FAILURE_CAP {
        match r.rr3_reg_child_exit(&f, false, i as u64 * 10) {
            Rr3ChildExit::EarlyExit { plan } => {
                assert_eq!(plan.map(|p| p.attempt), Some(i + 1))
            }
            other => panic!("第 {} 次应为 EarlyExit，实际 {other:?}", i + 1),
        }
        assert_eq!(r.rr3_reg_snapshot().len(), 0, "没注册过就不许凭空造条目");
    }
    assert!(matches!(
        r.rr3_reg_child_exit(&f, false, 999),
        Rr3ChildExit::EarlyExit { plan: None }
    ));
    assert!(r.rr3_reg_hit_cap("rr3-sima"));
}

/// 死因→phase 的映射只有这一处（conn 与 supervisor 共用）
#[test]
fn phase_exit_two_words() {
    assert_eq!(rr3_phase_for_exit(true), "unregistered");
    assert_eq!(rr3_phase_for_exit(false), "failed");
}

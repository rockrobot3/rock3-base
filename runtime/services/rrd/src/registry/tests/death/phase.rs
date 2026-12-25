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
        r.rr3_reg_death_cur("rr3-sima", true, 20),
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
        r.rr3_reg_death_cur("rr3-sima", false, 40),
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
        b.rr3_reg_death_cur("rr3-sima", true, 20),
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
    assert_eq!(
        r.rr3_reg_cap_streak("rr3-sima"),
        Some(RR3_RESTART_FAILURE_CAP),
        "连跑满 5 次后必须可读为达上限"
    );
}

/// 死因→phase 的映射只有这一处（conn 与 supervisor 共用）
#[test]
fn phase_exit_two_words() {
    assert_eq!(rr3_phase_for_exit(true), "unregistered");
    assert_eq!(rr3_phase_for_exit(false), "failed");
}

/// 身份面（批616）：死亡记账跟实例走，不跟名字走。旧连接的 EOF 晚于换代注册到达时，
/// 只按名字记账会把新实例判死并广播——这里钉住 task 不符一律 `Silent`。
#[test]
fn death_stale_task_silent() {
    let mut r = RrdRegistry::new(1000);
    let f = facts("rr3-sima", 100, 500, "always");
    let t1 = r.rr3_reg_add(&f, chan().0, 0).unwrap();
    // watchdog 先判死：旧实例的终态与预算在这一拍结清
    let exp = r.rr3_reg_expire(600);
    assert_eq!(exp.len(), 1, "旧实例必须恰判死一次");
    assert_eq!(exp[0].restart.as_ref().map(|p| p.attempt), Some(1));
    // 同身份新实例接替（Failed 条目允许重注册）
    let t2 = r.rr3_reg_add(&f, chan().0, 700).unwrap();
    assert_ne!(t1, t2, "换代必须分配新 task");
    let streak = r.rr3_reg_crash_streak("rr3-sima");
    // 旧连接的 EOF 晚到：不得动新实例的相位/句柄/预算
    assert_eq!(
        r.rr3_reg_death("rr3-sima", t1, false, 800),
        Rr3Death::Silent,
        "换代后的旧连接不得再记账"
    );
    assert_eq!(
        r.rr3_reg_snapshot()[0].2,
        Rr3Phase::Registered,
        "新实例相位不得被旧连接的 EOF 改写"
    );
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        streak,
        "旧连接的 EOF 不得二次记账"
    );
    // 新实例自己的 EOF 照常记账
    assert!(matches!(
        r.rr3_reg_death("rr3-sima", t2, false, 810),
        Rr3Death::Broadcast { .. }
    ));
    assert_eq!(r.rr3_reg_snapshot()[0].2, Rr3Phase::Failed);
}

/// 在途 RPC 登记清理必须覆盖全部死亡路：旧口径只在 EOF 与退场两路清，而 owned
/// 模块（生产全部六模块）的死亡走判死/收尸两路——GC 在线上实际永不触发，死调用
/// 方的登记滞留到 1024 上限才被挤掉。判死与收尸两路都当场清干净。
#[test]
fn rpc_gc_on_death_paths() {
    let mut r = RrdRegistry::new(1000);
    let fa = facts("rr3-sima", 100, 500, "always");
    let fb = facts("rr3-simb", 100, 60000, "never");
    let a = r.rr3_reg_add(&fa, chan().0, 0).unwrap();
    let b = r.rr3_reg_add(&fb, chan().0, 0).unwrap();
    r.rr3_reg_call_bind(a, 7, b);
    let _ = r.rr3_reg_expire(600);
    assert!(!r.rr3_reg_call_take(a, 7, b), "判死必须清在途登记");
    let a2 = r.rr3_reg_add(&fa, chan().0, 700).unwrap();
    r.rr3_reg_call_bind(a2, 8, b);
    assert!(matches!(
        r.rr3_reg_child_exit(&fa, false, 800),
        Rr3ChildExit::Crashed { .. }
    ));
    assert!(!r.rr3_reg_call_take(a2, 8, b), "收尸必须清在途登记");
}

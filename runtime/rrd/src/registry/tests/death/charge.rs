// SPDX-License-Identifier: Apache-2.0
//! 计费路径：连击上限、健康重启上限、重生后预算延续与注销收费。

use super::super::*;

/// 真实崩溃循环：每次死亡之间隔着一次重注册（新 task）。今天必然红——
/// `rr3_reg_add` 把 `restarts` 归零，第 6 次仍给得出计划，5 次上限永远撞不到。
#[test]
fn crash_caps_five_inc() {
    let mut r = RrdRegistry::new(1000);
    let f = || facts("rr3-sima", 100, 500, "always");
    let mut delays = Vec::new();
    for i in 0..RR3_RESTART_FAILURE_CAP {
        let t = r.rr3_reg_add(&f(), chan().0, i as u64 * 10).unwrap();
        let p = r
            .rr3_reg_death_cur("rr3-sima", false, i as u64 * 10 + 5)
            .rr3_plan()
            .unwrap_or_else(|| panic!("第 {} 次崩溃应有计划", i + 1));
        assert_eq!(p.attempt, i + 1, "attempt 必须跨重注册连续增长");
        assert_eq!(p.name, "rr3-sima");
        assert_eq!(p.entry, "/usr/bin/rr3-sima");
        delays.push(p.delay_ms);
        assert!(!r.rr3_reg_live("rr3-sima"), "判死后不得算活");
        let _ = t;
    }
    assert_eq!(
        delays,
        vec![1000, 2000, 4000, 8000, 16000],
        "退避必须按表 × base，且序不因重注册被打乱"
    );
    let t = r.rr3_reg_add(&f(), chan().0, 99);
    assert_eq!(
        r.rr3_reg_death_cur("rr3-sima", false, 100).rr3_plan(),
        None,
        "达上限必须停止重启"
    );
    assert!(r.rr3_reg_hit_cap("rr3-sima"));
    assert_eq!(
        r.rr3_reg_cap_streak("rr3-sima"),
        Some(RR3_RESTART_FAILURE_CAP),
        "达上限时一次查询同时回连击数（收尸/到期两路共用）"
    );
    assert_eq!(
        r.rr3_reg_cap_streak("rr3-nobody"),
        None,
        "没配过的名字不得误报达上限"
    );
    assert!(
        !r.rr3_reg_hit_cap("rr3-nobody"),
        "没配过的名字不得误报达上限"
    );
    let _ = t;
}

/// 停止重启文案单点：名字与连击数都在，到期判死与收尸两条路共用同一句。
#[test]
fn cap_note_shape() {
    let s = rr3_cap_note("rr3-sima", RR3_RESTART_FAILURE_CAP);
    assert!(s.starts_with("停止重启 rr3-sima："), "{s}");
    assert!(s.contains("连续崩溃 5 次"), "{s}");
    assert!(s.contains("不再自动拉起"), "{s}");
}

/// 达上限不是"只打一行日志"：health 行必须把崩溃连击与终态一起回显，
/// 外部（ctl/面板/运维脚本）才能把"永久降级"与"正在重启"区分开。
#[test]
fn health_restart_cap() {
    let mut r = RrdRegistry::new(1000);
    let f = || facts("rr3-sima", 100, 500, "always");
    for i in 0..RR3_RESTART_FAILURE_CAP {
        let _t = r.rr3_reg_add(&f(), chan().0, i as u64 * 10).unwrap();
        let _ = r.rr3_reg_death_cur("rr3-sima", false, i as u64 * 10 + 5);
    }
    let rows = r.rr3_reg_health(100);
    let row = rows.iter().find(|x| x.name == "rr3-sima").expect("在册行");
    assert_eq!(row.crash_streak, RR3_RESTART_FAILURE_CAP);
    assert!(row.restart_exhausted, "达上限必须可读为终态");
}

fn charge_first_crash(r: &mut RrdRegistry) {
    assert_eq!(
        r.rr3_reg_death_cur("rr3-sima", false, 10)
            .rr3_plan()
            .map(|p| p.attempt),
        Some(1)
    );
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        1,
        "第 1 世崩过，账上记着 1"
    );
}

fn survive_second_life(r: &mut RrdRegistry, t2: u64) {
    for at in [120u64, 220, 320, 420, 520] {
        // 只有第一颗是升级；后面四颗必须是"只续命"（D-6 的另一半判据）
        let want = if at == 120 {
            Rr3Beat::Promoted
        } else {
            Rr3Beat::Kept
        };
        assert_eq!(r.rr3_reg_beat(t2, at), want, "第 {at}ms 的心跳相位回报不对");
        assert!(r.rr3_reg_expire(at + 1).is_empty(), "喂狗后 1ms 绝不许判死");
        if at < 520 {
            assert_eq!(
                r.rr3_reg_crash_streak("rr3-sima"),
                1,
                "没活满窗口之前不许归零"
            );
        }
    }
    // 注册于 100 + watchdog 500 → 归零时刻是 now_ms >= 600；620 那颗心跳之后第一次扫描到点
    assert!(r.rr3_reg_expire(621).is_empty(), "健康模块不该被扫死");
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        0,
        "第 2 世已活满 521ms ≥ 500ms 窗口"
    );
}

/// 活过一整条窗口 = 上一世的账到此为止（spec"仍在 watchdog 超时内死亡"的正向写法）。
/// 两颗基准不许混：归零看 **registered_at_ms**（这一世活了多久），判死看 **last_beat_ms**
/// （多久没喂狗）。所以本条一直喂狗（永不判死），只在"注册后第 521ms"那一刻等归零。
#[test]
fn surviving_crash_budg() {
    let mut r = RrdRegistry::new(1000);
    let f = || facts("rr3-sima", 100, 500, "always");
    let t = r.rr3_reg_add(&f(), chan().0, 0).unwrap();
    charge_first_crash(&mut r);

    let t2 = r.rr3_reg_add(&f(), chan().0, 100).unwrap();
    assert_ne!(t2, t, "重注册必须换新 task，否则本条测的是同一世");
    survive_second_life(&mut r, t2);
    // 简报冲突（见实施报告）：第 2 世全程喂狗、健康存活，`rr3_reg_add` 对**在册非 Failed**
    // 的同名条目按 Duplicate 拒（这是既有不变量，`duplicate_name_rej` 钉着，不许为
    // 本条让步）。故 t3 那句"第 3 世"必须先让第 2 世退场——最小忠实实现：insert 一行 remove
    // 把条目摘掉，再重注册。判据的语义（归零后第 3 世从 0 重计）不变。
    let _ = r.rr3_reg_remove("rr3-sima");
    let t3 = r.rr3_reg_add(&f(), chan().0, 700).unwrap();
    assert_eq!(
        r.rr3_reg_death_cur("rr3-sima", false, 701)
            .rr3_plan()
            .map(|p| p.attempt),
        Some(1),
        "归零之后第 3 世从零重计（不是从 2 起步 = 4 秒退避）"
    );
    let _ = (t, t2, t3);
}

/// 显式 unregister 之后，子进程退出码不得变成一次崩溃
#[test]
fn unregister_charge() {
    let mut r = RrdRegistry::new(1000);
    let f = facts("rr3-sima", 100, 500, "always");
    let t = r.rr3_reg_add(&f, chan().0, 0).unwrap();
    let _ = r.rr3_reg_beat(t, 10);
    r.rr3_reg_own("rr3-sima");
    assert!(r.rr3_reg_remove("rr3-sima"), "unregister 必须真的摘掉条目");
    assert!(matches!(
        r.rr3_reg_child_exit(&f, true, 20),
        Rr3ChildExit::Silent
    ));
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        0,
        "我让它停的，不是它崩的"
    );
    // 新实例重新登记 → stopped 让位（否则一个名字被 stop 过一次就永远起不来了）
    let t2 = r.rr3_reg_add(&f, chan().0, 30).unwrap();
    let _ = r.rr3_reg_beat(t2, 40);
    assert!(matches!(
        r.rr3_reg_death_cur("rr3-sima", false, 50),
        Rr3Death::Broadcast { plan: Some(_) }
    ));
}

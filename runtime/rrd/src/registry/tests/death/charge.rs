// SPDX-License-Identifier: Apache-2.0
//! 计费路径：连击上限、健康重启上限、重生后预算延续与注销收费。

use super::super::*;

/// 真实崩溃循环：每次死亡之间隔着一次重注册（新 task）。钉住两件事：`crash_streak`
/// 是**表级**账（不随重注册归零，D-1），所以 attempt 跨换代连续增长；第 5 次之后
/// `rr3_charge` 不再给计划（先判后加，streak 也不增长）。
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
    // 批677：归零的凭据是"窗口之后的一颗心跳"，不是扫描时刻——520 那颗只证明活了
    // 420ms（< 500ms），601 扫描虽 age=501 ≥ 500 也不许清账。
    assert!(r.rr3_reg_expire(601).is_empty(), "健康模块不该被扫死");
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        1,
        "窗口之后还没有心跳，账不许清（批677）"
    );
    // 注册于 100 + watchdog 500 → 620 那颗心跳（活着 520ms）才是窗口凭据；621 扫描归零。
    assert_eq!(r.rr3_reg_beat(t2, 620), Rr3Beat::Kept);
    assert!(r.rr3_reg_expire(621).is_empty(), "健康模块不该被扫死");
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        0,
        "第 2 世的心跳已证明活满 520ms ≥ 500ms 窗口"
    );
}

/// 活过一整条窗口 = 上一世的账到此为止（spec"仍在 watchdog 超时内死亡"的正向写法）。
/// 两颗基准不许混：归零的窗口看 **registered_at_ms**（这一世活了多久），凭据看
/// **last_beat_ms**（窗口之后还在喂狗），判死看 **last_beat_ms**。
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

/// 挂死循环的账不得被"扫描时刻活满窗口"清掉（批677，CI 实测缝）：第二世注册于
/// 100、只在 150 喂过一颗心跳就挂死。620 扫描时 `age=520 ≥ 500` 但心跳停在 470ms
/// 前——用例要求这一拍**不归零**（旧判据会清账），651 判死时连击从 1 记到 2。
/// 这条缝在 CI 上表现为第三世 spawn 行 `attempt=1`（应为 2），重启预算对挂死路径失效。
#[test]
fn hang_keeps_streak() {
    let mut r = RrdRegistry::new(1000);
    let f = || facts("rr3-sima", 100, 500, "always");
    let _t = r.rr3_reg_add(&f(), chan().0, 0).unwrap();
    charge_first_crash(&mut r);
    let t2 = r.rr3_reg_add(&f(), chan().0, 100).unwrap();
    assert_eq!(r.rr3_reg_beat(t2, 150), Rr3Beat::Promoted);
    assert!(
        r.rr3_reg_expire(620).is_empty(),
        "距心跳 470ms < 500ms，本拍还不到判死线"
    );
    assert_eq!(
        r.rr3_reg_crash_streak("rr3-sima"),
        1,
        "挂死进程不得靠扫描时刻清账（窗口之后没有心跳）"
    );
    let e = r.rr3_reg_expire(651);
    assert_eq!(e.len(), 1, "距心跳 501ms ≥ 500ms，这一拍判死");
    assert_eq!(
        e[0].restart.as_ref().map(|p| p.attempt),
        Some(2),
        "判死记账必须接着上一世：attempt=2"
    );
    assert_eq!(r.rr3_reg_crash_streak("rr3-sima"), 2);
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

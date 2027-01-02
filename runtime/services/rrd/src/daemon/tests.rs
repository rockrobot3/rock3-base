// SPDX-License-Identifier: Apache-2.0
//! daemon 面单测：并发槽、低电点名帧、socket 放行、启动摘要、降级原因与降级广播。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rr_bus::{RR3_BROADCAST_DST_TASK, RR3_TASK_RRD};
use rr_ipc::{rr3_body_split, Rr3PayloadType, Rr3UdsListener};
use serde_json::json;

use super::boot::{rr3_backend_summary, rr3_boot_summary, rr3_degrade_json};
use super::ctl::rr3_socket_acl_grant;
use super::task::{rr3_conn_acquire, Rr3LogGate};
use super::tick::{rr3_fan_degraded, rr3_power_frame};
use crate::manifest::Rr3ManifestFacts;
use crate::registry::{Rr3Beat, RrdRegistry, RR3_FAN_CAP};
use crate::rr3_lock;

/// 并发连接槽（本轮审计）：到上限拒新、释放后可再申请、Drop 归还计数。
#[test]
fn conn_rej_limit_drop() {
    let live = Arc::new(AtomicUsize::new(0));
    let a = rr3_conn_acquire(&live, 2).expect("第 1 条");
    let b = rr3_conn_acquire(&live, 2).expect("第 2 条");
    assert!(rr3_conn_acquire(&live, 2).is_none(), "第 3 条必须拒");
    assert_eq!(live.load(Ordering::Relaxed), 2, "拒绝不得漏计数");
    drop(a);
    assert_eq!(live.load(Ordering::Relaxed), 1);
    let c = rr3_conn_acquire(&live, 2).expect("释放后可再申请");
    drop((b, c));
    assert_eq!(live.load(Ordering::Relaxed), 0);
}

/// 满员拒连日志节流：首条即时、窗口内只计数、窗口到点汇总带被压次数。
/// 拒连退避本身（50ms）不进单测——它是时间行为，由这里的状态机覆盖"不刷屏"。
#[test]
fn refuse_summarizes() {
    let mut g = Rr3LogGate::default();
    let t0 = Instant::now();
    let first = g.rr3_refuse_note(t0, 64, 64).expect("首条必须即时打印");
    assert!(first.contains("在服 64 条"), "首条须带在服数: {first}");
    assert!(
        g.rr3_refuse_note(t0 + Duration::from_millis(1), 64, 64)
            .is_none(),
        "窗口内不得逐条打印"
    );
    assert!(
        g.rr3_refuse_note(t0 + Duration::from_secs(4), 64, 64)
            .is_none(),
        "窗口未到不打印"
    );
    let sum = g
        .rr3_refuse_note(t0 + Duration::from_secs(5), 64, 64)
        .expect("窗口到点必须汇总");
    assert!(sum.contains("另有 2 次"), "汇总须带被压次数: {sum}");
    assert!(sum.contains("距上次打印 5s"), "跨度按真实间隔: {sum}");
    assert!(
        !first.contains("距上次打印"),
        "首条没有上一次可参照: {first}"
    );
    assert!(
        g.rr3_refuse_note(t0 + Duration::from_secs(5), 64, 64)
            .is_none(),
        "汇总后同一时刻的拒连计入新窗口"
    );
    let sum = g
        .rr3_refuse_note(t0 + Duration::from_secs(10), 63, 64)
        .expect("下一窗口到点必须再汇总");
    assert!(sum.contains("在服 63 条"), "汇总须带当前在服数: {sum}");
    assert!(sum.contains("另有 1 次"), "新窗口只数本窗口内: {sum}");
}

/// 风暴中断后隔很久再来一条：汇总的跨度必须说真实间隔，不能写死窗口常量（批635）
/// ——被压的那几次可能发生在几小时前，写"过去 5s"会误导排障（把旧峰值当成当前态）。
#[test]
fn refuse_span_honest() {
    let mut g = Rr3LogGate::default();
    let t0 = Instant::now();
    assert!(g.rr3_refuse_note(t0, 64, 64).is_some());
    for _ in 0..3 {
        assert!(g
            .rr3_refuse_note(t0 + Duration::from_millis(100), 64, 64)
            .is_none());
    }
    let sum = g
        .rr3_refuse_note(t0 + Duration::from_secs(3600), 64, 64)
        .expect("窗口到点汇总");
    assert!(
        sum.contains("距上次打印 3600s"),
        "跨度必须是真实间隔: {sum}"
    );
    assert!(sum.contains("其间另有 3 次"), "{sum}");
}

/// accept 失败日志同窗口节流：首条带原因、窗口内只计数、到点汇总被压次数
/// （持续 EMFILE 时逐次打印会以 5 行/秒写穿同步日志）。
#[test]
fn accept_err_summarizes() {
    let mut g = Rr3LogGate::default();
    let t0 = Instant::now();
    let first = g
        .rr3_accept_err_note(t0, "Too many open files")
        .expect("首条必须即时打印");
    assert!(
        first.contains("Too many open files"),
        "首条须带失败原因: {first}"
    );
    assert!(
        g.rr3_accept_err_note(t0 + Duration::from_secs(1), "Too many open files")
            .is_none(),
        "窗口内不得逐条打印"
    );
    assert!(
        g.rr3_accept_err_note(t0 + Duration::from_secs(4), "Too many open files")
            .is_none(),
        "窗口未到不打印"
    );
    let sum = g
        .rr3_accept_err_note(t0 + Duration::from_secs(5), "Too many open files")
        .expect("窗口到点必须汇总");
    assert!(sum.contains("另有 2 次"), "汇总须带被压次数: {sum}");
    assert!(sum.contains("距上次打印 5s"), "跨度按真实间隔: {sum}");
}

/// 低电兜底点名帧的形状钉死（0.0.2 Q4）：Notification、src=rrd、dst=广播、
/// 体恰四字段（topic/reason/percent/voltage_mv），值从触发事件透传。e2e 的旁观者
/// 接入时首拍已过（兜底在模块注册后一拍内触发，e2e_power.rs 文件头的时序前提），
/// 帧级形状只有这里能钉——e2e 钉日志侧的触发与拦截，两半拼成完整证据链。
/// reason 两值各钉（批N5 件二笔3）：置旗 battery-low / 解除 battery-ok。
#[test]
fn system_shape_pinned() {
    let f = rr3_power_frame("battery-low", 5, 3250);
    assert_eq!(f.header.src_task, RR3_TASK_RRD, "点名是 rrd 自己发的");
    assert_eq!(f.header.dst_task, RR3_BROADCAST_DST_TASK, "全量扇出");
    let (ty, body) = rr3_body_split(&f.payload).expect("前缀合法");
    assert_eq!(ty, Rr3PayloadType::Notification, "点名走通知不是应答");
    let v: serde_json::Value = serde_json::from_slice(&body).expect("体是 JSON");
    assert_eq!(v["topic"], "rr3-runtime/system/power");
    assert_eq!(v["reason"], "battery-low");
    assert_eq!(v["percent"], 5, "透传触发事件的 percent");
    assert_eq!(v["voltage_mv"], 3250, "透传触发事件的 voltage_mv");
    assert_eq!(
        v.as_object().map(|o| o.len()),
        Some(4),
        "体恰四字段，不得私加: {v}"
    );
    // 解除点名同形（批N5 件二笔3）：reason 换词、其余字段同账
    let f = rr3_power_frame("battery-ok", 80, 3900);
    let (_, body) = rr3_body_split(&f.payload).expect("前缀合法");
    let v: serde_json::Value = serde_json::from_slice(&body).expect("体是 JSON");
    assert_eq!(v["reason"], "battery-ok", "解除点名 reason=battery-ok");
    assert_eq!(v["percent"], 80);
    assert_eq!(v["voltage_mv"], 3900);
    assert_eq!(
        v.as_object().map(|o| o.len()),
        Some(4),
        "解除点名同恰四字段"
    );
}

/// socket 放行落位（批F5b R12）：temp 树真 bind 一个 uds → grant → 权限位
/// 0o660 断言。chgrp 面：开发机/CI 无 rockrobot3 组 → 走"组不在位留痕"路径
/// （属主不动），chmod 位仍成立——两环境测试都绿；板上组在位时 chown 生效，
/// 属主组断言归板上 cargo test 面，此处不断言 gid 以免开发机红。
#[test]
fn socket_acl_rw_mode() {
    let dir = std::env::temp_dir().join(format!("rr3-rrd-acl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("acl.sock");
    let _ = std::fs::remove_file(&sock);
    // 独占 bind：与生产同一条入口（B-9），测 acl 的同时顺带复测探测-清-bind 语义
    let listener = Rr3UdsListener::rr3_bind_exclusive(&sock).unwrap();
    rr3_socket_acl_grant(&sock);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o660,
        "chmod 0o660 落位（组在位与否不影响 mode 位）"
    );
    drop(listener);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 启动摘要：后门路径空档/芯片必须显式 `-`（不造假值），规模数字来自装配面。
#[test]
fn boot_marks_counts() {
    let b = rr3_backend_summary("", None, None, None);
    let s = rr3_boot_summary("", "", "--manifest", 3, 1, 2, &b);
    assert!(s.contains("tier=-") && s.contains("chip=-"), "{s}");
    assert!(s.contains("modules=3") && s.contains("预降级=1"), "{s}");
    assert!(s.contains("缺格=2"), "缺格数必须回显: {s}");
    assert!(s.contains("hal=-"), "后门无后端须显式 -: {s}");
    let b = rr3_backend_summary("linux", Some("esp32"), Some("esp32"), Some("esp32"));
    let s = rr3_boot_summary(
        "rtos",
        "esp32",
        "/usr/lib/rockrobot3/profiles/variants/esp32-mini.toml",
        1,
        0,
        0,
        &b,
    );
    assert!(s.contains("tier=rtos") && s.contains("chip=esp32"), "{s}");
    assert!(
        s.contains("hal=linux audio=esp32 servo=esp32 display=esp32"),
        "后端链必须逐面回显: {s}"
    );
}

/// 降级原因：空表照实 `[]`；两类原因逐条带模块/类别/文案，顺序即入表顺序。
#[test]
fn degrade_kind_detail() {
    assert_eq!(rr3_degrade_json(&[]), json!([]));
    let notes = vec![
        (
            "rr3-act".to_string(),
            "missing_slot".to_string(),
            "servo".to_string(),
        ),
        (
            "rr3-sense".to_string(),
            "assemble_broken".to_string(),
            "atoms/i2c 缺 assemble.toml".to_string(),
        ),
    ];
    let v = rr3_degrade_json(&notes);
    assert_eq!(v[0]["module"], "rr3-act", "{v}");
    assert_eq!(v[0]["kind"], "missing_slot", "{v}");
    assert_eq!(v[0]["detail"], "servo", "{v}");
    assert_eq!(v[1]["kind"], "assemble_broken", "{v}");
    assert_eq!(v[1]["detail"], "atoms/i2c 缺 assemble.toml", "{v}");
}

/// 降级广播的听众（ADR-0009 实施补裁①）：依赖者自己也必须收到自己的 degraded——
/// 它没有别的途径查自己的相位。`rr3_fan_degraded` 是 conn 收尾 / supervisor 收尸 /
/// watchdog 到期三路共用的唯一实现（批631 收拢），本用例钉住"不排除依赖者自身"。
#[test]
fn degrade_hears_self() {
    let shared = Arc::new(Mutex::new(RrdRegistry::new(20)));
    let prov = rr3_dep_facts("rr3-prov", &["cap.x"], &[]);
    let dep = rr3_dep_facts("rr3-dep", &[], &["cap.x"]);
    let (ptx, _prx) = mpsc::sync_channel(RR3_FAN_CAP);
    let (dtx, drx) = mpsc::sync_channel(RR3_FAN_CAP);
    let (p_task, d_task) = {
        let mut g = rr3_lock(&shared);
        let p = g.rr3_reg_add(&prov, ptx, 0).expect("注册提供者");
        let d = g.rr3_reg_add(&dep, dtx, 0).expect("注册依赖者");
        // 降级只对在册 Running 的依赖者生效：心跳是 Registered → Running 的唯一升级点
        assert_eq!(g.rr3_reg_beat(p, 1), Rr3Beat::Promoted);
        assert_eq!(g.rr3_reg_beat(d, 1), Rr3Beat::Promoted);
        g.rr3_reg_providers(BTreeMap::from([(
            "cap.x".to_string(),
            BTreeSet::from(["rr3-prov".to_string()]),
        )]));
        let _ = g.rr3_reg_death("rr3-prov", p, false, 2);
        (p, d)
    };
    let degraded = rr3_lock(&shared).rr3_reg_degrade("rr3-prov");
    assert_eq!(degraded, vec![("rr3-dep".to_string(), d_task)]);
    rr3_fan_degraded(&shared, "rr3-prov", degraded);
    let f = drx
        .recv_timeout(Duration::from_secs(1))
        .expect("依赖者必须收到自己的 degraded 帧（ADR-0009 实施补裁①）");
    let (ty, body) = rr3_body_split(&f.payload).expect("state 帧前缀合法");
    assert_eq!(ty, Rr3PayloadType::Notification);
    let v: serde_json::Value = serde_json::from_slice(&body).expect("state 体是 JSON");
    assert_eq!(v["module"], "rr3-dep");
    assert_eq!(v["phase"], "degraded");
    assert_eq!(v["src_task"], d_task, "帧里的 task 必须指向依赖者自己");
    assert_ne!(p_task, d_task);
}

/// 降级用例的 facts：provides/requires 就是 `[provides].capabilities` 与
/// `[depends].required` 的运行期事实（字段全 pub，直接构造即可）。
fn rr3_dep_facts(name: &str, provides: &[&str], requires: &[&str]) -> Rr3ManifestFacts {
    Rr3ManifestFacts {
        name: name.to_string(),
        heartbeat_ms: 100,
        watchdog_ms: 60_000,
        restart_policy: "never".to_string(),
        entry: format!("/usr/bin/{name}"),
        lang: "rust".to_string(),
        start_priority: 0,
        depends_required: requires.iter().map(|s| s.to_string()).collect(),
        provides: provides.iter().map(|s| s.to_string()).collect(),
        rpc_exposes: Vec::new(),
        subscribes: Vec::new(),
    }
}

#[test]
fn boot_rollback_restore() {
    let dir = std::env::temp_dir().join(format!("rr3-boot-rb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("test.toml");
    std::fs::write(&profile, "bad =").unwrap();
    std::fs::write(dir.join("test.toml.bak"), "good = 1\n").unwrap();
    let out: Result<&str, String> = super::boot::rr3_boot_rollback(&profile, "坏档", |cand| {
        assert_eq!(
            std::fs::read_to_string(cand).unwrap(),
            "good = 1\n",
            "预核候选件必须是旧档内容"
        );
        Ok("ok")
    });
    assert_eq!(out.expect("备份在册且预核通过应回滚"), "ok");
    assert_eq!(
        std::fs::read_to_string(&profile).unwrap(),
        "good = 1\n",
        "旧档备份须原子写回装配单"
    );
    assert!(
        !dir.join("test.toml.tmp-rollback-check").exists(),
        "预核候选件须清场"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧档备份为符号链接：拒绝跟随，不把链接目标内容写回装配单。
#[cfg(unix)]
#[test]
fn boot_rollback_symlink_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-boot-rb-l-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("test.toml");
    std::fs::write(&profile, "bad =").unwrap();
    let victim = dir.join("victim.toml");
    std::fs::write(&victim, "leak = 1\n").unwrap();
    std::os::unix::fs::symlink(&victim, dir.join("test.toml.bak")).unwrap();
    let out: Result<&str, String> =
        super::boot::rr3_boot_rollback(&profile, "坏档", |_| Ok("ok"));
    let e = out.expect_err("符号链接备份必须拒");
    assert!(e.contains("符号链接"), "{e}");
    assert_eq!(
        std::fs::read_to_string(&profile).unwrap(),
        "bad =",
        "被拒不得改装配单"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn boot_rollback_missing() {
    let dir = std::env::temp_dir().join(format!("rr3-boot-rb-m-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("test.toml");
    std::fs::write(&profile, "bad =").unwrap();
    let out: Result<&str, String> =
        super::boot::rr3_boot_rollback(&profile, "坏档", |_| Ok("ok"));
    let e = out.expect_err("备份缺失必须回原错");
    assert!(e.contains("无旧档备份可回滚"), "{e}");
    assert_eq!(
        std::fs::read_to_string(&profile).unwrap(),
        "bad =",
        "备份缺失不得改装配单"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧档预核不过（失败与装配单无关，如契约册/接线档缺件）：不得把当前档换成旧档，
/// 原错上抛并带预核失败因，候选件清场。
#[test]
fn boot_rollback_precheck_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-boot-rb-p-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("test.toml");
    std::fs::write(&profile, "cur = 1\n").unwrap();
    std::fs::write(dir.join("test.toml.bak"), "old = 1\n").unwrap();
    let out: Result<&str, String> =
        super::boot::rr3_boot_rollback(&profile, "原错", |_| Err("契约册缺件".to_string()));
    let e = out.expect_err("预核不过不得回滚");
    assert!(e.contains("原错") && e.contains("预核不过"), "{e}");
    assert_eq!(
        std::fs::read_to_string(&profile).unwrap(),
        "cur = 1\n",
        "预核不过不得改装配单（失败与装配单无关时不能换掉好档）"
    );
    assert!(
        !dir.join("test.toml.tmp-rollback-check").exists(),
        "预核候选件须清场"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

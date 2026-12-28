// SPDX-License-Identifier: Apache-2.0
//! supervisor 单测（自 supervisor.rs 拆出，守 400 行管理档）。

use super::job::RR3_JOB_MANIFEST_MAX;
use super::schedule::rr3_low_power_retry;
use super::unit_log::rr3_open_unit_log;
use super::*;
use crate::rr3_lock;
use std::io::Write;
use std::path::Path;

/// 模块 manifest 读取上界（批815）：误指大文件按坏档拒（None），不把文件
/// 体量带进监督线程。
#[test]
fn job_manifest_cap() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("时钟在 UNIX_EPOCH 之前")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "rr3-manifest-big-{}-{nanos}.toml",
        std::process::id()
    ));
    std::fs::write(&path, vec![b'a'; (RR3_JOB_MANIFEST_MAX + 1) as usize])
        .expect("写超界 manifest");
    assert!(rr3_boot_job_parse(&path).is_none(), "超界 manifest 必须拒");
    let _ = std::fs::remove_file(&path);
}

/// 门 r 机制面（批N4 件八）：per-unit 日志三断言——打开即建、append 不截断
/// （"一次重启后仍能取到崩溃前的行"的载体语义）、socket 无父段时 fail-closed
/// 报错（绝不落到 CWD 相对路径上悄悄建目录）。
#[test]
fn unit_log_fail_closed() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("时钟在 UNIX_EPOCH 之前")
        .as_nanos();
    let sock =
        std::env::temp_dir().join(format!("rr3-unit-log-{}-{nanos}.sock", std::process::id()));

    // 两世 spawn 各写一行，两行都在——append 不 truncate
    let f1 = rr3_open_unit_log(&sock, "rr3-x").expect("首开即建");
    drop(f1);
    let f2 = rr3_open_unit_log(&sock, "rr3-x").expect("重开不拒");
    writeln!(&f2, "first").expect("写首行");
    drop(f2);
    let f3 = rr3_open_unit_log(&sock, "rr3-x").expect("第三世仍 append");
    writeln!(&f3, "second").expect("写次行");
    drop(f3);
    let mut dir_os = sock.clone().into_os_string();
    dir_os.push(".log");
    let text = std::fs::read_to_string(PathBuf::from(dir_os.clone()).join("rr3-x.log"))
        .expect("日志文件可读");
    assert!(
        text.contains("first") && text.contains("second"),
        "append 语义被破: {text:?}"
    );
    let _ = std::fs::remove_dir_all(PathBuf::from(dir_os));

    // socket 无父段（空路径）必须报错，而不是相对 CWD 悄悄建目录
    assert!(
        rr3_open_unit_log(Path::new(""), "rr3-x").is_err(),
        "空 socket 路径应 fail-closed"
    );
}

/// per-unit 轮转在打开前做（批746）：超上界文件 rename 到 `.1`，新代从零开始。
/// 长跑期间子进程持 fd 直写，rrd 只能在 spawn 窗口收口体量——这条判据把
/// "打开前轮转"钉成契约，防止有人把轮转挪到运行期（挪了也拦不住直写 fd）。
#[test]
fn unit_log_rotates_at_open() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("时钟在 UNIX_EPOCH 之前")
        .as_nanos();
    let sock =
        std::env::temp_dir().join(format!("rr3-unit-rot-{}-{nanos}.sock", std::process::id()));
    let dir = crate::rr3_unit_log_dir(&sock);
    std::fs::create_dir_all(&dir).expect("建日志目录");
    let path = dir.join("rr3-r.log");
    // 3 MiB 稳超 2 MiB 上界（`RR3_LOG_MAX_BYTES`，sink.rs）；阈值若上调到
    // 3 MiB 以上，本用例会红——那正是"轮转契约变了"该被看见的时刻。
    let over = vec![b'x'; 3 * 1024 * 1024];
    std::fs::write(&path, &over).expect("写超界日志");
    let f = rr3_open_unit_log(&sock, "rr3-r").expect("打开即轮转");
    drop(f);
    assert!(dir.join("rr3-r.log.1").exists(), "超界文件应让位到 .1");
    assert_eq!(
        std::fs::metadata(&path).expect("新代存在").len(),
        0,
        "新代从零开始"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 内部账不一致（children 有句柄、jobs 无记录）只点名跳过（批713 审计补盲）：
/// 句柄必须当场交出——留着就"同名进程再也起不来、退出码永远收不到"；也不得
/// 排队重启（没有 job 就没有可起的入口）。这条防御分支此前零测试。
#[cfg(unix)]
#[test]
fn reap_orphan_handle() {
    let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
    let name = format!("rr3-ghost-{}", std::process::id());
    let mut child = std::process::Command::new("/usr/bin/true")
        .spawn()
        .expect("起 /usr/bin/true");
    let _ = child.wait(); // 状态进 Child；此后 try_wait 仍回 Some
    let mut children = BTreeMap::new();
    children.insert(name.clone(), child);
    let jobs = BTreeMap::new();
    let mut due = Vec::new();
    rr3_reap(&shared, Instant::now(), &jobs, &mut children, &mut due);
    assert!(children.is_empty(), "句柄必须当场交出");
    assert!(due.is_empty(), "账不一致不得排队重启");
    assert!(
        !crate::rr3_log_query(&format!("收尸跳过 {name}"), 8).is_empty(),
        "必须点名跳过，不许静默"
    );
}

/// 等待拍取 min(节拍, 最近到期)：无计划按节拍；已过期立即执行；远期到期
/// 不超过节拍（节拍本身仍要跑）——退避不能把 supervisor 停摆。
#[test]
fn sweep_wait_bounds() {
    let plan = Rr3RestartPlan {
        name: "m".into(),
        attempt: 1,
        delay_ms: 0,
        entry: "e".into(),
        holds: 0,
    };
    let sweep = Duration::from_millis(200);
    assert_eq!(rr3_sweep_wait(&[], sweep), sweep, "无计划按节拍");
    let past = vec![(Instant::now() - Duration::from_secs(1), plan.clone())];
    assert_eq!(rr3_sweep_wait(&past, sweep), Duration::ZERO, "过期立即");
    let far = vec![(Instant::now() + Duration::from_secs(3600), plan)];
    assert_eq!(rr3_sweep_wait(&far, sweep), sweep, "远期不超过节拍");
}

/// 低电拒绝只延后、不丢计划：身份/第几次/入口必须原样带过，延迟足够大
/// （远大于扫尸节拍），避免低电段内紧循环重试；`holds` 逐次递增（打点限流
/// 的档位来源），且不触碰重启预算。
#[test]
fn low_keeps_delays() {
    let p = rr3_low_power_retry("rr3-power", 2, "bin/rr3-power", 0);
    assert_eq!(p.name, "rr3-power");
    assert_eq!(p.attempt, 2, "重启预算的计数不因被拒而归零");
    assert_eq!(p.entry, "bin/rr3-power");
    assert_eq!(p.delay_ms, RR3_LOW_POWER_RETRY_MS);
    assert_eq!(p.holds, 1, "首次被拒后 holds 递增一次");
    assert!(
        p.delay_ms >= 1_000,
        "重试间隔必须远大于扫尸节拍，低电段内不得紧循环"
    );
    let p2 = rr3_low_power_retry("rr3-power", 2, "bin/rr3-power", p.holds);
    assert_eq!(p2.holds, 2, "连续被拒必须累计");
    assert_eq!(p2.attempt, 2, "累计 holds 不改重启预算");
}

/// 低电期拒绝 → 旗解除后同一计划照常执行（批679 审计补盲区）：机制面
/// "计划保留"不只在形状上钉（`low_keeps_delays` 钉身份/次数/延迟），还要
/// 走完到期表 → spawn 漏斗的两拍：低电拍不 spawn、计划回表且 holds 递增；
/// 清旗后同一计划必须真的起进程。旧实现只测了形状，"解除后回得来"这条
/// 端到端判据一直缺席（低电段一长就没人验证模块还会不会回来）。
#[cfg(unix)]
#[test]
fn lp_hold_then_release_spawns() {
    let shared = Arc::new(Mutex::new(RrdRegistry::new(1000)));
    let job = lp_test_job("rr3-sima");
    let mut jobs = BTreeMap::new();
    jobs.insert(job.facts.name.clone(), job.clone());
    let mut children = BTreeMap::new();
    let sock = std::env::temp_dir().join(format!("rr3-lp-{}.sock", std::process::id()));
    let plan = Rr3RestartPlan {
        name: "rr3-sima".into(),
        attempt: 1,
        delay_ms: 0,
        entry: "/usr/bin/true".into(),
        holds: 0,
    };
    // 第一拍：低电旗置位 → 拒绝 + 计划回表（被拒不记账）。
    rr3_lock(&shared).rr3_reg_lp_raise(0);
    let mut due = vec![(Instant::now(), plan)];
    let ctx = Rr3SpawnCtx {
        shared: &shared,
        t0: Instant::now(),
        bus_path: &sock,
        boot_role: "e2e",
    };
    rr3_fire_due(&ctx, &jobs, &mut children, &mut due);
    assert!(children.is_empty(), "低电旗置位时不得起进程");
    assert_eq!(due.len(), 1, "计划必须保留");
    assert_eq!(due[0].1.holds, 1, "被拒次数用于打点限流");
    assert_eq!(due[0].1.attempt, 1, "被拒不吃重启预算");
    // 第二拍：清旗 + 把到期点拨到现在（5s 重试间隔属策略面）→ 同一计划执行。
    rr3_lock(&shared).rr3_reg_lp_lower();
    due[0].0 = Instant::now();
    rr3_fire_due(&ctx, &jobs, &mut children, &mut due);
    assert!(
        children.contains_key("rr3-sima"),
        "旗解除后同一计划必须照常执行"
    );
    assert!(due.is_empty(), "执行过的计划不得留在到期表");
    for (_, mut c) in children {
        let _ = c.wait(); // /usr/bin/true 立即退出，收尸防僵尸
    }
    let _ = std::fs::remove_dir_all(crate::rr3_unit_log_dir(&sock));
}

/// 到期表 → spawn 漏斗的最小 job（entry 用系统真程序，不引入模块依赖）。
#[cfg(unix)]
fn lp_test_job(name: &str) -> Rr3SpawnJob {
    Rr3SpawnJob {
        manifest_path: PathBuf::from(format!("/nonexistent/{name}.toml")),
        entry: PathBuf::from("/usr/bin/true"),
        facts: crate::manifest::Rr3ManifestFacts {
            name: name.into(),
            heartbeat_ms: 1000,
            watchdog_ms: 1000,
            restart_policy: "always".into(),
            entry: "/usr/bin/true".into(),
            lang: "rust".into(),
            start_priority: 100,
            depends_required: Vec::new(),
            provides: Vec::new(),
            rpc_exposes: Vec::new(),
            subscribes: Vec::new(),
        },
        hal_bindings: String::new(),
        axis_state: String::new(),
        hal_backend: String::new(),
        audio_backend: None,
        servo_backend: None,
        display_backend: None,
        manifest_sha256: String::new(),
    }
}

/// 手动重启（R4-b）：杀该名子进程；不存在的名字只留痕不 panic。
#[cfg(unix)]
#[test]
fn manual_kill_child() {
    let mut children: BTreeMap<String, Child> = BTreeMap::new();
    rr3_manual_kill(&mut children, "ghost");
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("起 sleep 夹具");
    children.insert("rr3-sleep".to_string(), child);
    rr3_manual_kill(&mut children, "rr3-sleep");
    let mut gone = false;
    for _ in 0..100 {
        let child = children.get_mut("rr3-sleep").unwrap();
        if child.try_wait().unwrap().is_some() {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(gone, "手动重启须杀掉托管子进程");
}

// SPDX-License-Identifier: Apache-2.0
//! watchdog 的线上级证据（spec §5.0"心跳"段 / §9 的崩溃判死项）。
//!
//! 客户端一律是第二个真进程 `sim_peer`，不是测试自己手搓帧："不喂狗但连接还开着"这个
//! 形状必须由真进程维持打开的 fd 才成立——手搓帧的用例一注册完就 EOF，watchdog 在那种
//! 形状上根本无从判活。
//!
//! 时间口径：`E2E_TICK_MS = 20`、夹具 manifest `watchdog_ms = 500` → 到期上界 520ms。
//! 所有等待都是内容判据（`rr3_wait_log` 3s / `SimPeer::rr3_wait` 5s），唯一的时长断言
//! 在 W1 且是粗上限（抓"线程根本没跑"，不抓"机器恰好慢"）。
//!
//! 五条用例把接线钉在 20 上，既有线级用例把它钉在 3600000 上：两个互不相同的值都只能由
//! CLI 传进来才对得上（线程里硬编码 200，或把 `pre_register_timeout_ms` 当 tick 传，都会
//! 让两批用例同时超时红）。只断言套接字存在不新增判据（已被"等到监听那一行"蕴含）。
#![cfg(unix)]

mod support;

use rr_ipc::{rr3_body_split, Rr3PayloadType};
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

/// 静默 peer + 小 tick 的 rrd。返回顺序固定：先起 rrd，再起被观察的东西。
fn rr3_watched(tag: &str) -> (RrdTest, SimManifest) {
    let rrd = RrdTest::rr3_start_with_tick(tag, E2E_TICK_MS);
    let m = rr3_fixture_manifest(tag, "sima");
    (rrd, m)
}

/// 旁观连接：一个手搓帧注册的观察者。它的 manifest 带一个**远大于用例寿命**的
/// watchdog（60s），这样它自己永不参与判死——它是仪器，不是被测对象。
/// 刻意不把它改成"常驻喂狗的 sim_peer"：那会让"旁观者自己也进过判死"变成隐式前提，
/// 而 W3 的计数口径就建立在这个前提不存在之上。
/// 必须先起它、再起被观察的那个：`rr3_reg_fanout` 只发给已在册的连接，晚来的收不到过去的事。
/// 策略取 `never`：这条连接不该在任何"重启计划"的计数里出现，否则 W3 的广播数会被
/// 一个和判死无关的模块扰动。
fn rr3_bystander(rrd: &RrdTest, name: &str) -> RrdClient {
    let mut c = rrd.rr3_connect();
    rr3_send(
        &mut c,
        &rr3_register_frame(&rr3_manifest(name, 100, 60_000, "never"), name),
    );
    rr3_read_state(&mut c, name, "registered");
    c
}

/// 判死日志里的 elapsed（内容判据的手）
fn rr3_elapsed_from_log(line: &str) -> u64 {
    line.split("距上次心跳 ")
        .nth(1)
        .and_then(|s| s.split("ms").next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("判死日志里没有可解析的 elapsed：{line}"))
}

/// W1 — 静默即判死，且判死内容与广播都到位
#[test]
fn watchdog_peer_fail() {
    let (mut rrd, m) = rr3_watched("wd-expire");
    let mut b = rr3_bystander(&rrd, "rr3-simb");
    let mut peer = SimPeer::rr3_start(&rrd.socket, &m, "go_silent");
    peer.rr3_wait("静默中（已喂 1 次）");

    let line = rrd.rr3_wait_log("watchdog 判死 rr3-sima task=");
    let elapsed = rr3_elapsed_from_log(&line);
    assert!(
        line.contains("≥ 超时 500ms"),
        "必须点名该模块自己的 watchdog_ms: {line}"
    );
    assert!(
        elapsed >= 500,
        "elapsed 必须 ≥ manifest 的 watchdog_ms，实际 {elapsed}: {line}"
    );

    // 唯一的时长断言：判死必须**最终**发生（`rr3_wait_log` 自带 3s 上限即这条"最终"）。
    // 刻意不写"520ms 内判死"那种细上限：它抓不到任何本任务真正关心的缺陷
    // （线程没起 / 扫了但判错 / 判了不广播），却会把"机器恰好慢"变成随机红。
    // 3s 的粗上限足够抓"watchdog 压根没跑"。
    rr3_read_state(&mut b, "rr3-sima", "failed");
    // 广播面是个可算出来的数：此刻在册且带句柄的只有那条旁观连接（sima 已被
    // `exclude_task` 排除、且 expire 已把它的 `tx` 置 None）。写成数字断言，
    // 而不是"这行里含有个连接"——后者与 needle 同源于一条格式串，抓不到任何事。
    let n: u64 = rrd
        .rr3_wait_log("watchdog 广播 failed 到")
        .split("到 ")
        .nth(1)
        .and_then(|s| s.split(" 个连接").next())
        .and_then(|s| s.parse().ok())
        .expect("广播行里没有可解析的连接数");
    assert_eq!(n, 1, "只该发给那条旁观连接: {n}");

    // ADR-0025：判死后连接由上界（2 × 500ms）回收，收尾必须让给看门狗那一拍——
    // 既证明"注册即静默"不再永久占线程，也证明判死/广播/重启没有第二个作者。
    let close = rrd.rr3_wait_log("静默超时：");
    assert!(
        close.contains("不重复广播"),
        "连接收尾必须走 Silent 一路: {close}"
    );
}

/// W2 — 健康模块不受牵连（正反两路同框）
#[test]
fn watchdog_peer_alone() {
    let (mut rrd, ma) = rr3_watched("wd-healthy");
    let mb = rr3_fixture_manifest("wd-healthy-b", "simb");
    // 两个身份、两种结局，只差"喂不喂狗"这一维——所以这条抓的是"watchdog 会不会一律判死"。
    let mut silent = SimPeer::rr3_start(&rrd.socket, &ma, "go_silent");
    silent.rr3_wait("静默中（已喂 1 次）");
    let mut beating = SimPeer::rr3_start(&rrd.socket, &mb, "resident");
    beating.rr3_wait("连喂 3 次均被接受");

    rrd.rr3_wait_log("watchdog 判死 rr3-sima");
    // 否证而非计时：simb 一直在喂，任何时刻都不该被点名。不用 "sleep 之后还没死" 的写法，
    // 那是在猜"过了多久"。
    rrd.rr3_assert_no_log("watchdog 判死 rr3-simb", Duration::from_millis(300));
    assert!(beating.rr3_alive(), "健康模块的连接不该被 watchdog 收掉");
    // 静默的那条同样还活着：watchdog 判的是"在册相位"，不是"要不要关你的 fd"
    // （spec §5.0 只说"超时即判 crash"，断开连接是另一件事，本轮没做也不该被顺带做掉）。
    assert!(silent.rr3_alive(), "判死不等于断开连接");
}

/// W3 — 恰好一条 failed 广播、一条判死日志（跨 ≥3 tick 不重复回报）
#[test]
fn watchdog_fail_state() {
    let (mut rrd, m) = rr3_watched("wd-once");
    let mut b = rr3_bystander(&rrd, "rr3-simb");
    let mut peer = SimPeer::rr3_start(&rrd.socket, &m, "go_silent");
    peer.rr3_wait("静默中（已喂 1 次）");
    rrd.rr3_wait_log("watchdog 判死 rr3-sima");
    // 先等到广播行再开窗：fanout 发生在判死日志**之后**，若紧跟 `rr3_collect_within`，
    // 60ms 的窗口还要吸收"入队 + 唤醒写线程"，失败方向是 `failed == 0`（假红）。
    // 先等到广播行，窗口就只剩"重复回报"这一维，不再兼测入队延迟。
    rrd.rr3_wait_log("watchdog 广播 failed 到");

    // 判死之后再跨 3 拍（60ms）收：每拍都重复回报的话，这里会数到 >1。
    // 窗口跨度由已知 tick 算出，不是猜被测行为的时间。
    let got = rr3_collect_within(&mut b, Duration::from_millis(60));
    let failed = got
        .iter()
        .filter(|f| match rr3_body_split(&f.payload) {
            Ok((Rr3PayloadType::Notification, body)) => serde_json::from_slice::<Value>(&body)
                .map(|v| v["phase"] == "failed" && v["module"] == "rr3-sima")
                .unwrap_or(false),
            _ => false,
        })
        .count();
    assert_eq!(
        failed, 1,
        "`rr3_reg_expire` 跳过 failed，第二拍起不得再回报同一条: {failed} 条"
    );

    // 日志侧同样只能有一条判死行。needle 带到 `task=` 是为了与 W2 的口径一致
    // （点名身份，不点名泛化前缀）。**这条依赖上一行的 `rr3_wait_log` 已经把第一条消费掉**
    // （`seen`/通道语义见 Task 8 的实现），所以它测的是"有没有第二条"，
    // 不是"一条都不该有"——后来者必读。
    rrd.rr3_assert_no_log("watchdog 判死 rr3-sima task=", Duration::from_millis(300));
}

/// W4 — 判死后喂狗一律被拒、且不复活：计划照策略给，但**不执行**（E-1）
#[test]
fn beats_rej_not_revive() {
    let (mut rrd, m) = rr3_watched("wd-revive");
    let mut peer = SimPeer::rr3_start(&rrd.socket, &m, "silent_then_beat");
    // 判据只取**最后一次**（第 1300ms 的那颗）：那一刻已静默 ≥780ms，远超到期上界 520ms，
    // 所以"被拒"不是运气。前四次不判——watchdog 恰好在两次喂狗之间到期是完全合法的时序。
    peer.rr3_wait("喂狗 #5 被拒");
    peer.rr3_wait("已试喂 5 次");

    let line = rrd.rr3_wait_log("watchdog 判死 rr3-sima");
    // 判死后不复活由两条一起钉：**喂狗被拒**（上面 peer 那两行）+ **不 spawn**（下面那条否定）。
    // Task 11b 接线后这一格的真形状是"计划照策略给，但不执行"（E-1：`jobs` 里没有它），
    // 所以旧的否定 needle `重启计划` 已经不再是用例的重点——到期那一路的计划现在确实存在，
    // 只是它到 supervisor 那里换成一行 `跳过重启`。正面钉这一行，负面钉"没起进程"。
    // 窗口取 300ms：到这一刻 peer 已静默 ≥ 700 + 4×150 = 1300ms，判死必然已发生
    // （`rr3_wait_log` 在上面已经拿到那一行），所以"没有第二个进程"不是"还没轮到"。
    // needle 选 `spawn rr3-sima` 而不是裸 `spawn `：`spawn ` 只出现在成功起进程那一行
    //（起不来写的是 `起进程失败`），而点名身份能顺手避开 `跳过重启 …` 那一行自己的措辞。
    rrd.rr3_wait_log("跳过重启 rr3-sima");
    rrd.rr3_assert_no_log("spawn rr3-sima", Duration::from_millis(300));
    assert!(!line.contains("attempt="), "判死行只描述判死本身: {line}");
}

/// W5 — 换代后的旧连接 EOF 不得记到新实例头上（批616 身份面）
///
/// 现场：旧实例被 watchdog 判死后，连接还开着；同身份新实例在 Failed 条目上重注册
/// （协议允许）。旧连接随后 EOF——若死亡记账只按名字判，就会把新实例置 Failed、
/// 记账并广播，新实例下一次心跳直接吃 `TimedOut`。判据用"新实例心跳仍被接受"钉
/// 这一格：它同时要求相位未被改写、句柄未被摘、账未被二次计。
#[test]
fn stale_eof_not_new() {
    let mut rrd = RrdTest::rr3_start_with_tick("wd-stale-eof", E2E_TICK_MS);
    // 旧连接：注册后不喂狗 → 到期判死；窗口 1000ms 让静默上界（2s）留出换代时间。
    let mut old = rrd.rr3_connect();
    rr3_send(
        &mut old,
        &rr3_register_frame(&rr3_manifest("rr3-sima", 100, 1000, "always"), "rr3-sima"),
    );
    let t1 = rr3_read_rpc(&mut old)["result"]["src_task"]
        .as_u64()
        .expect("旧实例注册应答必须带 src_task");
    rrd.rr3_wait_log(&format!("watchdog 判死 rr3-sima task={t1}"));

    // 新实例接替（Failed 条目允许同身份重注册）
    let mut new = rrd.rr3_connect();
    rr3_send(
        &mut new,
        &rr3_register_frame(&rr3_manifest("rr3-sima", 100, 60_000, "always"), "rr3-sima"),
    );
    let t2 = rr3_read_rpc(&mut new)["result"]["src_task"]
        .as_u64()
        .expect("新实例注册应答必须带 src_task");
    assert_ne!(t1, t2, "换代必须分配新 task");

    // 旧连接 EOF 晚到：Silent 一路（不重复广播），不得动新实例
    drop(old);
    let line = rrd.rr3_wait_log("不重复广播：本实例");
    assert!(line.contains("rr3-sima"), "收尾行必须点名模块: {line}");

    // 新实例心跳仍被接受：旧行为会把条目判死 → Rejected/TimedOut
    rr3_send(&mut new, &rr3_rpc_frame("rr3.heartbeat", 21, json!({}), t2));
    let v = rr3_read_rpc(&mut new);
    assert_eq!(
        v["result"]["beat"], "accepted",
        "旧连接的 EOF 不得把新实例判死: {v}"
    );
}

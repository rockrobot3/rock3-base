// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! supervisor 的线上级证据（spec §5.3 重启/退避/启动序 + §5.4"rrd 是父进程、role 由 rrd 注入"
//! + §9 的"SIGKILL 夹具 → 判死 → 按策略重启 → 重新注册 → running""never 的夹具不重启并标 failed"）。
//!
//! 这是全项目**唯一真起子进程、真等退避**的测试目标：夹具由 rrd 自己 `Command::spawn`
//! （`--manifest` + `--boot-role`，E-6/E-7），身份来自 `tests/fixtures/*/module.toml`，
//! 行为脚本来自 `RR3_SIM_PEER_ROLE`。
//!
//! 三条口径先说清，后来者别改：
//! 1. **tick 必传小值**（`E2E_TICK_MS`）。Task 11b 的 E-5 让 supervisor 的**扫尸节拍**复用
//!    `--watchdog-tick-ms`，所以"安静 tick"在这里等于"收尸永远不发生"——boot 用例一律 20ms。
//! 2. **不靠 `sleep` 排序，也不写死 task/pid 号**：每一步都是 `rr3_wait_log`（内容）或
//!    `rr3_read_state`（内容），号一律 `rr3_field_from_log` 从日志里抽（A-5①）。
//!    线上帧同理按 `src_task` 比对：`rr3_reg_snapshot` 的补发会让一条晚到的旁观连接收到
//!    "上一世"的 state，只按到达序读就会把两世混成一世（`SCAN_BUDGET` 那套）。
//! 3. **否定 needle 只选不与别的文案共用子串的那几条**（A-5③ 第 3 条）：
//!    `spawn rr3-<名>`（只出现在成功起进程那一行）、`重启计划`（只出现在 conn 收尾那一路）、
//!    `跳过重启`/`取消重启`/`停止重启`（各一条自己的文案）。
//!    下面逐条注明它与哪条既有文案不重叠。
//!
//! **所有权边界**（E-1，与 `supervisor.rs` 文件头同一句话）：只有本守护起的模块会被重启，
//! 外来自注册的模块照样被记账、照样出计划，但执行时只打一行 `跳过重启`。S1/S3/S4 测 owned 路，
//! S2 把两条路放在同一框里对照。
mod support;

use std::process::Command;

use support::*;

/// 一条**只观察**的连接：注册完什么都不做，所以它的 `watchdog_timeout_ms` 取 60s
/// （远大于任何用例寿命）——它是仪器，不是被测对象；策略取 `never`，免得它出现在任何
/// 一条"重启计划/跳过重启"的计数里。
///
/// 与 `e2e_watchdog.rs` 的 `rr3_bystander` 同形状而**不共用**：本轮既禁改既有 28 条线级用例，
/// 就不能把那个函数搬进 `support`（搬动会改到 e2e_watchdog 的用例体）。这笔重复已记进实施报告，
/// 归 Task 13 的夹具整合。
fn rr3_observer(rrd: &mut RrdTest, name: &str) -> RrdClient {
    let mut c = rrd.rr3_connect();
    rr3_send(
        &mut c,
        &rr3_register_frame(&rr3_manifest(name, 100, 60_000, "never"), name),
    );
    // 等**关于自己**的那条 registered 广播，而不是 rrd 的日志：广播在 `rr3_reg_add` 之后才发，
    // 所以收到它就知道自己已在册（此后每条 fanout 都会算上这一份）。
    rr3_read_state(&mut c, name, "registered");
    c
}

/// 从"… 到 {n} 个连接"里抽那个数。写成数字断言而不是"这行里含有个连接"——
/// 后者与 needle 同源于一条格式串，抓不到任何事（`e2e_watchdog` W1 的同一口径）。
fn rr3_broadcast_count(line: &str) -> u64 {
    line.split("到 ")
        .nth(1)
        .and_then(|s| s.split(" 个连接").next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("广播行里没有可解析的连接数：{line}"))
}

/// **卫生，不是判据**：尽力杀掉一个不属于本测试进程树的挂死夹具。
///
/// 为什么需要：`go_silent` 那一世睡在 `sleep(3600s)` 里、不再读 socket，rrd 死后没人收它
/// （std 的 `Child` drop 既不 kill 也不 wait，而 rrd 才是它的父进程）。S4 的判据链要求
/// "第三世也被起出来"，那第三世就是这条泄漏。
/// 为什么不算判据、也不算依赖：它不断言任何东西，失败一律忽略；且只动 `ps` 查出来
/// 确实是 `sim_peer` 的那一个——pid 被回收也不会误杀别人。
/// （`ps` 而不是 `/proc/{pid}/cmdline`：macOS 没有 /proc，照抄 Linux 写法这条卫生在
/// mac 上会静默变成 no-op，挂死夹具全部泄漏——S5 同一个教训。）
/// （产品侧的对应事实是已知边界③：rrd 不持有 SIGCHLD，也不在退出时杀子进程；S5 只管常驻支。）
fn rr3_kill_hung_fixture(pid: u64) {
    let ps = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output();
    let is_sim_peer = ps
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("sim_peer"))
        .unwrap_or(false);
    if is_sim_peer {
        let _ = Command::new("/bin/kill").arg(pid.to_string()).status();
    }
}

#[path = "e2e_spawn_restart/core.rs"]
mod core;

#[path = "e2e_spawn_restart/budget.rs"]
mod budget;

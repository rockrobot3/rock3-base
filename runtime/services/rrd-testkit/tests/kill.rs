// SPDX-License-Identifier: Apache-2.0
//! 进程卫生夹具：不属于本测试进程树的挂死夹具的尽力清理。

use super::*;

/// 挂死夹具的卫生清理（批874：自 `e2e_depends` / `e2e_spawn_restart` 两处副本收口）。
///
/// go_silent 的第二世睡在 `sleep(3600s)` 里，rrd 被 Drop 杀死后没人收它。不断言、
/// 失败一律忽略——卫生不是判据，也不算依赖。只动 `ps` 查出来确实是 `sim_peer` 的
/// 那一个（pid 被回收也不会误杀别人）；用 `ps` 而不是 `/proc/{pid}/cmdline`：macOS
/// 没有 /proc，照抄 Linux 写法这条卫生在 mac 上会静默变成 no-op，挂死夹具全部泄漏
/// （S5 的教训）。产品侧的对应事实是已知边界③：rrd 不持有 SIGCHLD，也不在退出时
/// 杀子进程；本助手只清测试自己的常驻支。
pub fn rr3_kill_hung_fixture(pid: u64) {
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

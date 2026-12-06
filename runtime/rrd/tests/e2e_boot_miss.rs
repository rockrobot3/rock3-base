// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! boot 未注册点名与就绪摘要的线上级证据（批510/514）：模块进程活着却不连总线时，
//! rrd 必须在「`--pre-register-timeout-ms` ＋ 2s」后把它**点名**，而不是只留一条
//! spawn 行；差集为空时同一宽限点必须打出**就绪摘要**（在册数 ＋ 最晚 boot_ms）——
//! 否则"没有点名行"仍可能是线程没跑，读日志不闭合。
//!
//! 夹具用自写 shell 脚本当 entry（`sleep 6`，既不连 socket 也不注册）——不用
//! `sim_peer`：它的 `rr3_peer_setup` 先注册再选行为，造不出"连不上"的形状。
//! `restart_policy = "never"`：被测的是 boot 那一次 spawn，重启会把差集抹平；
//! 脚本 6s 后自行退出，用例收尾零泄漏（断言窗口 ≈ 5s，见 `BOOT_GRACE_MS`）。
//!
//! 判据分两段：① 点名行存在且列出模块名（"谁没上来"可读）；② 点名行含形态词
//! "未完成注册"——只断言 needle 前半句会把"连不上/握手被拒"两路混成一路读不出来。
//!
//! 第三类缺口（批521）：**注册后失效**——模块真连上总线并注册，随后崩溃退出。宽限点
//! 必须把它单独点名并给出 `0/1` 的分母，而不是从在册数里无声消失（批520 三分账的
//! 线上证据；合成读数单测在 `daemon::miss`，本文件补真进程形状）。
//!
//! 第四类缺口（批522）：**注册后显式退场**——模块注册后按协议 `rr3.unregister` 再退出。
//! 它与"从未入册"的处置入口不同，必须单列；复用"未完成注册"会把正常退场误报成启动
//! 故障（`stopped` 集是这两类的分界）。
//!
//! 连击上限（批523）：脚本拉起即退出的形状也住本文件——它给"停止重启"行做真实证据
//! （次数/上限/恢复路径），且每世都走 EarlyExit 记账、不经过注册往返，不受并行负载影响。

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use support::*;

/// 夹具脚本：`tag` 区分同文件内的不同用例（并行跑，路径不得共用）。
fn boot_script(tag: &str, body: &str) -> PathBuf {
    let script = std::env::temp_dir().join(format!("rr3-boot-{}-{tag}.sh", std::process::id()));
    std::fs::write(&script, body).expect("写夹具脚本");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("脚本可执行位");
    script
}

/// 夹具 manifest：entry 指脚本，策略由用例给（`never` 保持差集，`always` 走连击账）。
fn boot_manifest(tag: &str, script: &Path, policy: &str) -> PathBuf {
    let manifest = std::env::temp_dir().join(format!("rr3-boot-{}-{tag}.toml", std::process::id()));
    std::fs::write(
        &manifest,
        format!(
            "[manifest]\n\
             schema_version = 1\n\
             name = \"rr3-silent\"\n\
             version = \"0.0.1\"\n\
             type = \"module\"\n\
             lang = \"rust\"\n\
             entry = \"{}\"\n\
             \n\
             [events]\n\
             publishes = []\n\
             subscribes = []\n\
             \n\
             [resources]\n\
             restart_policy = \"{policy}\"\n\
             \n\
             [health]\n\
             heartbeat_ms = 100\n\
             watchdog_timeout_ms = 500\n",
            script.display()
        ),
    )
    .expect("写夹具 manifest");
    manifest
}

/// 本文件统一的注册宽限（毫秒）：核对时刻 ＝ daemon 起点 ＋ 本值 ＋
/// `RR3_BOOT_MISS_EXTRA_MS`(2s)。夹具默认 300ms 只够空载注册；并行负载下
/// sim_peer 的 exec→连总线→注册实测两度越界：批533 越过 2.3s，2026-12-06 全
/// workspace 并行负载下越过 5s（ready/dead/left 三条同拍红）。10s 窗口是今天
/// 最坏值的 2 倍；脚本寿命不再用 sleep 猜——`boot_miss_named` 用 stop 文件
/// 收尾（零泄漏），故本值只影响"核对点"，不再是脚本寿命的约束。
const BOOT_GRACE_MS: u64 = 8_000;

/// 用例起点调用：放宽本线程起的 rrd 的注册宽限（见 `BOOT_GRACE_MS`）。
fn boot_grace() {
    rr3_pre_register_ms(BOOT_GRACE_MS);
}

#[test]
fn boot_miss_named() {
    boot_grace();
    // 进程必须活到核对点：寿命由 stop 文件控制（批720），不再用 `sleep 6` 猜——
    // 宽限点一改，sleep 就得跟着改；猜错的两种后果（提前退场/泄漏）都难发现。
    // 上限 20s 兜底：用例异常中断时不把脚本永久留下。
    let script = boot_script(
        "miss",
        "#!/bin/sh\ni=0\nwhile [ ! -f \"$0.stop\" ] && [ \"$i\" -lt 100 ]; do\n\
         \tsleep 0.2\n\ti=$((i + 1))\ndone\n",
    );
    let manifest = boot_manifest("miss", &script, "never");
    let mut rrd = RrdTest::rr3_start_boot("miss", &[&manifest], "abort", E2E_TICK_MS);
    // spawn 先行：确认走到了"进程起来了但没注册"的分支，而不是根本没收 boot 队列。
    rrd.rr3_wait_log("spawn rr3-silent pid=");
    let line = rrd.rr3_wait_log("boot 未注册点名");
    assert!(
        line.contains("rr3-silent"),
        "点名行必须列出未注册的模块名: {line}"
    );
    assert!(
        line.contains("未完成注册"),
        "点名行必须说明形态（连不上总线或握手失败）: {line}"
    );
    let mut stop = script.clone().into_os_string();
    stop.push(".stop");
    let _ = std::fs::write(PathBuf::from(stop), "");
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
}

/// 连击上限（批523）：脚本拉起即退出（不连总线）——每世都走 EarlyExit 记账，不必经过
/// 注册往返，因此并行负载下也不会像 sim_peer 的 abort 那样"来不及注册就收尸"而断账。
/// 断言两件事：① 崩溃行自带去向（第几次重启）；② 达上限行给次数、上限与恢复路径。
#[test]
fn boot_cap_stops() {
    let script = boot_script("cap", "#!/bin/sh\nexit 1\n");
    let manifest = boot_manifest("cap", &script, "always");
    let mut rrd = RrdTest::rr3_start_boot("cap", &[&manifest], "resident", E2E_TICK_MS);
    // ① 每次早退的崩溃行都自带去向；第一世是 `计划第 1 次重启`。
    rrd.rr3_wait_log("未注册即退出 status=exit status: 1（无 state 可广播）；计划第 1 次重启");
    // ② 达上限行：次数、上限、恢复路径三者齐全（运行时不自动拉起，只有重启 rrd 才重装）。
    let line = rrd.rr3_wait_log("停止重启 rr3-silent");
    assert!(
        line.contains("连续崩溃 5 次达上限"),
        "上限行必须给次数与上限: {line}"
    );
    assert!(
        line.contains("重启 rrd"),
        "上限行必须给恢复路径（运行时不再自动拉起）: {line}"
    );
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&manifest);
}

/// 就绪摘要（批514）：真模块注册后，宽限点必须打出 `boot 核对` 一行，含在册数与
/// 最晚 `boot_ms`——"没有点名行"由这一行闭合，而不是靠读者推断。
#[test]
fn boot_ready_named() {
    boot_grace();
    let m = rr3_fixture_manifest("ready-1", "sima");
    // 夹具默认 wd=500ms 是 e2e_watchdog 的判据，本用例只观察 boot 核对，拉长免得
    // 高负载机上判死先于宽限点。resident 档：注册后常驻喂狗。
    rr3_fixture_watchdog_ms(&m, 60_000);
    let mut rrd = RrdTest::rr3_start_boot("ready-1", &[&m.path], "resident", E2E_TICK_MS);
    rrd.rr3_wait_log("注册 rr3-sima task=");
    let line = rrd.rr3_wait_log("boot 核对");
    assert!(line.contains("个模块在册"), "就绪行必须报在册数: {line}");
    assert!(
        line.contains("最晚 boot_ms="),
        "就绪行必须给最晚 boot_ms（流畅度单点）: {line}"
    );
}

/// 注册后失效（批521）：模块真连上总线并注册，随后崩溃退出——宽限点必须把它归入
/// "注册后失效"并点名，摘要给出 `0/1` 的分母，而不是从在册数里无声消失。
#[test]
fn boot_dead_named() {
    boot_grace();
    let m = rr3_fixture_manifest("dead-1", "sima");
    // 判死让给退出码那一路（共用夹具的 500ms watchdog 会抢先把条目记成 failed，
    // 那同样能造出失效态，但时序受高负载影响）；关自动重启，失效态才留到核对点。
    rr3_fixture_watchdog_ms(&m, 60_000);
    rr3_fixture_restart_never(&m);
    let mut rrd = RrdTest::rr3_start_boot("dead-1", &[&m.path], "abort", E2E_TICK_MS);
    rrd.rr3_wait_log("注册 rr3-sima task=");
    let line = rrd.rr3_wait_log("boot 注册后失效");
    assert!(line.contains("rr3-sima"), "失效行必须点名: {line}");
    let sum = rrd.rr3_wait_log("boot 核对");
    assert!(sum.contains("0/1 个模块在册"), "摘要必须带分母: {sum}");
}

/// 注册后显式退场（批522）：模块注册后按协议 `rr3.unregister` 再退出——宽限点必须
/// 报"已退场"而不是"未完成注册"，否则正常退场会被读成启动故障。
#[test]
fn boot_left_named() {
    boot_grace();
    let m = rr3_fixture_manifest("left-1", "sima");
    rr3_fixture_watchdog_ms(&m, 60_000);
    let mut rrd = RrdTest::rr3_start_boot("left-1", &[&m.path], "exit_clean", E2E_TICK_MS);
    rrd.rr3_wait_log("注册 rr3-sima task=");
    let line = rrd.rr3_wait_log("boot 注册后已退场");
    assert!(line.contains("rr3-sima"), "退场行必须点名: {line}");
    let sum = rrd.rr3_wait_log("boot 核对");
    assert!(sum.contains("0/1 个模块在册"), "摘要必须带分母: {sum}");
}

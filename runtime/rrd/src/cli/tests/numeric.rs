// SPDX-License-Identifier: Apache-2.0
//! 数值/路径参数拒绝、restart 毫秒下限与 watchdog tick 零值。

use super::*;

/// 数字参数必须真是数字：笔误不许悄悄变成默认值
#[test]
fn numeric_rej_garbage() {
    for args in [
        a(&["--restart-base-ms", "fast"]),
        a(&["--pre-register-timeout-ms", "-1"]),
    ] {
        let e = rr3_cli_parse(&args).expect_err("非法数字必须报错");
        assert!(e.contains("需为非负整数毫秒"), "{e}");
    }
}

#[test]
fn miss_empty_errors() {
    let e = rr3_cli_parse(&a(&["--socket"])).expect_err("缺参数必须报错");
    assert!(e.contains("--socket 缺参数") && e.contains("用法"), "{e}");
    assert!(rr3_cli_parse(&a(&["--shard", "/tmp/x"]))
        .expect_err("未知选项必须报错")
        .contains("未知选项 --shard"));
    assert!(rr3_cli_parse(&a(&["--socket", ""]))
        .expect_err("空路径必须报错")
        .contains("不得为空"));
}

/// 值以 `-` 开头 = 那是下一个开关，不是值。`--socket --topics-overlay` 曾经把
/// `--topics-overlay` 当套接字路径吞下、静默丢掉叠加层（唯一的 fail-open 缝）。
#[test]
fn path_must_not_dash() {
    for (flag, next) in [
        ("--socket", "--topics-overlay"),
        ("--topics-overlay", "--manifest"),
        ("--manifest", "--socket"),
    ] {
        let e = rr3_cli_parse(&a(&[flag, next])).expect_err("路径型开关不能把开关名当值吞下");
        assert!(
            e.contains(&format!("{flag} 缺参数")) && e.contains(next) && e.contains("用法"),
            "报错必须点名开关与值: {e}"
        );
    }
    // 单横杠同样拦（`-h` 不是路径）
    assert!(rr3_cli_parse(&a(&["--socket", "-h"]))
        .expect_err("-h 不是路径值")
        .contains("不得以 - 开头"));
    // 数字型开关的负值仍按原口径报，不是这条规则替它背锅
    let n = rr3_cli_parse(&a(&["--restart-base-ms", "-5"])).expect_err("负数毫秒必须拒");
    assert!(n.contains("需为非负整数毫秒"), "{n}");
}

/// `--restart-base-ms 0` 不是"没配"，是"退避恒为 0"：`RrdRegistry::rr3_reg_death`
/// 给出 `delay_ms = 表值 × 0 = 0`，一个反复崩溃的模块会被零延迟重启到拖死整机
/// （spec §5.3 的退避表正是为了避免这个）。下界因此是 1，不是"允许 0 当缺省"。
#[test]
fn restart_ms_floor() {
    let e = rr3_cli_parse(&a(&["--restart-base-ms", "0"]))
        .expect_err("0 必须拒：退避恒为 0 = 热重启循环");
    assert!(
        e.contains("--restart-base-ms") && e.contains("正整数") && e.contains("用法"),
        "报错要点名下界: {e}"
    );
    // 1 是下界本身，必须收：否则"拒 0"会悄悄变成"拒一切小值"
    assert_eq!(
        rr3_cli_parse(&a(&["--manifest", "/m/d.toml", "--restart-base-ms", "1"]))
            .unwrap()
            .restart_base_ms,
        1
    );
}

/// 上界由退避表末档导出：末档 × base 不许溢出 u64。
/// 溢出后 `rr3_reg_death` 的饱和乘法会给出 `u64::MAX`（= 永不重启），那是**策略结论**
/// 而不是算术意外，必须在启动时就听到，不能等模块再也回不来才发现。
#[test]
fn restart_ms_table() {
    let last = *RR3_RESTART_BACKOFF.last().expect("退避表非空");
    let max_ok = u64::MAX / last;
    // 常量和表必须同源：改表（加一档、把末档改成 120）不改常量的话，溢出缝就悄悄回来了
    assert_eq!(RR3_RESTART_BASE_MS_MAX, max_ok, "上界必须由退避表末档导出");
    let ok = rr3_cli_parse(&a(&[
        "--manifest",
        "/m/d.toml",
        "--restart-base-ms",
        &max_ok.to_string(),
    ]))
    .expect("末档乘上去仍不溢出的值必须收");
    assert_eq!(ok.restart_base_ms, max_ok);
    let e = rr3_cli_parse(&a(&["--restart-base-ms", &(max_ok + 1).to_string()]))
        .expect_err("溢出必须拒，不能饱和成「永不重启」");
    assert!(
        e.contains("--restart-base-ms") && e.contains("用法"),
        "报错要点名开关: {e}"
    );
}

/// 注册前超时上界（批607）：超长值会让 conn 读超时失效、boot 核对线程长睡；
/// 上界本身合法，超一毫秒即拒。
#[test]
fn pre_register_upper() {
    let ok = rr3_cli_parse(&a(&[
        "--manifest",
        "/m/d.toml",
        "--pre-register-timeout-ms",
        "300000",
    ]))
    .expect("上界本身合法");
    assert_eq!(ok.pre_register_timeout_ms, 300_000);
    let e = rr3_cli_parse(&a(&[
        "--manifest",
        "/m/d.toml",
        "--pre-register-timeout-ms",
        "300001",
    ]))
    .expect_err("超上界必须拒");
    assert!(e.contains("上限"), "报错须给出边界值: {e}");
}

/// 三值同钉：`restart_base_ms` / `pre_register_timeout_ms` / `watchdog_tick_ms`
/// 都从同一个 parse 出来，漂任何一个都会让集成测试的时间口径与生产不一致。
#[test]
fn watchdog_tick_bounds() {
    let ok = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--socket", "/tmp/x.sock"]),
        &env_none,
    )
    .unwrap();
    assert_eq!(
        ok.watchdog_tick_ms, 200,
        "默认 tick 必须与 USAGE/字段文档同口径"
    );
    let ok = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--watchdog-tick-ms", "20"]),
        &env_none,
    )
    .unwrap();
    assert_eq!(ok.watchdog_tick_ms, 20);
    let ok = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--watchdog-tick-ms", "3600000"]),
        &env_none,
    )
    .unwrap();
    assert_eq!(ok.watchdog_tick_ms, 3_600_000, "上界本身合法");
    let err = rr3_cli_parse_env(&a(&["--watchdog-tick-ms", "0"]), &env_none).unwrap_err();
    assert!(
        err.contains("忙循环"),
        "拒 0 的文案必须说清为什么不是夹成 1: {err}"
    );
    let err = rr3_cli_parse_env(&a(&["--watchdog-tick-ms", "3600001"]), &env_none).unwrap_err();
    assert!(err.contains("上限"), "拒超上界的文案必须给出边界值: {err}");
}

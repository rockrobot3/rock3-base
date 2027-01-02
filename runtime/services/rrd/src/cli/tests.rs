// SPDX-License-Identifier: Apache-2.0
//! rrd CLI 用例：参数形状（boot-role/路径/退避）与拒绝面——判据在解析层，
//! 不拉起进程。

use super::*;

use crate::registry::RR3_RESTART_BACKOFF;

fn a(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// 没有 env 覆盖时的那张"空表"：默认值断言全部按它跑，不碰进程环境
fn env_none(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

fn boot_role_verbatim() {
    // 各分支只关心 boot_role 的缺省与透传，统一带 --manifest 满足装配面必选门
    let dflt = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &env_none).unwrap();
    assert_eq!(
        dflt.boot_role, "resident",
        "默认必须是 resident（与夹具不传 RR3_SIM_PEER_ROLE 时的回落一致）"
    );
    // 原样透传：不做大小写归一、不裁剪、不映射
    for role in ["abort", "go_silent", "publish_once", "SOME-UNKNOWN-role"] {
        let got = rr3_cli_parse_env(
            &a(&["--manifest", "/m/d.toml", "--boot-role", role]),
            &env_none,
        )
        .unwrap();
        assert_eq!(
            got.boot_role, role,
            "rrd 不校验 role 取值，必须逐字进 cfg（{role} 被改写就是它在替夹具做主）"
        );
    }
}

fn boot_role_rejections() {
    // 空值拒，且文案要点名开关与理由
    let e = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--boot-role", ""]),
        &env_none,
    )
    .unwrap_err();
    assert!(
        e.contains("--boot-role") && e.contains("不得为空") && e.contains("用法"),
        "报错要点名开关、理由与用法: {e}"
    );
    // 缺值走 need_value 的同一条口径（`--boot-role` 是最后一个参数）
    let e =
        rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml", "--boot-role"]), &env_none).unwrap_err();
    assert!(
        e.contains("--boot-role 缺参数") && e.contains("用法"),
        "{e}"
    );
    // 疑似开关的值不当 role 吞下（否则后面那个真开关就被吃了，与 need_path_value 同形）
    let e = rr3_cli_parse_env(
        &a(&[
            "--manifest",
            "/m/d.toml",
            "--boot-role",
            "--socket",
            "/tmp/x.sock",
        ]),
        &env_none,
    )
    .unwrap_err();
    assert!(
        e.contains("--boot-role 缺参数") && e.contains("--socket"),
        "必须点名被误当值的开关: {e}"
    );
}

/// help 是控制动作：在 parse 之前由 main 裁决（打印用法并以 0 退出），不进解析循环
/// ——混进循环会被装配面必选门当"缺装配面"拒掉，`rrd --help` 打印用法后非 0 退出。
#[test]
fn help_flag_control() {
    for args in [
        a(&["--help"]),
        a(&["-h"]),
        a(&["--profile", "/p.toml", "--help"]),
    ] {
        assert!(rr3_cli_wants_help(&args), "{args:?} 应识别为 help");
    }
    assert!(!rr3_cli_wants_help(&a(&["--profile", "/p.toml"])));
    assert!(!rr3_cli_wants_help(&a(&[])));
    assert!(
        rr3_cli_usage().contains("用法: rrd") && rr3_cli_usage().contains("--help"),
        "用法文本须自述 help 开关"
    );
    // 解析层不再收 help：绕过 main 直调 parse 按未知选项报错，不静默吞掉
    let e = rr3_cli_parse(&a(&["--help"])).expect_err("help 不属配置解析");
    assert!(e.contains("未知选项 --help"), "{e}");
}

mod defaults;
mod doors;
mod numeric;
mod socket;

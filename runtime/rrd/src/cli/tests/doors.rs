// SPDX-License-Identifier: Apache-2.0
//! 装配后门与 profile/contracts 门：叠加层、顺序与互斥拒绝。

use super::*;

#[test]
fn overlay_keep_order() {
    let cfg = rr3_cli_parse_env(
        &a(&[
            "--topics-overlay",
            "/tmp/sim-topics.toml",
            "--manifest",
            "/m/b.toml",
            "--manifest",
            "/m/a.toml",
        ]),
        &env_none,
    )
    .unwrap();
    assert_eq!(cfg.overlay, Some(PathBuf::from("/tmp/sim-topics.toml")));
    assert_eq!(
        cfg.manifests,
        vec![PathBuf::from("/m/b.toml"), PathBuf::from("/m/a.toml")]
    );
}

/// `--profile`（0.0.2 Q3）：显式值原样携带、与叠加层可并存、路径口径与其它路径开关一致。
/// "缺省 None 即后门路径"的旧读法随装配面必选门（基-23）作废：None 只有在
/// manifests 非空（--manifest 后门）时才合法，纯 None 由双缺拒用例钉住。
#[test]
fn profile_door_overlay() {
    let cfg = rr3_cli_parse_env(
        &a(&[
            "--topics-overlay",
            "/tmp/sim-topics.toml",
            "--profile",
            "/root/profiles/default.toml",
        ]),
        &env_none,
    )
    .unwrap();
    assert_eq!(
        cfg.profile,
        Some(PathBuf::from("/root/profiles/default.toml"))
    );
    // 缺值 / 疑似开关的值：路径开关共用同一条口径
    let e = rr3_cli_parse(&a(&["--profile"])).expect_err("缺参数必须报错");
    assert!(e.contains("--profile 缺参数") && e.contains("用法"), "{e}");
    let e =
        rr3_cli_parse(&a(&["--profile", "--socket", "/tmp/x.sock"])).expect_err("开关名不当值吞下");
    assert!(
        e.contains("--profile 缺参数") && e.contains("--socket"),
        "{e}"
    );
}

/// 同给当场拒（Q3 裁定细则）：两参数不管谁先谁后，parse 处即非 0 退出，
/// 不留"谁赢"的歧义。文案要点名两个开关与裁定出处。
#[test]
fn profile_rej_orders() {
    for args in [
        a(&[
            "--profile",
            "/root/profiles/default.toml",
            "--manifest",
            "/m/x.toml",
        ]),
        a(&[
            "--manifest",
            "/m/x.toml",
            "--profile",
            "/root/profiles/default.toml",
        ]),
    ] {
        let e = rr3_cli_parse(&args).expect_err("同给必须拒");
        assert!(
            e.contains("--profile 与 --manifest 不得同给")
                && e.contains("Q3")
                && e.contains("用法"),
            "报错要点名两个开关与裁定出处: {e}"
        );
    }
}

/// 装配面必选门（基-23，L-31 的出口）：`--profile` 与 `--manifest` 都不给即拒——
/// 否则装载门整体被跳过（daemon None 臂空 hal_bindings 空降级集，十条校验一个
/// 判定位都不跑而 rrd 退出码 0）。拒在 parse 处非 0 退出；文案要点名两个开关、
/// 为什么（装载门整体不跑）与用法。
#[test]
fn assembly_flag_rej() {
    for args in [
        a(&[]),
        a(&["--socket", "/tmp/x.sock"]),
        a(&["--boot-role", "x"]),
    ] {
        let e = rr3_cli_parse_env(&args, &env_none).expect_err("双缺必须拒");
        assert!(
            e.contains("启动缺装配面")
                && e.contains("--profile")
                && e.contains("--manifest")
                && e.contains("装载门整体不跑")
                && e.contains("基-23")
                && e.contains("用法"),
            "报错要点名开关、理由与用法: {e}"
        );
    }
    // 两面各给其一必须收（门不拦合法路径）：正门/后门各验一次
    assert!(rr3_cli_parse(&a(&["--profile", "/p.toml"])).is_ok());
    assert!(rr3_cli_parse(&a(&["--manifest", "/m.toml"])).is_ok());
}

/// `--contracts`（0.0.2 T5）：默认 None（编译期仓内路径）、显式值原样携带、
/// 路径口径与其它路径开关同族（缺参数 / `-` 开头值都拒）。
#[test]
fn contracts_flag_rules() {
    let dflt = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &env_none).unwrap();
    assert_eq!(
        dflt.contracts, None,
        "不带 --contracts 就是仓内编译期路径，默认值必须为 None"
    );
    let cfg = rr3_cli_parse_env(
        &a(&[
            "--manifest",
            "/m/d.toml",
            "--contracts",
            "/usr/lib/rockrobot3/contracts",
        ]),
        &env_none,
    )
    .unwrap();
    assert_eq!(
        cfg.contracts,
        Some(PathBuf::from("/usr/lib/rockrobot3/contracts")),
        "装机口径：包内契约目录"
    );
    let e = rr3_cli_parse(&a(&["--contracts"])).expect_err("缺参数必须报错");
    assert!(
        e.contains("--contracts 缺参数") && e.contains("用法"),
        "{e}"
    );
    let e = rr3_cli_parse(&a(&["--contracts", "--socket", "/tmp/x.sock"]))
        .expect_err("开关名不当值吞下");
    assert!(
        e.contains("--contracts 缺参数") && e.contains("--socket"),
        "{e}"
    );
}

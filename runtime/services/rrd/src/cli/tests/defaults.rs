// SPDX-License-Identifier: Apache-2.0
//! 缺省值、环境覆盖与生产入口常量的钉数。

use super::*;

#[test]
fn defaults_constants() {
    // 装配面必选门（基-23）后"纯缺省"不再可解析：本用例只关心与装配面无关的
    // 默认值，走 --profile 正门满足必选门（manifests 缺省空断言由它保住）
    let cfg = rr3_cli_parse_env(
        &a(&["--profile", "/root/profiles/reference/default.toml"]),
        &env_none,
    )
    .unwrap();
    // M-6：原来这里还有一行 `assert_eq!(cfg.socket, rr3_default_socket(&env_none))`，
    // 两边同走一个函数、恒真（自证），删掉。真正起锚作用的是下面与契约常量的对账。
    assert_eq!(
        rr3_default_socket(&env_none).unwrap(),
        PathBuf::from(RR3_UDS_PATH_DEFAULT)
    );
    assert_eq!(cfg.overlay, None);
    assert!(cfg.manifests.is_empty());
    assert_eq!(
        (
            cfg.restart_base_ms,
            cfg.pre_register_timeout_ms,
            cfg.watchdog_tick_ms
        ),
        (1000, 3000, 200)
    );
}

/// `--boot-role`（E-6）：默认 `resident`、**原样透传不解释**、空值必拒。
/// 为什么拒空值而不是让子进程去报："未知 RR3_SIM_PEER_ROLE: " 后面跟一个空名字，
/// 那条失败查不出来源（是参数丢了？还是解析成了空串？），而 CLI 拒一次就点名到位。
/// 为什么**不**校验取值：role 的合法集是夹具 `sim_peer` 的约定，不是守护进程的契约——
/// rrd 校验它就要跟着夹具新增的脚本一起改（第二处真值），而且真设备模块根本不读这个变量。
#[test]
fn boot_pass_verbatim() {
    boot_role_verbatim();
    boot_role_rejections();
}

/// `--machine`（ADR-0034 裁定 3）：缺省 None（用装配单 machine），给定则原样进
/// cfg；空值/疑似开关/含路径分隔符一律拒。
#[test]
fn machine_override_parse() {
    let dflt = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &env_none).unwrap();
    assert_eq!(dflt.machine, None, "缺省不得预填机型名");
    let over = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--machine", "pi4b-host-esp32s3"]),
        &env_none,
    )
    .unwrap();
    assert_eq!(over.machine.as_deref(), Some("pi4b-host-esp32s3"));
    for bad in ["", "--socket", "../escape", "a/b"] {
        let e = rr3_cli_parse_env(
            &a(&["--manifest", "/m/d.toml", "--machine", bad]),
            &env_none,
        )
        .unwrap_err();
        assert!(e.contains("--machine"), "{e}");
    }
}

/// env 覆盖必须生效（rrd 与模块用同一个 env 键找总线，spec §4）——但覆盖的是**注入的表**：
/// 本文件里没有任何 `set_var`，进程环境从头到尾没被碰过，因此也不需要串行化锁。
#[test]
fn def_socket_bus_env() {
    let injected =
        |k: &str| Ok((k == RR3_BUS_PATH_ENV).then(|| "/tmp/rr3-m2-env.sock".to_string()));
    let cfg = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &injected).unwrap();
    assert_eq!(cfg.socket, PathBuf::from("/tmp/rr3-m2-env.sock"));
    // 命令行显式给值时压过 env
    let overridden = rr3_cli_parse_env(
        &a(&[
            "--manifest",
            "/m/d.toml",
            "--socket",
            "/tmp/rr3-m2-order.sock",
        ]),
        &injected,
    )
    .unwrap();
    assert_eq!(overridden.socket, PathBuf::from("/tmp/rr3-m2-order.sock"));
}

/// 默认值的来源必须是**注入的参数**，不是进程环境：本用例全程不 `set_var`，
/// 所以它与其它用例并行时既不会污染别人也不会读到别人的值——ENV_LOCK 因此不再需要。
#[test]
fn def_socket_comes_env() {
    let injected =
        |k: &str| Ok((k == RR3_BUS_PATH_ENV).then(|| "/tmp/rr3-m2-inject.sock".to_string()));
    let cfg = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &injected).unwrap();
    assert_eq!(cfg.socket, PathBuf::from("/tmp/rr3-m2-inject.sock"));
    // 表里没有这个键 → 回落契约常量（两条分支各自可达，不是一律吞注入值）
    let none = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &env_none).unwrap();
    assert_eq!(none.socket, PathBuf::from(RR3_UDS_PATH_DEFAULT));
}

/// 生产入口的默认值仍然来自**进程环境**（spec §4：rrd 与模块共用同一个 env 键）。
/// 只读不写，所以这条也不依赖任何串行化锁；它钉住"委托没写反"，防止
/// `rr3_cli_parse` 被悄悄改成"常量默认值"而没人发现。
#[test]
fn production_entry_env() {
    let from_parse = rr3_cli_parse(&a(&["--manifest", "/m/d.toml"])).unwrap();
    let from_reader = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &|k| {
        rr_ipc::rr3_bus_env(std::env::var_os(k))
    })
    .unwrap();
    assert_eq!(from_parse, from_reader);
    match std::env::var(RR3_BUS_PATH_ENV) {
        Ok(v) => assert_eq!(
            from_parse.socket,
            PathBuf::from(v.trim()),
            "env 设了值就必须照它来"
        ),
        Err(_) => assert_eq!(from_parse.socket, PathBuf::from(RR3_UDS_PATH_DEFAULT)),
    }
}

/// env 读口坏值必须上抛（不静默回落缺省总线）：生产入口经 rr-ipc 单一裁决产出同形
/// `Err`，解析原样带出拒因；坏 env 下连显式 `--socket` 也先拒（启动即听得到坏配置）。
#[test]
fn def_socket_env_err() {
    let bad = |_: &str| {
        Err("环境变量 RR3_BUS_PATH 已设置但为空或非 UTF-8（拒绝回落缺省总线路径）".to_string())
    };
    let e = rr3_cli_parse_env(&a(&["--manifest", "/m/d.toml"]), &bad).unwrap_err();
    assert!(
        e.contains(RR3_BUS_PATH_ENV) && e.contains("拒绝回落"),
        "{e}"
    );
    let e = rr3_cli_parse_env(
        &a(&["--manifest", "/m/d.toml", "--socket", "/tmp/x.sock"]),
        &bad,
    )
    .unwrap_err();
    assert!(e.contains(RR3_BUS_PATH_ENV), "{e}");
}

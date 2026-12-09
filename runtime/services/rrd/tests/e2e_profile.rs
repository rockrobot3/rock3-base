// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]
//! 装配单正门（`--profile`）的线级证据（0.0.2 方案 D2/T3，Q3 裁定；ADR-0009/0012）。
//!
//! 与 `profile.rs` 的 9 条单测分工：单测在库层钉解析/查册/缺格判定的**判定逻辑**
//! （真 rock3-contracts/capability/slots.toml + 夹具文本，库层不 spawn）；这里起**真 rrd 子进程**走
//! 完整装配链 → plan_boot 仲裁 → supervisor spawn，钉的是"环节接起来之后线上
//! 看得见的三件事"：
//! - P1 满配：enabled_slots 决定起谁——三条 spawn 行 + ctl.status 轮询到全 running；
//! - P2 缺格：缺格模块逐条点名"拒绝启动"、不 spawn，其余模块照常（缺格≠拒 boot，
//!   ADR-0009 同款"provides 留在可满足性宇宙、下游不连坐"语义）；
//! - P3 非法装配单：查册未命中 → bind 之前 fatal，非 0 退出、套接字无残迹。
//! - P4 环容量落数据（批N5 件二 F-30）：[runtime].log_ring_cap = 4 → `rr3.ctl.logs`
//!   恰回 4 行、最早一行已丢——环容量是装配单数据不是代码常量（512 编译期写死即红）。
//! - P5 rrd 自身日志落盘（批N5 件二笔2，§17 运维留痕同轨判据）：第一世日志 append 进
//!   `<socket>.log/rrd.log`；SIGKILL 掉 rrd 后同 socket 重启第二世，启动回填文件尾
//!   进环 → `rr3.ctl.logs` 取得到**第一世独有**的收尸行（独有性是判据核心：spawn/
//!   装配单行两世同文，判不了"行来自崩溃前的文件"）。
//! - P6 独占 bind 与共享取证面归属（批609）：活实例在听时第二实例在 bind 处被拒，
//!   且一行都不写进活实例的 `rrd.log`——落盘通道必须在取得端点所有权之后才开。
//!
//! 三条口径（与 `e2e_spawn_restart.rs` 同源，不重复论证）：
//! 1. **tick 必传小值**（`E2E_TICK_MS`）：supervisor 的扫尸节拍复用 `--watchdog-tick-ms`，
//!    安静 tick 会让 boot 用例的收尸永不发生；
//! 2. 夹具装机布局 `<root>/profiles/<机>.toml` + `<root>/modules/<名>/module.toml`
//!    与 0.0.2 T5 deb 打包同一布局——本文件同时是"装配单按装机布局能跑通"的证据；
//! 3. role 走默认 `resident`（不传 `--boot-role`）：夹具注册后按 heartbeat 喂狗常驻，
//!    rrd 被 drop 杀掉后夹具按 EOF 自退（S5 的同一条理据，不留孤儿）。

mod support;

#[path = "e2e_profile/full.rs"]
mod full;
#[path = "e2e_profile/sink.rs"]
mod sink;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use rr_ipc::{rr3_body_split, Rr3PayloadType};
use serde_json::json;

use support::*;

/// 满配装配单（P1/P2/P3 的底稿）：三个格位各绑一件、bindings 与 enabled_slots 互认领。
/// 格位名取自真 `rock3-contracts/capability/slots.toml`（act.servo / power.charger / cognition.llm）——
/// 查册真值与 CI 全集层同源，夹具不得自造格位。`[os]` 段运行期不读（ADR-0012 裁定 3），
/// 放在这里恰恰是为了证明"带着它也能过"。schema_version=2 起三新段必填
///（[platform]/[supplies]/[slots]，ADR-0018 修订 1）；present 只声明 bindings 用的
/// 非 base 格位——P2 删 binding 行后 power.charger 仍 declared present，缺格判定照走注入缺。
/// schema_version=3 起 [[pin]] 进场（增补轮六批N1）——本夹具不声明 [pins]，
/// 校验②只记 role_missing 非致命，boot 照常。schema_version=4 起 [supplies.budget]
/// 必填（批N2 校验⑩ 分母）——host 档合法不适用显式写，boot 照常。schema_version=5
/// 起 [runtime] 必填（批N5 件二 F-30）——log_ring_cap 进场，P4 换小容量钉环判据。
const GOOD: &str = concat!(
    include_str!("../src/testdata/profile_host_prefix.toml"),
    r#"
[slots]
present = ["act.servo", "power.charger", "cognition.llm"]

"#,
    include_str!("../src/testdata/mod3_bindings_enabled.toml"),
);

/// 模块 manifest 模板：身份（name）来自目录名，entry 占位在落盘前替换为 sim_peer
/// 构建产物的绝对路径（与 `rr3_fixture_manifest` 同一条"占位符永不上线"的纪律）。
/// publishes 留空：本文件不走叠加层，生产主题集下空 publishes 是唯一不撞
/// "未注册主题"注册门的形状；subscribes 的 rr3-runtime/module/state 是内建命名空间。
/// heartbeat(200) < watchdog(1000)：resident 按 200ms 喂狗，20ms tick 的扫描不会误判死。
const MANIFEST_TEMPLATE: &str = r#"[manifest]
schema_version = 1
name = "@NAME@"
version = "0.0.1"
type = "module"
lang = "rust"
entry = "@ENTRY@"

[events]
publishes = []
subscribes = ["rr3-runtime/module/state"]

[resources]
restart_policy = "always"
start_priority = 40

[health]
heartbeat_ms = 200
watchdog_timeout_ms = 1000
"#;

/// 接线档底稿单一真值（`src/testdata/wiring_bottom.toml`，support/e2e 各装机档与
/// profile.rs 测试区同一底稿）：装载期校验⑦要求装机档必在——vcc/gnd-only 单线组
///（net=rail5v 在装配单域在册），对 [[pin]] 增删免疫。
const WIRING: &str = include_str!("../src/testdata/wiring_bottom.toml");

/// 装机布局夹具：`<root>/profiles/<机>.toml` + `<root>/modules/<名>/module.toml`。
/// Drop 清整树——守卫口径与 `SimManifest` 同一条教训：断言 panic 后 /tmp 不许留残迹。
struct Root {
    dir: PathBuf,
}

impl Root {
    fn new(tag: &str) -> Root {
        let dir =
            std::env::temp_dir().join(format!("rr3-profile-e2e-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir); // pid 复用留下的上次残根不许干扰本次
        std::fs::create_dir_all(dir.join("profiles")).expect("建 profiles 目录");
        Root { dir }
    }

    /// 落一份装配单。三个用例各写各的变形，文件名统一 default.toml——
    /// 解析只看内容不看名字，<root>/profiles/ 这一级才是 modules-root 的定位依据。
    fn write_profile(&self, text: &str) -> PathBuf {
        let p = self.dir.join("profiles").join("default.toml");
        std::fs::write(&p, text).expect("写装配单");
        // 同批 stage 接线档（rock3-hardware/machines/<machine>.toml，rr3_wiring_path
        // 推导的同一布局）：装载期校验⑦要求装机档必在
        let w = self
            .dir
            .join("hardware")
            .join("machines")
            .join("default.toml");
        std::fs::create_dir_all(w.parent().unwrap()).expect("建 hardware 目录");
        std::fs::write(&w, WIRING).expect("写接线档");
        p
    }

    /// 落一个模块目录 + manifest。**必须每个用例都落全三件**（连缺格用例的 rr3-pb）：
    /// P2 要证明的是"manifest 在、job 装了、boot 队列跳过它"——少了 manifest 就退化成
    /// 另一条"manifest 读取失败"的失败路径，钉不住缺格语义。
    fn write_module(&self, name: &str) {
        let text = MANIFEST_TEMPLATE
            .replace("@NAME@", name)
            .replace("@ENTRY@", env!("CARGO_BIN_EXE_sim_peer"));
        let dir = self.dir.join("modules").join(name);
        std::fs::create_dir_all(&dir).expect("建模块目录");
        std::fs::write(dir.join("module.toml"), text).expect("写模块 manifest");
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 一问一答拉一次 ctl.status 快照：(module, phase) 列表。
/// ctl 连接不注册也能得到应答（e2e_ctl 的口径），应答后连接即被收掉——轮询就开新连接。
/// 为什么轮询 ctl.status 而不是等 running 广播：本文件的测试连接不注册，unregistered
/// 连接收不到广播；fresh 连接一问一答是与到达序无关的唯一读法。
fn rr3_status(rrd: &RrdTest) -> Vec<(String, String)> {
    let mut c = rrd.rr3_connect();
    rr3_send(&mut c, &rr3_rpc_frame("rr3.ctl.status", 1, json!({}), 0));
    let f = rr3_read_where(&mut c, "ctl.status 应答", |f| {
        rr3_body_split(&f.payload)
            .map(|(ty, _)| ty == Rr3PayloadType::Response)
            .unwrap_or(false)
    });
    let v = rr3_json_of(&f);
    v["result"]["modules"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .map(|m| {
                    (
                        m["name"].as_str().unwrap_or_default().to_string(),
                        m["phase"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// P2 — 缺格：enabled_slots 声明的 power.charger 没有指向 rr3-pb 的 binding → 逐条点名
/// "拒绝启动"、boot 队列跳过；pa/pc 照常起（缺格≠拒 boot，不连坐）。
#[test]
fn miss_slot_name_boot() {
    let root = Root::new("missing");
    for name in ["rr3-pa", "rr3-pb", "rr3-pc"] {
        root.write_module(name);
    }
    // 只删 bindings 里的 power.charger 一行：enabled_slots 的 rr3-pb 声明还在 → 缺格判定命中它。
    // （删 enabled_slots 侧则是另一条路径：binding 未被认领 = 结构不自洽 = 致命，库层单测已钉。）
    let profile = root.write_profile(&GOOD.replace("\"power.charger\" = \"rr3-pb\"\n", ""));
    // env 显式钉 sim 探针（同 prof-full：缺格来自被删的 binding，不由探测缺引入——
    // 若默认恒缺会把 pa/pc 也一起判缺，用例语义被污染）。
    let mut rrd = RrdTest::rr3_start_profile_env(
        "prof-missing",
        &profile,
        E2E_TICK_MS,
        &[("RR3_PROBE", "sim")],
    );

    // 缺格点名在监听行之后（取得端点所有权后统一播报），到达序与 spawn 行无关——内容判据。
    rrd.rr3_wait_log("拒绝启动 rr3-pb：缺格 power.charger");

    // 其余两件照常走完整 boot（entry 回显的断言 P1 已钉，这里只认"起过的是谁"）。
    rrd.rr3_wait_log("spawn rr3-pa pid=");
    rrd.rr3_wait_log("spawn rr3-pc pid=");

    // 否定断言：rr3-pb 确实一个进程都没起。needle 选 `spawn rr3-pb pid=`——
    // `rr3-pb` 不是 `rr3-pa`/`rr3-pc` 的子串，不会被同伴的 spawn 行顶掉。
    rrd.rr3_assert_no_log("spawn rr3-pb pid=", Duration::from_millis(300));
}

/// P3 — 非法装配单：enabled_slots 引用未在册格位（sensor.wifi 不在 rock3-contracts/capability/slots.toml，
/// 在册的是 net.wifi——差一个字符，恰好证明查册不是前缀匹配）→ 查册门在 bind 之前
/// 致命，非 0 退出、套接字无残迹。直接 Command 起 rrd：这一路连监听行都不会有，
/// `RrdTest` 的就绪等待根本等不到，管道收两端才是对的读法。
#[test]
fn unreg_no_residue() {
    let root = Root::new("unknown");
    // 只往 rr3-pc 的 enabled_slots 里**加**一个未在册格位：bindings 三条仍全部被认领，
    // 致命原因单一（未在册），不混入"binding 未被认领"的第二种错误。
    let profile = root.write_profile(&GOOD.replace(
        "rr3-pc = [\"cognition.llm\"]",
        "rr3-pc = [\"cognition.llm\", \"sensor.wifi\"]",
    ));
    let socket = rr3_test_sock("prof-unknown");
    let _ = std::fs::remove_file(&socket);

    let out = Command::new(env!("CARGO_BIN_EXE_rrd"))
        .arg("--socket")
        .arg(&socket)
        .arg("--profile")
        .arg(&profile)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("起 rrd 失败");

    assert!(
        !out.status.success(),
        "查册未命中必须非 0 退出；stdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("enabled_slots 模块 rr3-pc 的格位 sensor.wifi 未在册"),
        "致命文案必须点名未在册的格位: {stderr}"
    );
    assert!(
        !socket.exists(),
        "装配链致命发生在 bind 之前，套接字不得留残迹"
    );
}

/// P4 — 环容量落数据（批N5 件二 F-30）：`[runtime].log_ring_cap = 4` → 日志环只留
/// 最后 4 行。判据两截：`rr3.ctl.logs` 恰回 4 行（容量来自装配单——若还是编译期
/// 512 兜底，这里会是 boot 期全部 ~9 行）；最早一行（装配单已加载）已被丢（环形
/// 语义：满则丢最旧，不是"到顶即停"）。boot 自身 ≥9 行（装配单已加载/容量定格/
/// 缺角色×3/监听/三条 spawn）保证两截都判得到，等待点钉在第三条 spawn 行——
/// 缺角色点名在 spawn 之前（bind 之后立即打），到达序无歧义。
#[test]
fn log_cap_ctl_logs() {
    let root = Root::new("cap");
    for name in ["rr3-pa", "rr3-pb", "rr3-pc"] {
        root.write_module(name);
    }
    let profile = root.write_profile(&GOOD.replace("log_ring_cap = 512", "log_ring_cap = 4"));
    let mut rrd =
        RrdTest::rr3_start_profile_env("prof-cap", &profile, E2E_TICK_MS, &[("RR3_PROBE", "sim")]);
    for name in ["rr3-pa", "rr3-pb", "rr3-pc"] {
        rrd.rr3_wait_log(&format!("spawn {name} pid="));
    }

    let mut ctl = rrd.rr3_connect();
    rr3_send(&mut ctl, &rr3_rpc_frame("rr3.ctl.logs", 2, json!({}), 0));
    let f = rr3_read_where(&mut ctl, "ctl.logs 应答", |fr| {
        rr3_body_split(&fr.payload)
            .map(|(ty, _)| ty == Rr3PayloadType::Response)
            .unwrap_or(false)
    });
    let v = rr3_json_of(&f);
    let lines = v["result"]["lines"]
        .as_array()
        .expect("logs 应带 result.lines");
    let joined: Vec<&str> = lines.iter().filter_map(|l| l.as_str()).collect();
    assert_eq!(
        joined.len(),
        4,
        "环容量 = 装配单 [runtime].log_ring_cap = 4，ctl.logs 必须恰回 4 行: {joined:?}"
    );
    assert!(
        !joined.iter().any(|l| l.contains("装配单已加载")),
        "最早的装配单行必须已被环形淘汰（满则丢最旧）: {joined:?}"
    );
}

/// P6 — 独占 bind 与共享取证面归属（批609）：活实例在听时，第二实例必须在 bind 处
/// 被拒，且**一行都不写进活实例的 `<socket>.log/rrd.log`**。旧序在 bind 之前就开
/// 落盘通道：第二实例的启动播报会混进活实例日志（文件超 2MiB 时还会被它轮转掉，
/// 活实例的崩溃取证面就此断代）。三层判据：非 0 退出且文案点名；活实例照常应答；
/// 共享日志里"启动摘要"恰一行（第一实例的）。
#[test]
fn bind_exclusive_log_owner() {
    let root = Root::new("excl");
    for name in ["rr3-pa", "rr3-pb", "rr3-pc"] {
        root.write_module(name);
    }
    let profile = root.write_profile(GOOD);
    // 落盘目录残根：append 不 truncate，pid 复用（实测 12-03 旧轮与本轮同号 43143）
    // 会把上一轮的启动块带进判据面——本用例判"共享日志里恰一行启动摘要"，必须从
    // 空取证面起步（与 P5 `stage_sink` 同一条清理纪律；清在起第一实例之前，
    // 不影响"活实例的日志跨实例保留"这一被测语义）。
    let _ = std::fs::remove_dir_all(rr3_test_log_dir(&rr3_test_sock("prof-excl")));
    let mut rrd =
        RrdTest::rr3_start_profile_env("prof-excl", &profile, E2E_TICK_MS, &[("RR3_PROBE", "sim")]);
    // `rr3_log` 的落盘臂先于 stdout：这一行可见时，第一实例的摘要已在文件里。
    rrd.rr3_wait_log("启动摘要");

    let out = Command::new(env!("CARGO_BIN_EXE_rrd"))
        .arg("--socket")
        .arg(&rrd.socket)
        .arg("--profile")
        .arg(&profile)
        .args(["--watchdog-tick-ms", &E2E_TICK_MS.to_string()])
        .env("RR3_PROBE", "sim")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("起第二实例");
    assert!(
        !out.status.success(),
        "第二实例必须非 0 退出；stdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("禁止双实例启动"),
        "拒启文案必须点名双实例: {stderr}"
    );
    let second_out = String::from_utf8_lossy(&out.stdout);
    assert!(
        !second_out.contains("启动摘要"),
        "第二实例不得播报摘要（播报在取得端点所有权之后）: {second_out}"
    );
    assert!(rrd.socket.exists(), "拒绝不得动活实例的端点文件");
    // 一问一答能完成 = 端点与执行面都在活实例手里（被接管时无人应答，读超时 panic）。
    let _ = rr3_status(&rrd);

    let log = rrd_log_text(&rrd.socket);
    assert_eq!(
        log.matches("启动摘要").count(),
        1,
        "第二实例不得把自己的启动播报写进活实例日志:\n{log}"
    );
    // 独占探测本身也是一条连接：客户端 connect 后立即退出，macOS 对已断开的
    // UNIX socket 设写超时返回 EINVAL、Linux 读首帧得 EOF——两种都必须按
    // "对端已走"静默收尾，不能把正常形状写成连接故障（批730）。
    for noise in ["set_write_timeout 失败", "首帧读取失败"] {
        assert!(
            !log.contains(noise),
            "探测连接是正常形状，活实例日志不得出现连接错误 {noise}:\n{log}"
        );
    }
}

/// `<socket>.log/rrd.log`：派生走 support 的单一真值（与 rrd 落盘同形）。
fn rrd_log_text(socket: &Path) -> String {
    let p = rr3_test_log_dir(socket).join("rrd.log");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读 {} 失败: {e}", p.display()))
}

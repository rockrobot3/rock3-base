// SPDX-License-Identifier: Apache-2.0
//! manifest 文本入口与主题契约交叉校验的单测。

use super::*;
use crate::topics::rr3_topic_parse;

const CONTRACT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../rock3-contracts/messaging/topics.toml"
));
const OVERLAY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/sim-topics.toml"
));

fn merged() -> crate::topics::Rr3TopicSet {
    rr3_topic_parse(CONTRACT)
        .rr3_topic_merge(&rr3_topic_parse(OVERLAY))
        .expect("夹具叠加层不该撞名")
}

fn sima(publishes: &str, hb: u64, wd: u64) -> String {
    format!(
        r#"[manifest]
schema_version = 1
name = "rr3-sima"
version = "0.0.1"
type = "module"
lang = "rust"
entry = "/usr/bin/sim_peer"

[events]
publishes = ["{publishes}"]
subscribes = ["rr3-runtime/module/state"]

[resources]
restart_policy = "always"

[health]
heartbeat_ms = {hb}
watchdog_timeout_ms = {wd}
"#
    )
}

fn interact_manifest(publishes: &str, subscribes: &str) -> String {
    format!(
        r#"[manifest]
schema_version = 1
name = "rr3-interact"
version = "0.0.1"
type = "module"
lang = "rust"
entry = "/usr/bin/rr3-interact"

[events]
publishes = [{publishes}]
subscribes = [{subscribes}]

[resources]
restart_policy = "always"

[health]
heartbeat_ms = 200
watchdog_timeout_ms = 1000
"#
    )
}

/// 只在叠加层里的 topic：合并后放行，未合并按未注册主题拒
#[test]
fn overlay_merged() {
    let base = rr3_topic_parse(CONTRACT);
    let r1 = rr3_manifest_chk(&sima("rr3-sima/ping/state", 200, 1000), &base);
    assert!(
        r1.errors.iter().any(|e| e.contains("未注册主题")),
        "{:?}",
        r1.errors
    );

    let r2 = rr3_manifest_chk(&sima("rr3-sima/ping/state", 200, 1000), &merged());
    assert!(r2.ok(), "合并后必须放行: {:?}", r2.errors);
}

/// 叠加层不放行越权与健康规则（只扩主题名，不放宽判定）
#[test]
fn overlay_membership() {
    let r = rr3_manifest_chk(&sima("rr3-simb/pong/state", 200, 1000), &merged());
    assert!(
        r.errors.iter().any(|e| e.contains("越权主题")),
        "{:?}",
        r.errors
    );

    let r2 = rr3_manifest_chk(&sima("rr3-sima/ping/state", 200, 200), &merged());
    assert!(
        r2.errors
            .iter()
            .any(|e| e.contains("heartbeat_ms(200) 必须小于 watchdog_timeout_ms(200)")),
        "{:?}",
        r2.errors
    );
}

/// 判活窗口值域与 rrd 运行期同口径：0/超 1h 在 CI 文本门即拒，不等装机后才炸。
#[test]
fn health_range_checked() {
    let set = merged();
    let ok = rr3_manifest_chk(&sima("rr3-sima/ping/state", 200, 1000), &set);
    assert!(ok.ok(), "常规窗口必须放行: {:?}", ok.errors);
    let zero = rr3_manifest_chk(&sima("rr3-sima/ping/state", 0, 1000), &set);
    assert!(
        zero.errors
            .iter()
            .any(|e| e.contains("health.heartbeat_ms(0) 应在 1..=3600000ms")),
        "{:?}",
        zero.errors
    );
    let over = rr3_manifest_chk(&sima("rr3-sima/ping/state", 200, 3_600_001), &set);
    assert!(
        over.errors
            .iter()
            .any(|e| e.contains("health.watchdog_timeout_ms(3600001) 应在 1..=3600000ms")),
        "{:?}",
        over.errors
    );
}

/// C14 申报面退役门（0.0.5 批J）：retired 主题不得被 publishes/rpc.exposes/subscribes
/// 申报引用；正常主题不受影响（contract 真值上跑，asr/text 与 dialog/turn 已显式 retired）
#[test]
fn retired_be_declared() {
    let set = rr3_topic_parse(CONTRACT);

    // 发布申报 → 拒并点名
    let r = rr3_manifest_chk(&interact_manifest("\"rr3-interact/asr/text\"", ""), &set);
    assert!(
        r.errors
            .iter()
            .any(|e| e.contains("retired 主题 rr3-interact/asr/text 不得被申报")),
        "{:?}",
        r.errors
    );

    // RPC 暴露申报（retired 主题不能过 rpc.exposes——用同一点名门）与订阅申报 → 拒
    let r = rr3_manifest_chk(&interact_manifest("", "\"rr3-interact/dialog/turn\""), &set);
    assert!(
        r.errors
            .iter()
            .any(|e| e.contains("events.subscribes 引用 retired 主题 rr3-interact/dialog/turn")),
        "{:?}",
        r.errors
    );

    // 正常主题申报不受退役门影响（号位保留语义：非 retired 的在册主题照常放行）
    let r = rr3_manifest_chk(
        &interact_manifest(
            "\"rr3-interact/face/expression\"",
            "\"rr3-runtime/module/state\"",
        ),
        &set,
    );
    assert!(r.ok(), "正常主题不得被误伤: {:?}", r.errors);
}

/// 空主题集 = 一条错误，不做后续校验
#[test]
fn empty_fail_closes() {
    let r = rr3_manifest_chk(
        &sima("rr3-sima/ping/state", 200, 1000),
        &crate::topics::Rr3TopicSet::default(),
    );
    assert_eq!(
        r.errors,
        vec!["主题集为空：拒绝校验任何 manifest（空注册表不是放行许可证）"]
    );
}

/// 新旧入口对同一份 fixture 必须给出逐字相同的报错（防搬运丢规则）
#[test]
fn new_old_repo_fixture() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rr3-sense.toml");
    let old = rr3_manifest_gate(&path);
    let text = std::fs::read_to_string(&path).unwrap();
    let new = rr3_manifest_chk(&text, &rr3_topic_parse(CONTRACT));
    assert!(old.ok(), "fixture 本该合规: {:?}", old.errors);
    assert_eq!(new.errors, old.errors);
}

/// 坏 manifest 的三类错误都必须由新入口点名具体字段（spec §9 的机器可验项）
#[test]
fn bad_mfts_name_field() {
    let m = merged();
    let missing =
        sima("rr3-sima/ping/state", 200, 1000).replace("restart_policy = \"always\"\n", "");
    assert!(rr3_manifest_chk(&missing, &m)
        .errors
        .iter()
        .any(|e| e.contains("缺少必填字段 resources.restart_policy")));

    let bad_policy = sima("rr3-sima/ping/state", 200, 1000).replace(
        "restart_policy = \"always\"",
        "restart_policy = \"sometimes\"",
    );
    assert!(rr3_manifest_chk(&bad_policy, &m)
        .errors
        .iter()
        .any(|e| e.contains("restart_policy 越界")));

    let hb_ge_wd = sima("rr3-sima/ping/state", 1000, 200);
    assert!(rr3_manifest_chk(&hb_ge_wd, &m)
        .errors
        .iter()
        .any(|e| e.contains("heartbeat_ms(1000) 必须小于 watchdog_timeout_ms(200)")));
}

/// 规则词形与文档正则一致（批638）：`atom_name` 与 `capability` 首段都不接受
/// 前导下划线——旧实现复用 `[a-z_]+` 把 `_foo` 放行，与 schema 文案
/// `^[a-z][a-z_]*$` / `^[a-z]+(\.[a-z_]+)+$` 不一致。
#[test]
fn rules_head_shape() {
    assert!(rr3_registry_check("atom_name", "led").is_empty());
    assert!(rr3_registry_check("atom_name", "led_ring").is_empty());
    assert!(
        !rr3_registry_check("atom_name", "_led").is_empty(),
        "atom_name 前导下划线必须拒"
    );
    assert!(rr3_registry_check("capability", "audio.capture").is_empty());
    assert!(rr3_registry_check("capability", "audio.capture_x").is_empty());
    assert!(
        !rr3_registry_check("capability", "audio_capture.x").is_empty(),
        "capability 首段不许下划线"
    );
    assert!(!rr3_registry_check("capability", "_audio.x").is_empty());
    assert!(!rr3_registry_check("capability", "audio").is_empty());
}

/// topics 文本门补齐 status（批638）：非串与越界都必须点名——set 面已 fail-closed，
/// 文本门原先完全不看 status（两道门不同口径）。
#[test]
fn topics_status_checked() {
    let owners = vec!["rr3-sima".to_string()];
    let mk = |status: &str| {
        format!(
            "[[topic]]\nname = \"rr3-sima/ping/state\"\nowner = \"rr3-sima\"\nkind = \"event\"\nstatus = {status}\n"
        )
    };
    assert!(
        rr3_topics_chk(&mk("\"retired\""), &owners).is_empty(),
        "合法三态必须放行"
    );
    assert!(
        rr3_topics_chk(&mk("\"\""), &owners).is_empty(),
        "空串 = 未标记，与 set 面同口径"
    );
    let errs = rr3_topics_chk(&mk("1"), &owners);
    assert!(
        errs.iter().any(|e| e.contains("status 非法")),
        "非串 status 必须点名: {errs:?}"
    );
    let errs = rr3_topics_chk(&mk("\"archived\""), &owners);
    assert!(
        errs.iter().any(|e| e.contains("status 非法")),
        "越界 status 必须点名: {errs:?}"
    );
}

/// 畸形但合法 TOML 的非表 `[[topic]]` 条目必须点名拒：原实现静默跳过，
/// 空表以外的畸形注册表可空洞通过文本门（fail-open）。
#[test]
fn topics_non_table_entry_rejected() {
    let owners = vec!["rr3-sima".to_string()];
    let errs = rr3_topics_chk("topic = [\"garbage\"]\n", &owners);
    assert!(
        errs.iter().any(|e| e.contains("必须是表")),
        "非表条目必须点名: {errs:?}"
    );
}

// SPDX-License-Identifier: Apache-2.0
//! 合并视图与查询面：逐条复验、保留字、排序、未在册回落、kind 拒绝与路径绝对化。

use super::*;

/// 合并后必须**逐条复验 topic 名、owner 与 kind**（Task 3 评审 DEFER→Task 5；kind 一支随
/// Task 6 批次补，`Rr3TopicSet::rr3_topic_kind` 就是为它加的访问器）：装载交出去的那张表，
/// 除了"两边各自合法"，还得保证生产条目一条不少、owner 与 kind 一字未改。复验范围到 kind
/// 为止（`stable`、`note` 不在主题集的视图里），别把这条读成全字段复验。
/// 断言取自 `rr3_topics_load` 的真实返回，而不是再拼一遍期望集合——去掉装载处的
/// 复验步骤本身不会让本测试变红（正确的 merge 造不出不自洽的表），它挡的是
/// merge 将来退化；装载处的复验是同一件事的 fail-closed 版本，kind 那一支的**反向**实证
/// 见 `contract_kind_rej`。
#[test]
fn merged_set_contract() {
    let (base_set, _) = rr3_topics_load(&contract(), None).expect("契约装载应成功");
    let (merged, _) = rr3_topics_load(&contract(), Some(&fixture_overlay())).expect("夹具应能合并");
    assert!(
        merged.rr3_topic_check().is_empty(),
        "{:?}",
        merged.rr3_topic_check()
    );
    for name in base_set.rr3_topic_names() {
        assert!(
            merged.rr3_topic_contains(&name),
            "合并后契约条目丢失: {name}"
        );
        assert_eq!(
            merged.rr3_topic_owner(&name),
            base_set.rr3_topic_owner(&name),
            "契约 topic {name} 的 owner 被叠加层改写"
        );
        assert_eq!(
            merged.rr3_topic_kind(&name),
            base_set.rr3_topic_kind(&name),
            "契约 topic {name} 的 kind 被叠加层改写"
        );
    }
    // 叠加层新增的 owner 也必须进了这张表，否则"复验"会连合法新增一起否掉
    assert_eq!(
        merged.rr3_topic_owner("rr3-sima/ping/state").as_deref(),
        Some("rr3-sima")
    );
}

#[test]
fn reserved_detection() {
    assert!(rr3_topics_reserved("rr3-runtime/system/heartbeat"));
    assert!(rr3_topics_reserved("rr3-runtime/module/state"));
    assert!(!rr3_topics_reserved("rr3-sima/ping/state"));
    assert!(!rr3_topics_reserved(""));
}

/// `rr3_topic_names()` 承诺升序：契约文本是"按 owner 分组手写"的顺序，
/// 若实现退化成插入序，本测试的第一/最后一条断言就会红。
#[test]
fn names_not_file_order() {
    let (set, _) = rr3_topics_load(&contract(), None).expect("契约装载应成功");
    let names = set.rr3_topic_names();
    assert!(
        names.windows(2).all(|w| w[0] < w[1]),
        "主题名必须严格升序: {names:?}"
    );
    assert_eq!(
        names.first().map(String::as_str),
        Some("rr3-act/led/effect")
    );
    assert_eq!(
        names.last().map(String::as_str),
        Some("rr3-sentinel/diag/probe"),
        "升序末位随 0.0.7 批E append（rr3-sentinel > rr3-sense）演进"
    );
}

/// 不在册 topic 的 owner 是 None（rrd 靠这个返回值拒注册，不能给空串或 panic）
#[test]
fn unknown_has_no_owner() {
    let (set, _) = rr3_topics_load(&contract(), None).expect("契约装载应成功");
    assert_eq!(set.rr3_topic_owner("rr3-nobody/not/registered"), None);
    assert_eq!(
        set.rr3_topic_owner("rr3-sense/audio/pcm").as_deref(),
        Some("rr3-sense")
    );
}

fn base_topic_set() -> Rr3TopicSet {
    rr3_topic_parse(
        r#"schema_version = 1
[[owner]]
name = "rr3-sense"
[[topic]]
name = "rr3-sense/audio/pcm"
kind = "stream"
owner = "rr3-sense"
"#,
    )
}

fn tampered_topic_set() -> Rr3TopicSet {
    rr3_topic_parse(
        r#"schema_version = 1
[[owner]]
name = "rr3-sense"
[[topic]]
name = "rr3-sense/audio/pcm"
kind = "event"
owner = "rr3-sense"
"#,
    )
}

fn legit_topic_set() -> Rr3TopicSet {
    rr3_topic_parse(
        r#"schema_version = 1
[[owner]]
name = "rr3-sense"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-sense/audio/pcm"
kind = "stream"
owner = "rr3-sense"
[[topic]]
name = "rr3-sima/ping/state"
kind = "event"
owner = "rr3-sima"
"#,
    )
}

/// 复验必须连 **kind** 一起比（Task 5 评审 M-15）：`rr3_topic_check` 只问 kind
/// 在不在白名单里，不问它是不是契约原值——把契约某条 topic 的 kind 从 `stream` 改成
/// 另一个合法值 `event`，形状自检照样过，owner 也比得出"没变"，两条分支都抓不到。
/// 本用例刻意不走 `rr3_topics_load`（正确的 merge 造不出 kind 被改写的表），而是手写
/// 一对 rock3-base/merged 代表"merge 退化后的产物"，直接打复验函数；同一对输入里的合法新增
/// 对照组证明这条规则不会把"只加新 topic"一起否掉。
#[test]
fn contract_kind_rej() {
    let base = base_topic_set();
    // 退化 merge 的产物：名字与 owner 都没动，只把 kind 换成另一个白名单值
    let tampered = tampered_topic_set();
    assert!(
        tampered.rr3_topic_check().is_empty(),
        "用例前提：kind 换成 event 仍是合法值，形状自检抓不到（{:?}），只能靠复验抓",
        tampered.rr3_topic_check()
    );
    assert_eq!(
            reject_bad_merge(&base, &tampered).expect_err("契约 topic 的 kind 被改写必须拒"),
            vec![
                "契约 topic rr3-sense/audio/pcm 的 kind 被叠加层改写: Some(\"stream\") → Some(\"event\")"
                    .to_string()
            ],
            "必须点名 topic 与改写前后的两个 kind 值：写法与上面那条 owner 改写错误一致\
            （Debug 打在 Option 上，所以是 Some(...) 而不是裸引号串）"
        );
    // 对照组：只新增 topic、契约条目一字未动 —— 合法叠加层不得被误拒
    let legit = legit_topic_set();
    assert!(
        reject_bad_merge(&base, &legit).is_ok(),
        "合法新增不得被 kind 复验误拒: {:?}",
        reject_bad_merge(&base, &legit)
    );
}

/// 横幅凭证必须绝对：用**相对**叠加层路径调用解析入口，断言拿回的是绝对路径
/// 且指向同一份夹具；顺带钉住"装载入口本身不要求调用方先绝对化"。
/// （Windows 上 canonicalize 会带 `\\?\` verbatim 前缀，那仍是绝对路径，
/// `is_absolute()` 与等值比较都成立；Linux 生产侧就是干净的 `/abs/...`。）
#[test]
fn relative_absolute() {
    let abs = fixture_overlay();
    let cwd = std::env::current_dir().expect("测试进程必须有可查的 CWD");
    let rel = relativize(&abs, &cwd).expect("夹具路径必须能改写成相对形式");
    assert!(
        rel.is_relative(),
        "用例前提：喂进去的必须真是相对路径，收到 {rel:?}"
    );

    let got = rr3_topics_abs(&rel).expect("相对叠加层路径必须能解析");
    assert!(
        got.is_absolute(),
        "横幅凭证必须是绝对路径，否则内容依赖 CWD，收到 {got:?}"
    );
    assert_eq!(
        got,
        std::fs::canonicalize(&abs).unwrap(),
        "解析结果必须指向夹具本身"
    );

    let (set, added) = rr3_topics_load(&contract(), Some(&rel)).expect("相对路径必须能装载");
    assert_eq!(
        set.rr3_topic_names().len(),
        rr_registry::RR3_CONTRACT_TOPIC_COUNT + 3,
        "契约钉数 + 3 条叠加层夹具"
    );
    assert_eq!(added.len(), 3);
}

/// 解析不了的路径要如实报错，不许悄悄回显原词（否则路径绝对化形同虚设）
#[test]
fn unresolvable_echoing() {
    let e =
        rr3_topics_abs(Path::new("no-such-dir/rr3-nope.toml")).expect_err("不存在的路径必须报错");
    assert!(
        e.contains("无法解析为绝对路径") && e.contains("rr3-nope.toml"),
        "{e}"
    );
}

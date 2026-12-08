// SPDX-License-Identifier: Apache-2.0
//! 叠加层合并面：新增条目、owner/命名空间拒绝、空层与未登记层拒绝。

use super::*;

#[test]
fn overlay_adds_them() {
    let (set, added) =
        rr3_topics_load(&contract(), Some(&fixture_overlay())).expect("夹具应能合并");
    assert_eq!(
        set.rr3_topic_names().len(),
        rr_registry::RR3_CONTRACT_TOPIC_COUNT + 3,
        "契约钉数 + 3 条叠加层夹具"
    );
    assert_eq!(added.len(), 3);
    assert!(added.contains(&"rr3-sima/ping/state".to_string()));
    assert!(set.rr3_topic_contains("rr3-sima/ping/state"));
}

/// 撞名必须拒启动并点名条目。
/// 叠加层里的 topic 写成别人的命名空间（如 rr3-sima 声称 rr3-sense/audio/pcm）在
/// `read_set` 的形状自检那一步就会被"不在 owner 命名空间内"拦下；只有**自身形状合法**
/// 的叠加层（owner 与首段一致）才走得到 merge，进而被撞名规则点名——故这里用 rr3-sense。
#[test]
fn overlay_entry() {
    let ov = tmp_named(
        "conflict",
        r#"
[[owner]]
name = "rr3-sense"
[[topic]]
name = "rr3-sense/audio/pcm"
kind = "event"
owner = "rr3-sense"
"#,
    );
    assert_eq!(
        rr3_topics_load(&contract(), Some(&ov)).expect_err("撞名必须拒"),
        vec!["rr3-sense/audio/pcm".to_string()]
    );
}

/// 空叠加层 / owner 未登记的叠加层都必须拒，不得静默放行
#[test]
fn bad_rej_not_ignored() {
    let e1 = rr3_topics_load(
        &contract(),
        Some(&tmp_named("empty", "schema_version = 1\n")),
    )
    .expect_err("空叠加层必须拒");
    assert!(e1[0].contains("为空"), "{e1:?}");

    let e2 = rr3_topics_load(
        &contract(),
        Some(&tmp_named(
            "evil",
            "\n[[topic]]\nname = \"rr3-sima/ping/state\"\nkind = \"event\"\nowner = \"rr3-sima\"\n",
        )),
    )
    .expect_err("owner 未登记必须拒");
    assert!(e2.iter().any(|e| e.contains("owner 未登记")), "{e2:?}");
}

/// 叠加层里 owner 已登记、但 topic 首段不是该 owner —— 冒充别人的命名空间必须拒
/// （钉住 `rr3_topic_check` 的"不在 owner 命名空间内"分支）
#[test]
fn overlay_owner_ns_rej() {
    let ov = tmp_named(
            "crossns",
            "\n[[owner]]\nname = \"rr3-sima\"\n[[topic]]\nname = \"rr3-simb/hijack/state\"\nkind = \"event\"\nowner = \"rr3-sima\"\n",
        );
    let e = rr3_topics_load(&contract(), Some(&ov)).expect_err("冒充他人命名空间必须拒");
    assert!(
        e.iter()
            .any(|m| m.contains("不在 owner rr3-sima 命名空间内")),
        "必须点名越权的 topic，收到 {e:?}"
    );
}

/// 叠加层声明内建命名空间 `rr3-runtime/*` 的新条目必须被装载处拒掉并点名。
/// owner 写成 `rr3-runtime` 让这份叠加层**形状完全合法**（首段与 owner 一致、owner 已登记），
/// 故拦下它的只可能是保留命名空间规则，不是形状规则——两条规则各测各的。
///
/// 遗留 ③ 的另一半实证：喂进去的是**带 `..` 的相对原词**，而致命文案里的路径必须是
/// 规范化后的那一份（`rr3_overlay_abs`）。原先只有 `main.rs` 绝对化叠加层，装载入口
/// 直接拿调用方给的原词做文案 → 运维照报错里的路径去查，展开的是他自己的 CWD。
/// 与 `contract_error_text`（CF-4）同口径、同工具。
#[test]
fn overlay_ns_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-ov-cf3-{}", std::process::id()));
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested).expect("建用例临时目录");
    let target = dir.join("rr3-reserved-overlay.toml");
    std::fs::write(
        &target,
        r#"
[[owner]]
name = "rr3-runtime"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-runtime/evil/cmd"
kind = "event"
owner = "rr3-runtime"
[[topic]]
name = "rr3-sima/extra/state"
kind = "event"
owner = "rr3-sima"
"#,
    )
    .expect("写坏叠加层");
    let ov = nested.join("..").join("rr3-reserved-overlay.toml");
    assert!(
        ov.components()
            .any(|c| c == std::path::Component::ParentDir),
        "用例前提：喂进去的必须真带 .. 分量，收到 {ov:?}"
    );
    let e = rr3_topics_load(&contract(), Some(&ov)).expect_err("冒充内建命名空间必须拒");
    let want = std::fs::canonicalize(&target).expect("用例夹具必须能规范化");
    assert_eq!(
            e,
            vec![format!(
                "主题叠加层 {} 冒充内建命名空间: rr3-runtime/evil/cmd（rr3-runtime/* 属 rrd 的下行广播，叠加层不得声明）",
                want.display()
            )],
            "必须只点名冒充的那条，合法条目不受牵连，且路径是规范化后的 {want:?}，收到 {e:?}"
        );
    assert!(
        !e[0].contains(".."),
        "报错文案不得漏出 `..`（那串按运维自己的 CWD 展开），收到 {e:?}"
    );
    // M-10：自己收自己的临时件（Global Constraints 8）
    let _ = std::fs::remove_dir_all(&dir);
}

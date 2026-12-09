// SPDX-License-Identifier: Apache-2.0
//! 契约装载面：钉数主题、缺契约拒启动、错误文案与来源。

use super::*;

/// 不带叠加层 = 生产面，契约钉数条主题一个不多
#[test]
fn contract_surface() {
    let (set, added) = rr3_topics_load(&contract(), None).expect("契约装载应成功");
    assert_eq!(
        set.rr3_topic_names().len(),
        rr_registry::RR3_CONTRACT_TOPIC_COUNT,
        "契约计数与钉数单点不一致（改 rock3-contracts/messaging/topics.toml 须同批改 RR3_CONTRACT_TOPIC_COUNT）"
    );
    assert!(added.is_empty(), "没传叠加层就不该有新增条目");
    assert!(set.rr3_topic_contains("rr3-runtime/system/heartbeat"));
}

/// 叠加层超界按坏档拒（批816）：路径来自 CLI，指错镜像/日志时不得整读。
#[test]
fn overlay_oversize_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-topics-big-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建用例临时目录");
    let p = dir.join("overlay-big.toml");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(&p, big).expect("写超界叠加层");
    let e = rr3_topics_load(&contract(), Some(&p)).expect_err("超界叠加层必须拒");
    assert!(
        e.iter()
            .any(|m| m.contains("读不到主题叠加层") && m.contains("过大")),
        "{e:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 契约文件本身丢了也要拒启动（不能"零主题继续跑"）
#[test]
fn miss_contract_fatal() {
    let e = rr3_topics_load(Path::new("/nonexistent/rr3-topics.toml"), None)
        .expect_err("契约缺失必须拒");
    assert!(e[0].contains("读不到主题契约"), "{e:?}");
}

/// CF-4：装载入口必须先把契约路径规范化再进文案。带 `..` 的原词漏进报错时，运维照着查，
/// 那串 `..` 是按**他自己**的 CWD 展开的，指向的不是 rrd 刚读的那一份。
/// 前提两条各自钉住，免得这条修法对着假想敌：① 生产常量 `RR3_CONTRACT_TOPICS_PATH`
/// 字面就带 `..`（它由 `CARGO_MANIFEST_DIR` 拼出）；② 喂进装载入口的路径确实绕了 `..`。
/// 与 CF-3（套接字用 `std::path::absolute`）的分工见 `rr3_contract_abs` 的注释：
/// 契约**必须已存在**，所以 canonicalize 在这里恰是对的工具，而 bind 前的套接字用它会误拒。
#[test]
fn contract_error_text() {
    assert!(
            RR3_CONTRACT_TOPICS_PATH.contains(".."),
            "用例前提：生产常量本身就是带 .. 的形状，否则这条修法没有对象（收到 {RR3_CONTRACT_TOPICS_PATH}）"
        );
    let dir = std::env::temp_dir().join(format!("rr3-cf4-{}", std::process::id()));
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested).expect("建用例临时目录");
    let target = dir.join("cf4-contract.toml");
    std::fs::write(
        &target,
        "\n[[topic]]\nname = \"rr3-sima/ping/state\"\nkind = \"telepathy\"\nowner = \"rr3-sima\"\n",
    )
    .expect("写坏契约");
    let ladden = nested.join("..").join("cf4-contract.toml");
    assert!(
        ladden
            .components()
            .any(|c| c == std::path::Component::ParentDir),
        "用例前提：喂进去的必须真带 .. 分量，收到 {ladden:?}"
    );

    let e = rr3_topics_load(&ladden, None).expect_err("坏契约必须拒");
    assert!(e.iter().all(|m| m.starts_with("主题契约 ")), "{e:?}");
    assert!(
        e.iter().all(|m| !m.contains("..")),
        "报错文案不得漏出 `..`，收到 {e:?}"
    );
    let want = std::fs::canonicalize(&target).expect("用例夹具必须能规范化");
    assert!(
        e.iter().all(|m| m.contains(&want.display().to_string())),
        "文案里的路径必须是规范化后的那一份 {want:?}，收到 {e:?}"
    );
    // M-10：自己收自己的临时件（Global Constraints 8）——这条用例按 pid 建目录，
    // 不清就得在 /tmp 里每个测试进程留一份。
    let _ = std::fs::remove_dir_all(&dir);
}

/// 形状错误必须自带来源——契约的错与叠加层的错打出来不能一样
#[test]
fn shape_errors_source() {
    let overlay_bad = tmp_named(
            "shape-overlay",
            "\n[[owner]]\nname = \"x\"\n[[topic]]\nname = \"rr3-sense/audio/pcm\"\nkind = \"event\"\nowner = \"x\"\n",
        );
    let e = rr3_topics_load(&contract(), Some(&overlay_bad)).expect_err("形状不合必须拒");
    assert!(
        e.iter().all(|m| m.starts_with("主题叠加层 ")) && e.iter().all(|m| m.contains("形状不合")),
        "叠加层的形状错误必须逐条标注来源，收到 {e:?}"
    );
    assert!(
        e.iter().any(|m| m.contains("不在 owner x 命名空间内")),
        "{e:?}"
    );

    // 契约自己坏掉时，同一位置的错误必须写"主题契约"而不是"主题叠加层"
    let contract_bad = tmp_named(
        "shape-contract",
        "\n[[topic]]\nname = \"rr3-sima/ping/state\"\nkind = \"telepathy\"\nowner = \"rr3-sima\"\n",
    );
    let e2 = rr3_topics_load(&contract_bad, None).expect_err("契约形状不合必须拒");
    assert!(
        e2.iter().all(|m| m.starts_with("主题契约 ")) && e2.iter().any(|m| m.contains("kind 非法")),
        "契约的形状错误必须标成契约来源，收到 {e2:?}"
    );
}

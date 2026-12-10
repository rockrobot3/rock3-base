// SPDX-License-Identifier: Apache-2.0
// 发布归属：越权前缀、运行期冒充、保留命名空间、拒发布计数。
use super::*;

/// 归属判定的**最后一道**看的是主题集里登记的 owner，而不是主题串的首段：
/// 首段相等只可能来自"表没被 `rr3_topic_check` 复验过"（check 强制首段 == owner，
/// `rr-registry/src/topics.rs` 的 `rr3_topic_check`），而那条前置只在
/// `rr3_topics_load` 的装载路径上成立。`rr3_topic_parse` 是 public，
/// 任何绕开 check 造出来的表都可能带着"首段是 rr3-sima、owner 登记的是 rr3-simb"的条目。
/// 故本用例**刻意不用** `topic_set()`（它 assert 过 check，结构上造不出这张表）。
#[test]
fn pub_reg_not_segment() {
    let set = rr_registry::rr3_topic_parse(
        r#"schema_version = 1
[[owner]]
name = "rr3-simb"
[[topic]]
name = "rr3-sima/ping/state"
kind = "event"
owner = "rr3-simb"
"#,
    );
    // 夹具前提三条：首段就是发送方自己、主题确实在册、owner 登记的却是别人。
    assert_eq!(
        set.rr3_topic_owner("rr3-sima/ping/state").as_deref(),
        Some("rr3-simb")
    );
    assert!(set.rr3_topic_contains("rr3-sima/ping/state"));
    assert!(
        !set.rr3_topic_check().is_empty(),
        "前提：这张表本来就形状不合法（首段 ≠ owner），装载路径永不产出它，只用于验第三道防线"
    );
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-sima/ping/state", &set),
        Err(Rr3PublishDeny::ForeignPrefix {
            topic: "rr3-sima/ping/state".into(),
            owner: "rr3-simb".into(),
            sender: "rr3-sima".into(),
        }),
        "前缀对得上但在册 owner 是别人：必须按越权拒，而不是因为首段相符就放行"
    );
}

/// 在册表里 owner 缺失（`[[topic]]` 没写 owner 键，解析成空串）时，越权文案的 owner
/// 必须回显 `?`：与 `Rr3PublishDeny::ForeignPrefix` 的文档、也与"主题根本不在册"那条
/// 分支（`owner: ...unwrap_or_else(|| "?")`）一致——同一种"不知道 owner 是谁"不许一会儿
/// 空串一会儿 `?`，否则日志里两种写法要人猜是不是两回事。
/// 夹具要点：主题**在册**且首段与发送方相符，所以前两道分支都不会命中，只有第三道
/// （登记 owner 与发送方比对）能拒——本用例钉的就是它的回显值。
#[test]
fn pub_mark_owner_miss() {
    let set = rr_registry::rr3_topic_parse(
            "\n[[owner]]\nname = \"rr3-sima\"\n[[topic]]\nname = \"rr3-sima/ping/state\"\nkind = \"event\"\n",
        );
    assert!(
        set.rr3_topic_contains("rr3-sima/ping/state"),
        "用例前提：主题在册"
    );
    assert_eq!(
        set.rr3_topic_owner("rr3-sima/ping/state").as_deref(),
        Some("")
    );
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-sima/ping/state", &set),
        Err(Rr3PublishDeny::ForeignPrefix {
            topic: "rr3-sima/ping/state".into(),
            owner: "?".into(),
            sender: "rr3-sima".into(),
        }),
        "登记 owner 缺失必须回显 ?，不得回显空串"
    );
}

/// `owner=?` 回显的一致性：`ForeignPrefix` 有**两处**构造点（前缀不符 / owner 比对不符），
/// 两处遇到"在册但登记文本没写 owner 键（解析成空串）"都必须回显 `?`——同一种"不知道
/// owner 是谁"不许一处空串一处 `?`。本用例把 `Rr3PublishDeny::ForeignPrefix` 文档里那句
/// "两条分支同一写法"逐分支钉住：前一段打第一处构造点（head ≠ sender），
/// 后一段打第三道分支（head == sender、在册、owner 却取不到）。
#[test]
fn foreign_mark_ctor() {
    // 第一处构造点：主题 rr3-sima/x/y 在册且 owner 键缺失，发送方 rr3-simb → 前缀不符分支
    let set = rr_registry::rr3_topic_parse(
        "\n[[owner]]\nname = \"rr3-sima\"\n[[topic]]\nname = \"rr3-sima/x/y\"\nkind = \"event\"\n",
    );
    assert_eq!(set.rr3_topic_owner("rr3-sima/x/y").as_deref(), Some(""));
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-simb", "rr3-sima/x/y", &set),
        Err(Rr3PublishDeny::ForeignPrefix {
            topic: "rr3-sima/x/y".into(),
            owner: "?".into(),
            sender: "rr3-simb".into(),
        }),
        "前缀不符分支在 owner 键缺失时必须回显 ?，不得回显登记的空串"
    );
    // 第三道分支：首段与发送方相符、主题在册、owner 键缺失 → 只有 owner 比对能拒
    let set2 = rr_registry::rr3_topic_parse(
            "\n[[owner]]\nname = \"rr3-sima\"\n[[topic]]\nname = \"rr3-sima/ping/state\"\nkind = \"event\"\n",
        );
    assert_eq!(
            RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-sima/ping/state", &set2),
            Err(Rr3PublishDeny::ForeignPrefix {
                topic: "rr3-sima/ping/state".into(),
                owner: "?".into(),
                sender: "rr3-sima".into(),
            }),
            "owner 比对分支在 owner 键缺失时必须回显 ?（与 pub_mark_owner_miss 同路径，这里双分支同测）"
        );
}

/// 主题名少于两段（`rr3-sima` 独占一段）时前缀仍须等于注册名，越权面不因段数缩小
#[test]
fn pub_rej_single_topic() {
    let set = topic_set(&[
        ("rr3-sima/ping/state", "rr3-sima"),
        ("rr3-simb/pong/state", "rr3-simb"),
    ]);
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-simb", &set),
        Err(Rr3PublishDeny::ForeignPrefix {
            topic: "rr3-simb".into(),
            owner: "?".into(),
            sender: "rr3-sima".into(),
        })
    );
}

/// 冒充内建命名空间优先于一切判定（哪怕该主题真在主题集里）
#[test]
fn pub_rej_first() {
    let set = topic_set(&[("rr3-runtime/module/state", "rr3-runtime")]);
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-runtime/module/state", &set)
            .expect_err("下行广播冒充必须拒"),
        Rr3PublishDeny::ReservedNamespace {
            topic: "rr3-runtime/module/state".into()
        }
    );
    // 该主题既在册、owner 又是 rr3-runtime：若顺序颠倒会先撞上"在册"或"前缀"两层，
    // 得到 Ok / ForeignPrefix 而不是"冒充"这条定性
    assert!(set.rr3_topic_contains("rr3-runtime/module/state"));
}

/// `rr3-runtime/*` 对任何模块都是禁区，与它在主题集里有没有条目无关
#[test]
fn pub_rej_ns_claims() {
    let set = topic_set(&[("rr3-sima/ping/state", "rr3-sima")]);
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-runtime/system/heartbeat", &set),
        Err(Rr3PublishDeny::ReservedNamespace {
            topic: "rr3-runtime/system/heartbeat".into()
        })
    );
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-runtime", &set),
        Err(Rr3PublishDeny::ReservedNamespace {
            topic: "rr3-runtime".into()
        })
    );
}

/// 前缀对但没在册（拼错域名）也必须拒
#[test]
fn pub_rej_unreg_topic() {
    let set = topic_set(&[("rr3-sima/ping/state", "rr3-sima")]);
    assert_eq!(
        RrdRegistry::rr3_reg_pub_check("rr3-sima", "rr3-sima/ping/others", &set),
        Err(Rr3PublishDeny::NotRegistered {
            topic: "rr3-sima/ping/others".into()
        })
    );
}

/// 越权只计数，不影响在册状态与后续合法发布
#[test]
fn denied_pub_not_fatal() {
    let mut r = RrdRegistry::new(1000);
    r.rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 0)
        .unwrap();
    r.rr3_reg_note_denied();
    r.rr3_reg_note_denied();
    assert_eq!(r.rr3_reg_denied(), 2);
    assert_eq!(
        r.rr3_reg_snapshot()[0].2,
        Rr3Phase::Registered,
        "越权不改生命周期状态"
    );
    assert!(r.rr3_reg_live("rr3-sima"), "越权不得掐掉自己的连接");
    assert_eq!(r.rr3_reg_expire(100).len(), 0, "计数不改动到期基准");
}

/// 发布资格（身份面，批614；批763 起按拒因分开返回）：发布权随"在册实例"走，
/// 不跟名字走。与该表心跳同一口径（`rr3_reg_beat` 按 task 查 `by_task`，换代后的
/// 旧 task 一律 `Rejected`）：判死后同 task 不再有发布权；换代后旧 task 与名字
/// 脱钩，新 task 才是。三种拒因必须各自可辨——日志要一眼分清换代/判死/摘除。
#[test]
fn pub_owns_instance() {
    let mut r = RrdRegistry::new(1000);
    let t1 = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 0)
        .unwrap();
    assert!(
        r.rr3_reg_pub_gate("rr3-sima", t1).is_ok(),
        "在世实例必须是发布者"
    );
    assert_eq!(
        r.rr3_reg_pub_gate("rr3-sima", t1 + 1),
        Err(Rr3Stale::Replaced { live_task: t1 }),
        "别的 task 不代表这个名字，且必须点名在册实例"
    );
    assert_eq!(
        r.rr3_reg_pub_gate("rr3-simb", t1),
        Err(Rr3Stale::Absent),
        "名字不在册：不是发布者"
    );
    // 判死：条目还在、`src_task` 还是它，但发布权随相位一起停
    let _ = r.rr3_reg_death_cur("rr3-sima", false, 600);
    assert_eq!(
        r.rr3_reg_pub_gate("rr3-sima", t1),
        Err(Rr3Stale::Failed),
        "判死后旧连接不得继续发布"
    );
    // 换代：Failed 条目可被同身份重注册，旧 task 与新实例脱钩
    let t2 = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 700)
        .unwrap();
    assert_ne!(t1, t2, "换代必须分配新 task");
    assert_eq!(
        r.rr3_reg_pub_gate("rr3-sima", t1),
        Err(Rr3Stale::Replaced { live_task: t2 }),
        "换代后旧 task 不再有发布权（拒因须指向新实例）"
    );
    assert!(
        r.rr3_reg_pub_gate("rr3-sima", t2).is_ok(),
        "新实例接替发布权"
    );
}

/// 身份面拒收点名（批763）：三种拒因各一句、都可 grep，且都不写进
/// `denied_publish`——那个数的口径只绑越权发布。首见必落、64 次内不刷屏。
#[test]
fn stale_kind_msg() {
    let mut r = RrdRegistry::new(1000);
    let t1 = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 0)
        .unwrap();
    let kinds = [
        (Rr3Stale::Absent, "不在册"),
        (
            Rr3Stale::Replaced { live_task: t1 },
            "已换代（在册实例 task=",
        ),
        (Rr3Stale::Failed, "已被判死"),
    ];
    for (i, (stale, needle)) in kinds.into_iter().enumerate() {
        let task = t1 + i as u64;
        r.rr3_reg_note_stale("rr3-sima", task, &stale);
        let log = r.rr3_logs_take();
        assert_eq!(log.len(), 1, "每种拒因首见必须落一行: {stale}");
        assert!(log[0].contains(needle), "拒因须可辨: {}", log[0]);
        assert!(
            log[0].contains(&format!("rr3-sima(task={task})")),
            "须点名连接身份: {}",
            log[0]
        );
    }
    assert_eq!(
        r.rr3_reg_denied(),
        0,
        "身份面拒收不是越权，不得计入 denied_publish"
    );
    r.rr3_reg_note_stale("rr3-sima", t1, &Rr3Stale::Failed);
    assert!(r.rr3_logs_take().is_empty(), "同一身份 64 次内不重复刷屏");
}

/// 留痕闸上限（批769）：键由对端输入生成（主题/换代 task），撞上限后不再新建
/// 键（内存有界），到顶只点一次名；已有键与拒绝总数照常。
#[test]
fn deny_log_capped() {
    let mut r = RrdRegistry::new(1000);
    let deny = Rr3PublishDeny::NotRegistered { topic: "x".into() };
    let over = RR3_DENY_LOG_MAX + 20;
    for i in 0..over {
        r.rr3_reg_note_deny("rr3-sima", &format!("rr3-sima/t{i}"), &deny);
    }
    let logs = r.rr3_logs_take();
    assert_eq!(r.rr3_reg_denied(), over as u32, "拒绝总数照常累加");
    assert!(
        r.deny_logged.len() <= RR3_DENY_LOG_MAX,
        "节流表不得超过上限（实得 {}）",
        r.deny_logged.len()
    );
    assert_eq!(
        logs.iter().filter(|l| l.contains("节流表已满")).count(),
        1,
        "到顶只点一次名"
    );
    let after = format!("rr3-sima/t{}", RR3_DENY_LOG_MAX + 5);
    assert!(
        !logs.iter().any(|l| l.contains(&after)),
        "到顶后新键不再逐键点名"
    );
    // 已有键在到顶后仍可计数与点名（第 65 次再报）
    let key = "rr3-sima\u{1}rr3-sima/t0";
    assert!(r.deny_logged.contains_key(key), "已有键必须保留");
}

/// 低电沿 + 身份门同一临界区（批625）：换代后的旧 task 不得改全局低电旗
/// ——否则旧连接能在低电段清旗，放行新 spawn。
#[test]
fn lp_edge_identity() {
    let mut r = RrdRegistry::new(1000);
    let t1 = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 0)
        .unwrap();
    assert_eq!(
        r.rr3_reg_lp_edge("rr3-sima", t1, true, 1),
        Some(true),
        "在世实例置旗是上升沿"
    );
    assert_eq!(
        r.rr3_reg_lp_edge("rr3-sima", t1, true, 1),
        Some(false),
        "重复置位不是沿"
    );
    // 判死后同 task 失去在世子身份，清旗动作必须被拒
    let _ = r.rr3_reg_death_cur("rr3-sima", false, 600);
    assert_eq!(
        r.rr3_reg_lp_edge("rr3-sima", t1, false, 1),
        None,
        "判死连接无权清旗"
    );
    assert!(r.rr3_reg_lp_is_set(), "旗必须仍置位");
    // 换代后新实例接替身份，清旗才是真下降沿
    let t2 = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), chan().0, 700)
        .unwrap();
    assert_eq!(
        r.rr3_reg_lp_edge("rr3-sima", t1, false, 1),
        None,
        "旧 task 仍无权"
    );
    assert_eq!(
        r.rr3_reg_lp_edge("rr3-sima", t2, false, 1),
        Some(true),
        "新实例清旗是下降沿"
    );
    assert!(!r.rr3_reg_lp_is_set());
}

/// never：死亡即 failed，不给重启计划
#[test]
fn never_never_restart() {
    let mut r = RrdRegistry::new(1000);
    r.rr3_reg_add(&facts("rr3-simb", 100, 500, "never"), chan().0, 0)
        .unwrap();
    assert_eq!(r.rr3_reg_death_cur("rr3-simb", false, 600).rr3_plan(), None);
    assert_eq!(r.rr3_reg_snapshot()[0].2, Rr3Phase::Failed);
}

// SPDX-License-Identifier: Apache-2.0
//! 主题集：owner + topic 名 + kind + status 的集合视图。
//!
//! 生产真相只有 `rock3-contracts/messaging/topics.toml`。`rr3_topic_merge` 只服务**测试叠加层**
//! （spec §6 / R6）：叠加层不得覆盖生产条目，topic 名撞车即整册作废并点名冲突。
//! 空主题集是契约事故，不是放行许可证。
//!
//! `status`（0.0.5 批J C14 首例退役）：可省字段，缺省 = 未标记（语义"正常"）；
//! 显式 `retired` = 号位保留、义务解除——申报面（publishes/rpc.exposes/subscribes）
//! 引用即拒，门在 `validate.rs`（ADR-0019 修订 2 ②）。status 值域与 slots.toml 同一三态。

use std::collections::BTreeMap;
use toml::Value;

/// 合法主题状态（与 slots.toml 三态同轴；缺省未标记 = 正常语义）。
/// 两个校验面共读：set 面 `rr3_topic_check` 与文本面 `rr3_topics_chk`（批638）。
pub(crate) const RR3_TOPIC_STATUS: [&str; 3] = ["normal", "placeholder", "retired"];

/// 契约主题总数（`rock3-contracts/messaging/topics.toml` 的钉数单点）。增删主题必须同批改这里；
/// 三处消费面（本文件单测、`tests/contract.rs`、rrd `topics_load` 单测）共读同一
/// 常量——此前三份字面量各抄一份，改表必漏一处（2026-11-09 B18）。
pub const RR3_CONTRACT_TOPIC_COUNT: usize = 44;

/// 契约 `kind = "request"` 条数（同上，单点钉数）。
pub const RR3_CONTRACT_REQUEST_COUNT: usize = 24;

/// 一册主题集（不可变快照）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rr3TopicSet {
    topics: BTreeMap<String, String>,   // topic -> owner
    kinds: BTreeMap<String, String>,    // topic -> kind
    statuses: BTreeMap<String, String>, // topic -> status（只收显式标记）
    owners: Vec<String>,                // 升序去重
}

fn entries<'a>(root: &'a Value, key: &str) -> impl Iterator<Item = &'a toml::Table> {
    root.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_table)
}

/// `[[owner]]` 名收集（顺序保持，去重排序由调用方做）
fn rr3_topic_owners(root: &Value) -> Vec<String> {
    entries(root, "owner")
        .filter_map(|o| o.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// 解析一份主题文本（`rock3-contracts/messaging/topics.toml` 与叠加层同构，共用同一解析器，不写第二套）
pub fn rr3_topic_parse(text: &str) -> Rr3TopicSet {
    let Ok(root) = toml::from_str::<Value>(text) else {
        return Rr3TopicSet::default();
    };
    let mut set = Rr3TopicSet {
        owners: rr3_topic_owners(&root),
        ..Default::default()
    };
    for t in entries(&root, "topic") {
        rr3_topic_add(&mut set, t);
    }
    set.owners.sort();
    set.owners.dedup();
    set
}

/// 单条 `[[topic]]`：名字缺省即跳过；owner/kind 缺省空串，status 非空才入册。
fn rr3_topic_add(set: &mut Rr3TopicSet, t: &toml::Table) {
    let Some(name) = t.get("name").and_then(Value::as_str) else {
        return;
    };
    set.topics
        .insert(name.to_string(), rr3_topic_meta(t, "owner"));
    set.kinds
        .insert(name.to_string(), rr3_topic_meta(t, "kind"));
    rr3_topic_status(set, t, name);
}

/// status 登记：非空才入册（缺键/空串即无此状态）。
///
/// **非串值不得静默跳过**（批637）：`rr3_topic_check` 只遍历 `statuses`，跳过等于
/// 把 malformed 值当"未标记/正常"——retired 语义会被放行（申报门 fail-open）。
/// 这里塞入原始值的 Debug 形态，交给同一值域门点名；kind/owner 的非串落点（空串）
/// 也走该门，三字段口径一致。
fn rr3_topic_status(set: &mut Rr3TopicSet, t: &toml::Table, name: &str) {
    let Some(v) = t.get("status") else {
        return;
    };
    let Some(st) = v.as_str() else {
        set.statuses.insert(name.to_string(), format!("{v:?}"));
        return;
    };
    if !st.is_empty() {
        set.statuses.insert(name.to_string(), st.to_string());
    }
}

/// 单字段文本值：缺键/非串按空串收（形状真值由契约测试钉住）。
fn rr3_topic_meta(t: &toml::Table, key: &str) -> String {
    t.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

impl Rr3TopicSet {
    pub fn rr3_topic_is_empty(&self) -> bool {
        self.topics.is_empty()
    }

    pub fn rr3_topic_contains(&self, topic: &str) -> bool {
        self.topics.contains_key(topic)
    }

    /// 该 topic 的在册 owner（不在册 = None）
    pub fn rr3_topic_owner(&self, topic: &str) -> Option<String> {
        self.topics.get(topic).cloned()
    }

    /// 该 topic 的在册 kind（不在册 = None）。
    /// 存在的唯一理由是让装载处能拿**契约原值**复验 merge：`rr3_topic_check` 只问
    /// kind 在不在 `[rules] topic_allowed_kinds` 白名单里，不问它有没有被改写，
    /// 光靠形状自检抓不到"stream 被换成 event"这种退化（消费方见 rrd 的
    /// `reject_bad_merge`）。
    pub fn rr3_topic_kind(&self, topic: &str) -> Option<String> {
        self.kinds.get(topic).cloned()
    }

    /// 该 topic 的显式状态标记（不在册或未标记 = None）。
    /// 消费方：validate.rs 的申报门（retired 主题不得被申报发布/订阅/暴露）。
    pub fn rr3_topic_status(&self, topic: &str) -> Option<String> {
        self.statuses.get(topic).cloned()
    }

    pub fn rr3_topic_names(&self) -> Vec<String> {
        self.topics.keys().cloned().collect()
    }

    /// 叠加合并：撞名即 Err(冲突条目列表)，不改 self
    pub fn rr3_topic_merge(&self, overlay: &Rr3TopicSet) -> Result<Rr3TopicSet, Vec<String>> {
        let mut conflicts: Vec<String> = self
            .topics
            .keys()
            .filter(|k| overlay.topics.contains_key(*k))
            .cloned()
            .collect();
        if !conflicts.is_empty() {
            conflicts.sort();
            return Err(conflicts);
        }
        let mut merged = self.clone();
        merged.topics.extend(overlay.topics.clone());
        merged.kinds.extend(overlay.kinds.clone());
        merged.statuses.extend(overlay.statuses.clone());
        merged.owners.extend(overlay.owners.iter().cloned());
        merged.owners.sort();
        merged.owners.dedup();
        Ok(merged)
    }

    /// 自身形状检查：复用 `rr3_registry_check("topic", …)` 与 `[rules] topic_allowed_kinds`；
    /// status 显式标记时值域必须合法（与 slots.toml 同一三态）
    pub fn rr3_topic_check(&self) -> Vec<String> {
        if self.rr3_topic_is_empty() {
            return vec!["主题集为空：必须至少登记一个 [[topic]]（ADR-0006）".to_string()];
        }
        let allowed = crate::schema::rr3_rule_list("topic_allowed_kinds").unwrap_or_default();
        let mut errs = Vec::new();
        for (name, owner) in &self.topics {
            errs.extend(crate::validate::rr3_registry_check("topic", name));
            let kind = self.kinds.get(name).cloned().unwrap_or_default();
            if !self.owners.iter().any(|o| o == owner) {
                errs.push(format!("topic {name} 的 owner 未登记: {owner}"));
            } else if name.split('/').next().unwrap_or("") != owner.as_str() {
                errs.push(format!("topic {name} 不在 owner {owner} 命名空间内"));
            }
            if !allowed.iter().any(|k| k == &kind) {
                errs.push(format!("topic {name} 的 kind 非法: {kind}"));
            }
        }
        for (name, status) in &self.statuses {
            if !RR3_TOPIC_STATUS.contains(&status.as_str()) {
                errs.push(format!(
                    "topic {name} 的 status 非法: {status}（只允许 {RR3_TOPIC_STATUS:?}）"
                ));
            }
        }
        errs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // include_str! 以本文件所在目录为基准：src → rr-registry → runtime → base → 仓库根
    const CONTRACT: &str = include_str!("../../../../../rock3-contracts/messaging/topics.toml");
    // 叠加层夹具落在 workspace 根的 tests/fixtures/（刻意不进 rock3-modules/、不进 rock3-contracts/）
    const OVERLAY: &str = include_str!("../../../tests/fixtures/sim-topics.toml");

    /// 契约必须解析成 8 owner / 契约钉数的 topic（与 contract.rs 的形状 pin 同源、彼此独立）
    #[test]
    fn contract_text_shape() {
        let set = rr3_topic_parse(CONTRACT);
        assert_eq!(
            set.topics.len(),
            RR3_CONTRACT_TOPIC_COUNT,
            "契约 topic 数与钉数单点不一致（改 rock3-contracts/messaging/topics.toml 须同批改 RR3_CONTRACT_TOPIC_COUNT）"
        );
        assert_eq!(set.owners.len(), 8, "契约 owner 数");
        assert!(!set.rr3_topic_is_empty());
        assert!(set.rr3_topic_contains("rr3-runtime/module/state"));
        assert!(!set.rr3_topic_contains("rr3-sima/ping/state"));
        assert_eq!(
            set.rr3_topic_owner("rr3-sense/audio/pcm").as_deref(),
            Some("rr3-sense")
        );
        assert!(
            set.rr3_topic_check().is_empty(),
            "{:?}",
            set.rr3_topic_check()
        );
    }

    /// 坏文本给空集，空集必须报错（fail-open 护栏）
    #[test]
    fn unparsable_not_port() {
        let set = rr3_topic_parse("this = is not = valid = toml");
        assert!(set.rr3_topic_is_empty());
        assert!(!set.rr3_topic_check().is_empty());
    }

    /// 合法叠加层只增不改，生产条目的 owner 仍以契约为准
    #[test]
    fn merge_entries() {
        let base = rr3_topic_parse(CONTRACT);
        let merged = base
            .rr3_topic_merge(&rr3_topic_parse(OVERLAY))
            .expect("合并");
        assert_eq!(
            merged.topics.len(),
            RR3_CONTRACT_TOPIC_COUNT + 3,
            "契约钉数 + 3 条叠加层夹具"
        );
        assert_eq!(merged.owners.len(), 10);
        assert_eq!(
            merged.rr3_topic_owner("rr3-sense/audio/pcm").as_deref(),
            Some("rr3-sense")
        );
        // kind 走同一条"只增不改"承诺：契约条目的 kind 必须以契约原值回、叠加层的 kind 必须
        // 带得过来、不在册的必须回 None——rrd 装载处的 kind 复验就建在这三个事实上。
        assert_eq!(
            merged.rr3_topic_kind("rr3-sense/audio/pcm").as_deref(),
            Some("stream")
        );
        assert_eq!(
            merged.rr3_topic_kind("rr3-sima/ping/state").as_deref(),
            Some("event")
        );
        assert_eq!(
            merged.rr3_topic_kind("rr3-nobody/x/y"),
            None,
            "不在册 topic 的 kind 是 None 而非空串"
        );
        assert!(merged.rr3_topic_contains("rr3-sima/ping/state"));
        // self 未被改动
        assert_eq!(base.topics.len(), RR3_CONTRACT_TOPIC_COUNT, "契约计数");
        assert_eq!(
            base.rr3_topic_kind("rr3-sima/ping/state"),
            None,
            "merge 不得把叠加层的 kind 写回 self"
        );
    }

    /// 撞名必须 Err 并点名条目（测试注入不得改写生产契约的 owner/kind）
    #[test]
    fn merge_rej_conflict() {
        let evil = rr3_topic_parse(
            r#"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-sense/audio/pcm"
kind = "event"
owner = "rr3-sima"
"#,
        );
        let errs = rr3_topic_parse(CONTRACT)
            .rr3_topic_merge(&evil)
            .expect_err("撞名必须 Err");
        assert_eq!(errs, vec!["rr3-sense/audio/pcm".to_string()]);
    }

    /// 叠加层自身形状：未登记 owner / 非法 kind 都被同一条规则函数抓出
    #[test]
    fn overlay_same_rules() {
        let bad = rr3_topic_parse(
            r#"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-simb/ping/state"
kind = "telepathy"
owner = "rr3-simb"
"#,
        );
        let errs = bad.rr3_topic_check();
        assert!(errs.iter().any(|e| e.contains("owner 未登记")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("kind 非法")), "{errs:?}");
    }

    /// C14 首例退役（0.0.5 批J）：asr/text 与 dialog/turn 显式 status="retired"，
    /// 号位保留、义务解除；其余 26 条无显式标记。status 随 merge 带得过来。
    #[test]
    fn contract_two_topics() {
        let set = rr3_topic_parse(CONTRACT);
        assert_eq!(
            set.rr3_topic_status("rr3-interact/asr/text").as_deref(),
            Some("retired"),
            "asr/text 必须显式 retired（号位保留、义务解除）"
        );
        assert_eq!(
            set.rr3_topic_status("rr3-interact/dialog/turn").as_deref(),
            Some("retired")
        );
        assert_eq!(
            set.rr3_topic_status("rr3-sense/audio/pcm"),
            None,
            "未标记主题 = None（正常语义），不是空串"
        );
        assert!(
            set.rr3_topic_check().is_empty(),
            "{:?}",
            set.rr3_topic_check()
        );

        let merged = set
            .rr3_topic_merge(&rr3_topic_parse(OVERLAY))
            .expect("合并");
        assert_eq!(
            merged.rr3_topic_status("rr3-interact/asr/text").as_deref(),
            Some("retired"),
            "retired 标记必须随 merge 带过来（申报门在合并后的表上执法）"
        );
    }

    /// 非法 status 值必须被形状检查点名
    #[test]
    fn bad_topic_named() {
        let bad = rr3_topic_parse(
            r#"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-sima/ping/state"
kind = "event"
owner = "rr3-sima"
status = "archived"
"#,
        );
        let errs = bad.rr3_topic_check();
        assert!(
            errs.iter().any(|e| e.contains("status 非法: archived")),
            "{errs:?}"
        );
    }

    /// status 非串不得静默当"未标记"（批637）：形状门只遍历 statuses，跳过等于把
    /// malformed 值放行成正常语义——retired 号位会被重新申报（fail-open）。
    #[test]
    fn status_typed() {
        let bad = rr3_topic_parse(
            r#"
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-sima/ping/state"
kind = "event"
owner = "rr3-sima"
status = 1
"#,
        );
        let errs = bad.rr3_topic_check();
        assert!(
            errs.iter().any(|e| e.contains("status 非法: Integer(1)")),
            "{errs:?}"
        );
    }

    /// 随仓库提交的夹具叠加层必须自检通过且与契约零撞名
    #[test]
    fn committed_consistent() {
        let set = rr3_topic_parse(OVERLAY);
        assert!(
            set.rr3_topic_check().is_empty(),
            "{:?}",
            set.rr3_topic_check()
        );
        assert_eq!(set.topics.len(), 3);
        rr3_topic_parse(CONTRACT)
            .rr3_topic_merge(&set)
            .expect("夹具叠加层不得与契约撞名");
    }
}

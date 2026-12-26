// SPDX-License-Identifier: Apache-2.0
//! 主题集自身形状检查（批879 自 `topics.rs` 按职责拆出）：模型与查询留在父模块，
//! 这里只回答"这棵树合不合法"——判据与数据形状分处两件，改检查规则不碰模型。
//!
//! 字段可见性不变：本模块是 `topics` 的后代，私有字段照常读；`RR3_TOPIC_STATUS`
//! 等常量仍由父模块单点持有。

use super::*;

impl Rr3TopicSet {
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
        errs.extend(
            self.statuses
                .iter()
                .filter(|(_, status)| !RR3_TOPIC_STATUS.contains(&status.as_str()))
                .map(|(name, status)| {
                    format!("topic {name} 的 status 非法: {status}（只允许 {RR3_TOPIC_STATUS:?}）")
                }),
        );
        errs
    }
}

// SPDX-License-Identifier: Apache-2.0
//! 兜底钩子与生产契约的同一性：两个主题常量必须能在 `rock3-contracts/messaging/topics.toml`
//! 里按 owner=rr3-power 查到。

use super::*;

/// 兜底钩子按**字面量**识别主题（本文件两个常量），而模块侧按契约主题名发布。
/// 契约若把 `rr3-power/battery/low|ok` 改名，归属门照样放行新名字的发布（owner
/// 仍是 rr3-power），但 rrd 的钩子静默不再触发——置旗/清旗这半条安全面消失，
/// 日志里连一行拒绝都不会有。这条把两处钉在一起：常量改字或契约改名，本用例先红。
#[test]
fn battery_topic_in_contract() {
    let path = std::path::PathBuf::from(crate::topics_load::RR3_CONTRACT_TOPICS_PATH);
    let (set, _) = crate::topics_load::rr3_topics_load(&path, None).expect("生产契约装载应成功");
    for topic in [RR3_BATTERY_LOW_TOPIC, RR3_BATTERY_OK_TOPIC] {
        assert_eq!(
            set.rr3_topic_owner(topic).as_deref(),
            Some("rr3-power"),
            "低电兜底主题 {topic} 必须在生产契约里且 owner=rr3-power（改名即兜底静默失效）"
        );
    }
}

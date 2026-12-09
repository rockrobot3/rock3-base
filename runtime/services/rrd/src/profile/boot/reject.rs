// SPDX-License-Identifier: Apache-2.0
//! 拒链与降级点名：装载期校验族的判据序编排。
//!
//! 四类职责按段分文件：[`chain`]（⑥⑦ 轨/域/接线）、[`evidence`]（⑥-e 证据核）、
//! [`assemble`]（装配清单扫描）、[`power`]（校验⑨ 电流预算）、[`memory`]（校验⑩
//! 内存预算）。本文件只留 [`rr3_boot_checks`] 的编排与对外再导出——调用方路径不变。

mod assemble;
mod chain;
mod evidence;
mod memory;
mod power;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rr_registry::{Rr3DeviceTable, Rr3PlatformTable, Rr3RoleTable, Rr3SlotTable};

use super::super::model::*;
use crate::profile_checks::{
    rr3_check_budgets, rr3_check_claims, rr3_check_hw_keys, rr3_check_pins, rr3_check_slot_refs,
    rr3_check_tier, rr3_scan_modules,
};
use crate::profile_pins::{rr3_pin_capabilities, rr3_pin_occupancy};

pub(crate) use assemble::rr3_assemble_scan;
pub use evidence::rr3_evidence_check;
pub(crate) use memory::rr3_memory_budget;
pub(crate) use power::{rr3_demand_budget, rr3_demand_expand, rr3_power_gaps};

/// 装载期校验族（①③④⑤⑥⑦⑧⑨⑩ 与 ⑥-e 文件半边）：逐条点名，追加序即判据序。
/// 返回 (错误清单, 引脚派生, 装配段坏件点名)——坏件点名不是 fatal（G4 该格 Degraded）。
pub(super) type Rr3BootChecks = (Vec<String>, BTreeMap<String, String>, Vec<(String, String)>);

/// boot 校验的输入现场：装配单 + 五张真值表 + 根路径 + 引脚派生集，全部按引用
/// 借用。一次 boot 只构造一份；校验编排不再逐项传 8 参（批688，参数收敛）。
pub(super) struct Rr3BootInput<'a> {
    pub(super) profile: &'a Rr3Profile,
    pub(super) table: &'a Rr3SlotTable,
    pub(super) roles: &'a Rr3RoleTable,
    pub(super) devices: &'a Rr3DeviceTable,
    pub(super) platform: &'a Rr3PlatformTable,
    pub(super) wiring: &'a crate::wiring::Rr3Wiring,
    pub(super) root: &'a Path,
    pub(super) pin_ids: &'a BTreeSet<String>,
}

pub(super) fn rr3_boot_checks(inp: &Rr3BootInput<'_>) -> Rr3BootChecks {
    let mut errs: Vec<String> = Vec::new();
    errs.extend(rr3_check_slot_refs(inp.profile, inp.table));
    errs.extend(rr3_check_tier(inp.profile, inp.table));
    errs.extend(rr3_check_claims(inp.profile));
    // 装载期校验①（增补轮六 §5，后果 = 拒）：[[pin]] 逐条校验 + host 档词形派生
    let (pin_errs, derived) = rr3_check_pins(inp.profile, inp.roles, inp.table, inp.platform);
    errs.extend(pin_errs);
    // 门 n（§8 注入路径唯一）：[hardware] 不得出现引脚侧派生键
    errs.extend(rr3_check_hw_keys(inp.profile, &derived));
    // 装载期校验⑤-a/⑤-b/⑧-b（增补轮六 §5，后果 = 拒；Task 4）：方向/能力/词表
    // 三面接平台表——判据真值只有 rock3-hardware/soc/<chip>.toml 一册，不推断、
    // 不运行期回退；表在调用方已 fail-closed 装载，此处只判。
    errs.extend(rr3_pin_capabilities(inp.profile, inp.roles, inp.platform));
    // 装载期校验③-a/③-b/③-c + ④-b（增补轮六 §5，后果 = 拒；Task 5）：三个资源
    // 空间各自不双占 + 平台 conflicts 反推互斥（组名取自平台表，漏声明即红）。
    errs.extend(rr3_pin_occupancy(inp.profile, inp.platform, inp.devices));
    errs.extend(chain::rr3_chain_checks(
        inp.profile,
        inp.roles,
        inp.devices,
        inp.wiring,
        inp.pin_ids,
    ));

    // 门 c 装载执法（批N2 本体 ⑨-c）：装配扫描一次两用——形状/注入缺错误进
    // assemble_broken（G4 该格 Degraded，不 fatal），校验⑨⑩ 的预算判据进 errs
    // （boot 拒）。如实注记：assemble.toml 坏形的件无法供 demands facts（坏形已进
    // assemble_broken 点名），预算加总不含它——洞的可见面 = Degraded 点名。
    let (scanned, assemble_broken) = rr3_scan_modules(inp.root, inp.profile);
    errs.extend(rr3_check_budgets(inp.profile, inp.roles, &scanned));
    // 装载期校验⑥-e 文件半边（批N21 件二）：armed=true 域的证据引用四道核
    // （存在/frontmatter/form 一致；形制与成对形状半边已在 parse 层与 ⑥ 校验段拒）。
    // 证据容器根复用 modules-root 同一条 <root>/profiles/ 布局纪律 → <root>/docs/evidence；
    // 装配单不在仓布局时容器缺＋有武装申报即红（不静默放行），无武装申报（evidence
    // 恒 "none"）零波及。
    errs.extend(evidence::rr3_evidence_check(
        &inp.root.join("rock3-docs/evidence"),
        inp.profile,
    ));
    (errs, derived, assemble_broken)
}

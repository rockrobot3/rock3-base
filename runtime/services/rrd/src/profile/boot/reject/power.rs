// SPDX-License-Identifier: Apache-2.0
//! 校验⑨ 电流预算：demand 扩算、按域加总、功率角色覆盖判据（fail-closed 逐条点名）。

use std::collections::{BTreeMap, BTreeSet};

use rr_registry::{Rr3AssembleDemand, Rr3AssembleFacts, Rr3RoleTable};

use crate::profile::model::*;

/// 校验⑨ 判据实体（批N2 首件基-36 落、门 c ⑨-c 接链，全案 §5 判据⑨）：
/// `Σ demands.peak_ma (critical=true) ≤ domains[rail].current_cap_ma`。fail-closed
/// 逐条点名：
/// - demand.rail 不在 [[supplies.domain]] ⇒ 红（域缺 = `current_cap_ma` 缺，预算无分母）；
/// - per rail 扩算后最坏并发 Σ 超域 cap ⇒ 红点名（域 + 最坏值 + cap + 申报者清单）。
///
/// 加总口径（F-12）：**缺省 = 全部 critical=true 同时（最坏）**；收窄只认数据——
/// `concurrency_group` **恰一组**归属的条目同组互斥（至多一个同时取流）⇒ 组内取
/// max；显式空数组（不分组）与**多组**归属按不收窄计（宁超算不漏算），不许运行期
/// 推断。收窄是申报者的自证声明，判据只认数据不验物理——错报收窄即假绿，归申报者。
/// `critical=false` 不进 Σ；输入条目应已经 [`rr3_demand_expand`] 按角色
/// 实例数扩算（每实例语义，assemble.rs 头注同源）。
/// 域预算超限点名（校验⑨）：最坏并发与申报者一并给出。
fn rr3_budget_over(dm: &Rr3Domain, worst: i64, owners: &BTreeSet<&str>) -> String {
    format!(
        "域 {} 电流预算超限（校验⑨）：扩算后 Σ demands.peak_ma (critical=true) 最坏并发 = {worst} mA > current_cap_ma = {} mA（申报者：{}；缺省 = 全部同时，显式 concurrency_group 按组互斥取 max——F-12 不重叠必须是数据）",
        dm.name,
        dm.current_cap_ma,
        owners.iter().copied().collect::<Vec<_>>().join("、")
    )
}

pub(crate) fn rr3_demand_budget(
    declared: &[(String, Vec<Rr3AssembleDemand>)],
    domains: &[Rr3Domain],
) -> Vec<String> {
    let mut errs = Vec::new();
    rr3_rail_known(declared, domains, &mut errs);
    // per rail 预算加总：不分组/多组归属条目全额进最坏值，恰一组归属的条目按组
    // 互斥取组内 max（BTreeMap 保确定性，红例文案顺序稳定）
    for dm in domains {
        let (worst, owners) = rr3_rail_sum(declared, &dm.name);
        if worst > dm.current_cap_ma {
            errs.push(rr3_budget_over(dm, worst, &owners));
        }
    }
    errs
}

/// 域在册性先行：rail 不在 domains ⇒ 该条需求无分母可比，逐条点名。
fn rr3_rail_known(
    declared: &[(String, Vec<Rr3AssembleDemand>)],
    domains: &[Rr3Domain],
    errs: &mut Vec<String>,
) {
    for (owner, demands) in declared {
        for d in demands {
            if rr3_rail_unlisted(d, domains) {
                errs.push(format!(
                    "件 {owner} 申报 rail = {} 不在 [[supplies.domain]] 在册域集（校验⑨：域缺即 current_cap_ma 缺，预算无分母）",
                    d.rail
                ));
            }
        }
    }
}

/// 需求申报的 rail 是否不在域在册集（缺分母）。
fn rr3_rail_unlisted(d: &Rr3AssembleDemand, domains: &[Rr3Domain]) -> bool {
    !domains.iter().any(|dm| dm.name == d.rail)
}

/// 单域最坏并发电流与申报者集：不分组/多组归属全额加总，恰一组归属按组互斥取 max。
fn rr3_rail_sum<'a>(
    declared: &'a [(String, Vec<Rr3AssembleDemand>)],
    dname: &str,
) -> (i64, BTreeSet<&'a str>) {
    let mut worst = 0i64;
    let mut owners: BTreeSet<&str> = BTreeSet::new();
    let mut groups: BTreeMap<&str, i64> = BTreeMap::new();
    let hits = declared
        .iter()
        .flat_map(|(owner, demands)| demands.iter().map(move |d| (owner.as_str(), d)))
        .filter(|(_, d)| d.critical && d.rail == dname);
    for (owner, d) in hits {
        owners.insert(owner);
        if let [g] = d.concurrency_group.as_slice() {
            let slot = groups.entry(g.as_str()).or_insert(0);
            *slot = (*slot).max(d.peak_ma);
        } else {
            worst = worst.saturating_add(d.peak_ma);
        }
    }
    for peak in groups.values() {
        worst = worst.saturating_add(*peak);
    }
    (worst, owners)
}

/// 门 c 申报分子构建（批N2 本体 ⑨-c）：把装配扫描 facts 扩算成校验⑨ 的加总输入。
/// **每实例语义**（assemble.rs 头注同源）：demand 条目是"该件服务的每个角色实例"的
/// 需求——实例数 = [pins] 中"角色 iface ∈ 件 handles.trait 集 且 角色 slot 绑到
/// 本模块"的 pin 数（归因链 pin→role→iface→件 handles）；归因打空的地板 = 1（模块
/// 启用件即运行，取流不因归因失配而消失，宁超算不漏算）；同模块多件声明同一 trait
/// 时各按全额计（互相不知情，fail-closed 向红）。owner = "模块/件"（红例点名到件）。
pub(crate) fn rr3_demand_expand(
    profile: &Rr3Profile,
    roles: &Rr3RoleTable,
    scanned: &[(String, Vec<(String, Rr3AssembleFacts)>)],
) -> Vec<(String, Vec<Rr3AssembleDemand>)> {
    let mut out = Vec::new();
    for (module, atoms) in scanned {
        for (atom, facts) in atoms {
            if facts.demands.is_empty() {
                continue;
            }
            let traits: BTreeSet<&str> = facts
                .handles
                .iter()
                .map(|h| h.trait_name.as_str())
                .collect();
            let n = rr3_atom_instances(profile, roles, &traits, module).max(1);
            let expanded: Vec<Rr3AssembleDemand> = facts
                .demands
                .iter()
                .map(|d| {
                    let mut e = d.clone();
                    e.peak_ma = e.peak_ma.saturating_mul(n);
                    e.sustained_ma = e.sustained_ma.saturating_mul(n);
                    e
                })
                .collect();
            out.push((format!("{module}/{atom}"), expanded));
        }
    }
    out
}

/// 件的角色实例数：pin 的角色 iface ∈ traits 且该角色 slot 绑到本模块即计一。
fn rr3_atom_instances(
    profile: &Rr3Profile,
    roles: &Rr3RoleTable,
    traits: &BTreeSet<&str>,
    module: &str,
) -> i64 {
    profile
        .pins
        .iter()
        .filter(|pin| {
            let served = roles
                .rr3_role_iface(&pin.role)
                .is_some_and(|i| traits.contains(i.as_str()));
            let bound = roles
                .rr3_role_slot(&pin.role)
                .and_then(|s| profile.bindings.get(&s))
                .is_some_and(|m| m == module);
            served && bound
        })
        .count() as i64
}

/// power 角色的有效挂轨；非 power 或轨缺失/`none` 返回 None（⑥-b 已点名，不双报）。
fn rr3_power_rail<'a>(pin: &'a Rr3PinEntry, roles: &Rr3RoleTable) -> Option<&'a str> {
    if !rr3_power_kind(pin, roles) {
        return None;
    }
    if rr3_rail_unset(pin) {
        return None;
    }
    Some(pin.rail.as_str())
}

/// 挂轨缺失/显式 `none` 谓词（⑥-b 已点名，不双报）。
fn rr3_rail_unset(pin: &Rr3PinEntry) -> bool {
    pin.rail.is_empty() || pin.rail == "none"
}

/// 角色 kind = power 谓词（⑥-b 的有效挂轨前件）。
fn rr3_power_kind(pin: &Rr3PinEntry, roles: &Rr3RoleTable) -> bool {
    roles.rr3_role_kind(&pin.role).as_deref() == Some("power")
}

/// 门 c 覆盖判据（校验⑨ 缺失语义另一半，§5 ⑨ 行"件未申报 demands 而角色
/// kind=power → 红"）：角色 kind=power 的每个 pin，其绑定模块的件申报面必须覆盖
/// 该 pin 的 rail（≥1 条 rail 相同的申报，跨件合计）。绑定缺失由缺格/结构自洽判
/// 点名，此处不重复报；rail 空/none 由校验⑥-b 点名，此处跳过不双报。
/// 该模块的件申报面是否覆盖 rail（跨件合计，≥1 条即算）。
fn rr3_pow_covered(
    scanned: &[(String, Vec<(String, Rr3AssembleFacts)>)],
    module: &str,
    rail: &str,
) -> bool {
    scanned
        .iter()
        .filter(|(m, _)| m.as_str() == module)
        .flat_map(|(_, atoms)| atoms.iter())
        .flat_map(|(_, f)| f.demands.iter())
        .any(|d| d.rail == rail)
}

pub(crate) fn rr3_power_gaps(
    profile: &Rr3Profile,
    roles: &Rr3RoleTable,
    scanned: &[(String, Vec<(String, Rr3AssembleFacts)>)],
) -> Vec<String> {
    let mut errs = Vec::new();
    for pin in &profile.pins {
        let Some(rail) = rr3_power_rail(pin, roles) else {
            continue; // 非 power / ⑥-b 已点名功率面缺轨，不双报
        };
        let Some(module) = roles
            .rr3_role_slot(&pin.role)
            .and_then(|s| profile.bindings.get(&s))
        else {
            continue;
        };
        if module == "firmware" {
            continue; // R5-a：固件伪模块无 host atoms 清单，预算/需求归 firmware-matrix 门
        }
        let covered = rr3_pow_covered(scanned, module, rail);
        if !covered {
            errs.push(format!(
                "pins[{}] 角色 {} kind = power 挂轨 {rail}，但模块 {module} 的件申报面无 {rail} 需求（校验⑨ 缺失语义：件未申报 demands 而角色 kind=power → 红）",
                pin.rr3_pin_id(),
                pin.role,
                rail = rail
            ));
        }
    }
    errs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big_demand(owner: &str) -> (String, Vec<Rr3AssembleDemand>) {
        (
            owner.to_string(),
            vec![Rr3AssembleDemand {
                rail: "rail5v".into(),
                peak_ma: i64::MAX,
                sustained_ma: 1,
                critical: true,
                concurrency_group: Vec::new(),
            }],
        )
    }

    /// 极大申报值加总饱和而非回绕成负数绕过预算（debug 下也不 panic）。
    #[test]
    fn rail_sum_saturates() {
        let declared = vec![big_demand("rr3-a/x"), big_demand("rr3-b/y")];
        let domains = vec![Rr3Domain {
            name: "rail5v".into(),
            current_cap_ma: 2000,
            ..Default::default()
        }];
        let errs = rr3_demand_budget(&declared, &domains);
        assert!(
            errs.iter()
                .any(|e| e.contains("超限") && e.contains(&i64::MAX.to_string())),
            "{errs:?}"
        );
    }

    /// 多实例扩算饱和：峰值不因乘法溢出回绕/panic。
    #[test]
    fn expand_saturates() {
        let roles = rr_registry::rr3_role_parse(
            "[[role]]\nname = \"r\"\nslot = \"s\"\nkind = \"signal\"\niface = \"t\"\n\
             requires = []\nderives = []\ndirection = \"out\"\nper_instance = true\n",
        );
        let mut profile = Rr3Profile::default();
        profile.bindings.insert("s".into(), "mod".into());
        for i in 0..2 {
            profile.pins.push(Rr3PinEntry {
                role: "r".into(),
                instance: i.to_string(),
                ..Default::default()
            });
        }
        let mut facts = Rr3AssembleFacts::default();
        facts.handles.push(rr_registry::Rr3AssembleHandle {
            trait_name: "t".into(),
            desc_key: "x".into(),
        });
        facts.demands.push(Rr3AssembleDemand {
            rail: "rail5v".into(),
            peak_ma: i64::MAX,
            sustained_ma: 1,
            critical: true,
            concurrency_group: Vec::new(),
        });
        let scanned = vec![("mod".to_string(), vec![("atom".to_string(), facts)])];
        let out = rr3_demand_expand(&profile, &roles, &scanned);
        assert_eq!(out[0].1[0].peak_ma, i64::MAX, "溢出须饱和不回绕");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! 接线档的跨档判据（⑦-a/b/d）：pin_id / domains / mate 三份真值由调用方携带，
//! 本层不读盘。与 `wiring.rs` 的装载解析分层：解析只产出数据与档内 feeds 闭合，
//! 跨档对账归本文件（换判据不动解析，换字段不动判据）。

use std::collections::BTreeSet;

use super::{Rr3Wire, Rr3Wiring};

impl Rr3Wiring {
    /// 装载期校验⑦ 的跨档判据（⑦-a/b/d，后果 = 拒）：pin_id 集来自 [pins]、
    /// 域名集来自 [[supplies.domain]]、mate 集来自 rock3-contracts/capability/devices.toml——
    /// 三份真值各归其主，由调用方（boot 装配链）携带进来，本函数不读盘。
    /// ⑦-c1（额定加总）不在本层：由自检时点 `assembly::rr3_cross_checks` 的 rated 族
    /// 按 feeds 闭包与件峰值表判（本文件只做 ⑦-a/b/d 三份真值对账）。
    pub fn rr3_wiring_check(
        &self,
        pin_ids: &BTreeSet<String>,
        domain_names: &BTreeSet<String>,
        mate_set: &BTreeSet<String>,
    ) -> Vec<String> {
        let mut errs = Vec::new();
        for w in &self.wires {
            rr3_wire_signal(w, pin_ids, &mut errs);
            rr3_wire_net(w, domain_names, &mut errs);
            rr3_wire_mate(w, mate_set, &mut errs);
        }
        errs
    }
}

/// ⑦-a：signal 除 vcc/gnd 外一律写 pin_id（F-3）
fn rr3_wire_signal(w: &Rr3Wire, pin_ids: &BTreeSet<String>, errs: &mut Vec<String>) {
    for s in &w.signal {
        rr3_signal_one(w, s, pin_ids, errs);
    }
}

/// 单 signal 元素：vcc/gnd 免检，其余一律须是 [pins] 的 pin_id。
fn rr3_signal_one(w: &Rr3Wire, s: &str, pin_ids: &BTreeSet<String>, errs: &mut Vec<String>) {
    if (s == "vcc") | (s == "gnd") {
        return;
    }
    if !pin_ids.contains(s) {
        errs.push(format!(
            "wiring[{}].signal 元素 {s} 不在 [pins] 的 pin_id 集（校验⑦-a：signal 除 vcc/gnd 外一律写 pin_id，不各造语法——F-3）",
            w.connector
        ));
    }
}

/// ⑦-b：net 是 domains 外键（F-5）；"none" = 纯信号/地线组
fn rr3_wire_net(w: &Rr3Wire, domain_names: &BTreeSet<String>, errs: &mut Vec<String>) {
    if w.net != "none" && !domain_names.contains(&w.net) {
        errs.push(format!(
            "wiring[{}].net = {} 未在 [[supplies.domain]] 在册（校验⑦-b：wire.net 是 domains 外键——F-5）",
            w.connector, w.net
        ));
    }
}

/// ⑦-d：对端连接器型号与器件词表对账（§4.1b 门 o）
fn rr3_wire_mate(w: &Rr3Wire, mate_set: &BTreeSet<String>, errs: &mut Vec<String>) {
    if w.mate != "none" && !mate_set.contains(&w.mate) {
        errs.push(format!(
            "wiring[{}].mate = {} 不在 devices.toml 的 mate 集（校验⑦-d：对端连接器型号必须与器件词表对账，§4.1b）",
            w.connector, w.mate
        ));
    }
}

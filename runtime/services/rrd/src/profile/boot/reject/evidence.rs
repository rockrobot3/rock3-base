// SPDX-License-Identifier: Apache-2.0
//! 装载期校验⑥-e 文件半边：武装域的证据引用四道核（存在/frontmatter/form 一致）。

use std::path::Path;

use crate::profile::model::{Rr3Domain, Rr3Profile};

/// 装载期校验⑥-e 文件半边（批N21 件二，D11 界面门的装载期落点）：对 profile 中
/// 全部 `armed = true` 域的 evidence 引用跑
/// [`rr_ipc::evidence::rr3_evidence_verify`](rr_ipc::evidence::rr3_evidence_verify)
/// 四道核（形制 → 文件存在 → frontmatter 六键 → form 与目录一致；形制半边已在
/// [`crate::profile::rr3_profile_parse`] 的 ⑥-e 拒，此处只补需要文件系统的后三道）。`root` =
/// 证据容器根（仓内上下文为 `rock3-docs/evidence`）。armed=false 域零波及（evidence 恒为
/// 显式 `"none"`，形状半边已保证成对）。返回逐条点名文案，调用方 fail-closed
/// （任一条即拒装载，无豁免通道——§6.1 校验纪律）。
pub fn rr3_evidence_check(root: &Path, profile: &Rr3Profile) -> Vec<String> {
    let mut errs = Vec::new();
    for d in &profile.supplies.domains {
        rr3_armed_ev(d, root, &mut errs);
    }
    errs
}

/// 单域证据门：未武装域零波及，武装域引用须过四道核。
fn rr3_armed_ev(d: &Rr3Domain, root: &Path, errs: &mut Vec<String>) {
    if !d.armed {
        return;
    }
    if let Err(e) = rr_ipc::evidence::rr3_evidence_verify(root, &d.evidence) {
        errs.push(format!(
            "supplies.domains[{}] armed = true 的证据引用核验不过（校验⑥-e）: {e}",
            d.name
        ));
    }
}

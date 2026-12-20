// SPDX-License-Identifier: Apache-2.0
//! K3 数据面演练档装配演练（S31）：`rock3-profiles/reference/spacemit-k3.toml` +
//! 真契约走完整 boot 输入装配——装载门 fail-closed 真判
//! rock3-hardware/soc/spacemit-k3.toml（chip 键选册，七键封闭/词形表逐项过
//! 校验③④⑤⑧）；brain 单模块、cognition 四格三源一致；无 [[pin]] 末梢；
//! 接线档电源主干 net=rail5v 对账 ⑦-b。

use super::*;

#[test]
fn spacemit_k3_drill() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let p = repo.join("rock3-profiles/reference/spacemit-k3.toml");
    let boot = boot_inputs(&p).expect("spacemit-k3 装配单必须过完整装载门（host 演练档）");
    let mods: Vec<String> = boot
        .manifests
        .iter()
        .map(|m| {
            m.parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(
        mods,
        vec!["rr3-brain"],
        "K3 演练档 boot 队列应恰为 rr3-brain（enabled_slots 升序）"
    );
    assert!(
        boot.missing.is_empty(),
        "present/bindings/enabled_slots 三源一致（cognition 四格）: {:?}",
        boot.missing
    );
    assert!(
        boot.assemble_broken.is_empty(),
        "rr3-brain 真件装配段扫描零缺口: {:?}",
        boot.assemble_broken
    );
    assert!(
        boot.role_missing.is_empty(),
        "cognition 四格全为软件格（无 pin 角色）: {:?}",
        boot.role_missing
    );
    assert_eq!(
        boot.platform_chip.as_str(),
        "spacemit-k3",
        "boot 底账 chip=spacemit-k3（soc 表选册真值随装载链闭环）"
    );
}

// SPDX-License-Identifier: Apache-2.0
//! descriptor.rs 键集与 rr-registry 在册表"两处同批"机判（自 assemble.rs 按职责
//! 拆出：装配在册表 pin 与键集文本扫描两簇判据分家，原文件回到 400 行档以下）。

use super::repo_root;

/// descriptor.rs 键集与 rr-registry 在册表"两处同批"机判（C4 撤销后的改判收口，
/// 全案 §9 N1 行："descriptor.rs 键集改判与 rr-registry 在册表同批"）。十键批
/// `spi_device` 与批N4 件七(b) 板侧三键 `i2c_sda`/`i2c_scl`/`adc_rail_pin` 进场后，
/// 在册键集与 rr-hal 字段面必须逐名一致——单边扩键即红（在册表是 handles[].desc_key
/// 的判等域，注入端键名不同源 = 装配申报被静默丢键）。rr-registry 不依赖 rr-hal，
/// 按契约测试惯例读真值文本扫描（与 roles/devices/platform 的 include_str! 同路）。
/// 批1025 起字段面分两轨机判：板侧十一键真值单点在 rr-ipc `Rr3BoardBindings`
/// （rr-hal 组合 `board` 字段复用，不复制字段），宿主域键留在 descriptor.rs——
/// 每个在册键必须恰在一面有同名字段，两面字段数之和 = 在册表长度。
/// 扫描只数 `pub` 字段行：`pub fn …(…: Option<…>)` 的入参不是字段，按 `fn ` 排除。
#[test]
fn descriptor_batch() {
    let desc = std::fs::read_to_string(
        repo_root().join("rock3-base/runtime/platform/rr-hal/src/descriptor.rs"),
    )
    .expect("rr-hal descriptor.rs 必须存在");
    let board = std::fs::read_to_string(
        repo_root().join("rock3-base/runtime/protocols/rr-ipc/src/bindings.rs"),
    )
    .expect("rr-ipc bindings.rs 必须存在");
    let board_fields: Vec<&str> = board
        .lines()
        .filter(|l| {
            l.contains(": Option<") && !l.contains("fn ") && l.trim_start().starts_with("pub ")
        })
        .filter_map(|l| l.trim_start()["pub ".len()..].split(':').next())
        .collect();
    assert!(
        !board_fields.is_empty(),
        "bindings.rs Rr3BoardBindings 字段面扫描为空——真值文本形状漂移"
    );
    assert!(
        desc.contains("pub board: Rr3BoardBindings"),
        "rr-hal 必须组合 rr-ipc Rr3BoardBindings（板侧字段面真值单点，不得复制字段）"
    );
    for k in rr_registry::RR3_ASSEMBLE_DESC_KEYS.iter() {
        let in_board = board_fields.contains(k);
        let in_host = desc.contains(&format!("pub {k}: Option<"));
        assert!(
            in_board != in_host,
            "描述符键 {k} 必须恰在一面有同名字段（板侧=bindings.rs、宿主=descriptor.rs；两处同批被打破，扩键须契约级评审并同批）"
        );
    }
    // 反向：两面 Option 字段总数 = 在册表长度（防任一面单边多键）
    let host_count = desc
        .lines()
        .filter(|l| l.contains("pub ") && l.contains(": Option<") && !l.contains("fn "))
        .count();
    assert_eq!(
        host_count + board_fields.len(),
        rr_registry::RR3_ASSEMBLE_DESC_KEYS.len(),
        "宿主域（{host_count}）+ 板侧（{}）字段数与在册表（{}）不一致——扩键两处同批",
        board_fields.len(),
        rr_registry::RR3_ASSEMBLE_DESC_KEYS.len()
    );
}

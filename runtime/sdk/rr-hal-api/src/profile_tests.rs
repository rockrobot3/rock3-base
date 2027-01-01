// SPDX-License-Identifier: Apache-2.0
//! 轴档案规范角映射单测（自 `tests.rs` 按职责拆出，守单文件 <400 行门）。

use crate::*;

/// 档案正例模板（pan 60..120；测试夹具只在本件）。
fn profile_pan() -> Rr3ActProfile {
    Rr3ActProfile {
        center_deg: 114,
        lo_deg: 84,
        hi_deg: 144,
        ui_at_rlo: 60,
        ui_at_rhi: 120,
        slew_deg_s: 100,
        settle_ms: 200,
        hold: Rr3ActHold::Release,
        current_ceil_ma: 750,
        warmup_ms: 0,
        hard_stop: Rr3ActHardStop::Yes,
        calibrated: true,
        source: Rr3ActSource::Manual,
    }
}

/// 规范角映射单源：pan 偏置 24、tilt 零点在中位 raw，越界 fail-closed。
#[test]
fn act_ui_map() {
    let pan = profile_pan();
    assert_eq!(pan.rr3_act_ui_span(), (60, 120));
    assert_eq!(pan.rr3_act_ui_center(), 90);
    assert_eq!(pan.rr3_act_ui_of_raw(84), 60);
    assert_eq!(pan.rr3_act_ui_of_raw(144), 120);
    assert_eq!(pan.rr3_act_raw_of_ui(90), Some(114));
    assert_eq!(pan.rr3_act_raw_of_ui(59), None);
    let tilt = Rr3ActProfile {
        center_deg: 115,
        lo_deg: 90,
        hi_deg: 140,
        ui_at_rlo: -25,
        ui_at_rhi: 25,
        ..pan
    };
    assert_eq!(tilt.rr3_act_ui_span(), (-25, 25));
    assert_eq!(tilt.rr3_act_ui_center(), 0);
    assert_eq!(tilt.rr3_act_ui_of_raw(115), 0);
    assert_eq!(tilt.rr3_act_ui_of_raw(90), -25);
    assert_eq!(tilt.rr3_act_raw_of_ui(-8), Some(107));
    assert_eq!(tilt.rr3_act_ui_of_raw(107), -8);
    assert_eq!(tilt.rr3_act_raw_of_ui(26), None);
}

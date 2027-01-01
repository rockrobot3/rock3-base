// SPDX-License-Identifier: Apache-2.0
// 失败分类与启动裁决的主机夹具：必需停机行四键齐全；可选降级进健康门拒确认。

use super::*;
use crate::ota_gate::{Rr3OtaAction, Rr3OtaGate, Rr3OtaHealth};

#[test]
fn required_halts_line() {
    let d = rr3_spawn_fail(
        Rr3TaskRole::Required,
        "planes",
        "rt_thread",
        12_345,
        "ENOMEM",
    );
    let line = match d {
        Rr3BootDecision::Halt(s) => s,
        Rr3BootDecision::Degrade(_) => String::new(),
    };
    assert!(line.contains("stage=planes"), "{line}");
    assert!(line.contains("code=rt_thread"), "{line}");
    assert!(line.contains("free=12345B"), "{line}");
    assert!(line.contains("detail=起栈失败: \"ENOMEM\""), "{line}");
}

#[test]
fn optional_degrades_name() {
    let d = rr3_spawn_fail(
        Rr3TaskRole::Optional,
        "services",
        "autonomy",
        9_000,
        "ENOMEM",
    );
    assert_eq!(d, Rr3BootDecision::Degrade("autonomy"));
}

#[test]
fn degrade_blocks_ota_gate() {
    let name = match rr3_spawn_fail(Rr3TaskRole::Optional, "services", "cloud", 0u32, "ENOMEM") {
        Rr3BootDecision::Degrade(n) => n,
        Rr3BootDecision::Halt(_) => "",
    };
    assert_eq!(name, "cloud");
    let mut gate = Rr3OtaGate::rr3_with_windows(0, 1_000, 5_000);
    let health = Rr3OtaHealth {
        periph_ready: true,
        services_ready: name != "cloud",
        audio_ready: true,
        config_ok: true,
        dialog_idle: true,
        factory: false,
        pending_verify: true,
    };
    assert_eq!(gate.rr3_tick(0, &health), Rr3OtaAction::Wait("services"));
    assert_eq!(
        gate.rr3_tick(2_000, &health),
        Rr3OtaAction::Wait("services")
    );
    assert_eq!(
        gate.rr3_tick(5_000, &health),
        Rr3OtaAction::TimedOut("services")
    );
}

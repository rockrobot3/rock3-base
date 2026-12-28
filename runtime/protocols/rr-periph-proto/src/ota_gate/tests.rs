// SPDX-License-Identifier: Apache-2.0
//! OTA 确认门正负夹具（S49-545，R3-b）：稳定窗/失效重置/超时/出厂槽/幂等/状态词。

use super::*;

fn rr3_ok_health() -> Rr3OtaHealth {
    Rr3OtaHealth {
        periph_ready: true,
        services_ready: true,
        audio_ready: true,
        config_ok: true,
        dialog_idle: true,
        factory: false,
        pending_verify: true,
    }
}

#[test]
fn gate_stable_ten_seconds_and_idempotent() {
    let mut g = Rr3OtaGate::rr3_new(1_000);
    let h = rr3_ok_health();
    assert_eq!(g.rr3_tick(1_000, &h), Rr3OtaAction::Wait("stabilizing"));
    assert_eq!(g.rr3_state(), Rr3OtaGateState::Pending);
    assert_eq!(g.rr3_state().rr3_word(), "待确认");
    assert_eq!(
        g.rr3_tick(1_000 + RR3_OTA_CONFIRM_STABLE_MS - 1, &h),
        Rr3OtaAction::Wait("stabilizing")
    );
    assert_eq!(
        g.rr3_tick(1_000 + RR3_OTA_CONFIRM_STABLE_MS, &h),
        Rr3OtaAction::Confirm
    );
    assert_eq!(g.rr3_state().rr3_name(), "confirmed");
    assert_eq!(g.rr3_state().rr3_word(), "已确认");
    assert_eq!(g.rr3_tick(99_000, &h), Rr3OtaAction::Done);
    assert_eq!(g.rr3_state(), Rr3OtaGateState::Confirmed);
}

#[test]
fn gate_resets_window_on_any_failure() {
    let mut g = Rr3OtaGate::rr3_new(0);
    let ok = rr3_ok_health();
    assert_eq!(g.rr3_tick(0, &ok), Rr3OtaAction::Wait("stabilizing"));
    assert_eq!(g.rr3_tick(6_000, &ok), Rr3OtaAction::Wait("stabilizing"));
    for (bad, reason) in [
        (
            Rr3OtaHealth {
                periph_ready: false,
                ..ok
            },
            "periph-ready",
        ),
        (
            Rr3OtaHealth {
                services_ready: false,
                ..ok
            },
            "services",
        ),
        (
            Rr3OtaHealth {
                audio_ready: false,
                ..ok
            },
            "audio",
        ),
        (
            Rr3OtaHealth {
                config_ok: false,
                ..ok
            },
            "config",
        ),
        (
            Rr3OtaHealth {
                dialog_idle: false,
                ..ok
            },
            "dialog-idle",
        ),
    ] {
        assert_eq!(g.rr3_tick(6_500, &bad), Rr3OtaAction::Wait(reason));
        assert_eq!(g.rr3_tick(10_500, &ok), Rr3OtaAction::Wait("stabilizing"));
        assert_eq!(g.rr3_tick(20_499, &ok), Rr3OtaAction::Wait("stabilizing"));
        assert_eq!(g.rr3_tick(20_500, &ok), Rr3OtaAction::Confirm);
        g = Rr3OtaGate::rr3_new(0);
        assert_eq!(g.rr3_tick(0, &ok), Rr3OtaAction::Wait("stabilizing"));
        assert_eq!(g.rr3_tick(6_000, &ok), Rr3OtaAction::Wait("stabilizing"));
    }
}

#[test]
fn gate_timeout_never_confirms() {
    let mut g = Rr3OtaGate::rr3_new(0);
    let bad = Rr3OtaHealth {
        audio_ready: false,
        ..rr3_ok_health()
    };
    assert_eq!(g.rr3_tick(0, &bad), Rr3OtaAction::Wait("audio"));
    assert_eq!(g.rr3_tick(29_999, &bad), Rr3OtaAction::Wait("audio"));
    assert_eq!(g.rr3_tick(30_000, &bad), Rr3OtaAction::TimedOut("audio"));
    assert_eq!(g.rr3_state(), Rr3OtaGateState::TimedOut);
    assert_eq!(g.rr3_state().rr3_word(), "未确认(待回滚)");
    assert_eq!(g.rr3_tick(60_000, &rr3_ok_health()), Rr3OtaAction::Done);
}

#[test]
fn gate_factory_and_already_valid() {
    let mut g = Rr3OtaGate::rr3_new(0);
    let f = Rr3OtaHealth {
        factory: true,
        pending_verify: false,
        ..rr3_ok_health()
    };
    assert_eq!(g.rr3_tick(0, &f), Rr3OtaAction::FactoryReport);
    assert_eq!(g.rr3_state().rr3_name(), "factory");
    assert_eq!(g.rr3_tick(10, &f), Rr3OtaAction::Done);
    let mut g2 = Rr3OtaGate::rr3_new(0);
    let v = Rr3OtaHealth {
        pending_verify: false,
        ..rr3_ok_health()
    };
    assert_eq!(g2.rr3_tick(0, &v), Rr3OtaAction::AlreadyValid);
    assert_eq!(g2.rr3_state().rr3_word(), "已确认");
    assert_eq!(g2.rr3_tick(10, &v), Rr3OtaAction::Done);
}

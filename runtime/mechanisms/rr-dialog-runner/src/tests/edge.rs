// SPDX-License-Identifier: Apache-2.0
//! 运行器边界单测（自 tests.rs 按职责拆出，守 400 行管理档）。

use super::*;

/// 全阶段/错误种类映射：err.rs 各分支（接口阶段、播放、动作超时/拒收）必须可达。
#[test]
fn map_err_all_stages() {
    use rr_cloud_proto::Rr3ErrKind;
    use rr_dialog_mech::{Rr3ErrorCode, Rr3Stage};
    let stages = [
        Rr3Stage::Wake,
        Rr3Stage::Capture,
        Rr3Stage::Asr,
        Rr3Stage::Intent,
        Rr3Stage::Tts,
        Rr3Stage::Play,
        Rr3Stage::Act,
        Rr3Stage::Complete,
    ];
    for s in stages {
        let _ = rr3_map_err(s, Rr3ErrKind::Timeout);
        let _ = rr3_map_err(s, Rr3ErrKind::Network);
    }
    assert_eq!(
        rr3_map_err(Rr3Stage::Act, Rr3ErrKind::Timeout),
        Rr3ErrorCode::ActTimeout
    );
    assert_eq!(
        rr3_map_err(Rr3Stage::Play, Rr3ErrKind::Timeout),
        Rr3ErrorCode::PlaybackFail
    );
    assert_eq!(
        rr3_map_err(Rr3Stage::Asr, Rr3ErrKind::Timeout),
        Rr3ErrorCode::AsrTimeout
    );
}

/// 预算三元取小：总 deadline 归零时预算必为 0，云阶段受 HTTP 单跳上限钳制。
#[test]
fn budget_clamps() {
    use rr_dialog_mech::{Rr3Stage, Rr3Turn};
    let turn = Rr3Turn::new_budget(0, 0);
    assert_eq!(rr3_budget(&turn, 0, Rr3Stage::Wake, false), 0);
    let turn = Rr3Turn::new_budget(0, 10_000);
    assert!(rr3_budget(&turn, 0, Rr3Stage::Asr, true) <= 30_000);
    assert_eq!(rr3_budget(&turn, 9_999, Rr3Stage::Wake, false), 1);
}

/// 取消 token 剩余量/边界：deadline 恰好到期与已取消原因幂等。
#[test]
fn cancel_edges() {
    let t = Rr3CancelToken::new(10, 5);
    assert_eq!(t.remain_ms(9), 6);
    assert_eq!(t.remain_ms(100), 0);
    assert!(!t.is_cancelled());
    t.cancel(Rr3CancelReason::Deadline);
    assert!(t.is_cancelled());
    assert_eq!(t.poll(0), Some(Rr3CancelReason::Deadline));
    assert!(!t.cancel(Rr3CancelReason::User), "首因已锁定");
}

/// 驱动期预算触底 / 首次尝试失败重试：直接以 Rr3ScriptPort 演练。
#[test]
fn drive_budget_and_retry() {
    use rr_dialog_mech::{Rr3Stage, Rr3Turn};
    let script = serde_json::json!({
        "script": {"asr": [{"err": "server", "ms": 10}, {"ok": "hi", "ms": 20}]}
    });
    let mut ports = Rr3ScriptPort::rr3_new(&script);
    let mut turn = Rr3Turn::new_budget(0, 1_000);
    let cancel = Rr3CancelToken::new(0, 1_000);
    let got = rr3_drive(
        &mut turn,
        &mut ports,
        &cancel,
        Rr3Stage::Asr,
        true,
        |p, b| p.asr(b"pcm", b, &cancel),
    );
    let _ = got;
    let expired = Rr3Turn::new_budget(0, 0);
    let mut zero = Rr3ScriptPort::rr3_new(&serde_json::json!({"script": {"wake": []}}));
    let c2 = Rr3CancelToken::new(0, 0);
    let mut t2 = expired;
    let res = rr3_drive(&mut t2, &mut zero, &c2, Rr3Stage::Wake, false, |_, _| {
        Ok(1u8)
    });
    assert!(matches!(res, Err(Rr3Stop::Cancelled(_))), "{res:?}");
}

/// 引擎边界分支：模式词表、取消预置 feed、非法事件触发 deadline、跳过/不支持事件。
#[test]
fn engine_edge_branches() {
    use rr_dialog_mech::{Rr3Stage, Rr3Turn, Rr3TurnEvent};
    assert_eq!(Rr3BargeMode::rr3_from_name("aec"), Rr3BargeMode::Aec);
    assert_eq!(Rr3BargeMode::rr3_from_name("other"), Rr3BargeMode::None);
    let mut ports = Rr3ScriptPort::rr3_new(&serde_json::json!({"script": {}}));
    let cancel = Rr3CancelToken::new(0, 10);
    cancel.cancel(Rr3CancelReason::Shutdown);
    let mut turn = Rr3Turn::new_budget(0, 100);
    assert!(matches!(
        crate::run::rr3_feed(&mut ports, &mut turn, &cancel, Rr3TurnEvent::Wake),
        Err(Rr3Stop::Cancelled(Rr3CancelReason::Shutdown))
    ));
    let cancel2 = Rr3CancelToken::new(0, 100);
    let mut turn2 = Rr3Turn::new_budget(0, 100);
    assert!(matches!(
        crate::run::rr3_feed(&mut ports, &mut turn2, &cancel2, Rr3TurnEvent::AsrDone),
        Err(Rr3Stop::Cancelled(Rr3CancelReason::Deadline))
    ));
    crate::run::rr3_emit_plan(&mut ports, Rr3Stage::Asr, Rr3Plan::Unsupported);
    assert!(ports
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, Rr3RunEvent::StageUnsupported(Rr3Stage::Asr))));
}

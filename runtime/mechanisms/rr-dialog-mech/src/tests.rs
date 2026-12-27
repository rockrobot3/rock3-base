// SPDX-License-Identifier: Apache-2.0
//! rr-dialog-mech 契约一致性与 FSM 正反例（S38）。

use super::*;

mod golden;

const CONTRACT: &str =
    include_str!("../../../../../rock3-contracts/capability/chain-contract.toml");

#[test]
fn contract_constants() {
    assert!(CONTRACT.contains("contract = \"chain-contract\""));
    for s in Rr3TurnState::ALL {
        assert!(CONTRACT.contains(s.name()), "缺状态 {}", s.name());
    }
    for st in Rr3Stage::ALL {
        assert!(CONTRACT.contains(st.name()), "缺阶段 {}", st.name());
    }
    for ev in [
        Rr3TurnEvent::Wake,
        Rr3TurnEvent::SegmentStart,
        Rr3TurnEvent::SegmentDone,
        Rr3TurnEvent::AsrDone,
        Rr3TurnEvent::IntentDone,
        Rr3TurnEvent::TtsDone,
        Rr3TurnEvent::PlayDone,
        Rr3TurnEvent::ActDone,
        Rr3TurnEvent::VerifyOk,
        Rr3TurnEvent::VerifySkipped,
    ] {
        assert!(CONTRACT.contains(ev.name()), "缺事件 {}", ev.name());
    }
    for code in [
        Rr3ErrorCode::NetworkTimeout,
        Rr3ErrorCode::Server5xx,
        Rr3ErrorCode::RateLimited,
        Rr3ErrorCode::AsrTimeout,
        Rr3ErrorCode::TtsTimeout,
        Rr3ErrorCode::LlmTimeout,
        Rr3ErrorCode::AsrBad,
        Rr3ErrorCode::ParseError,
        Rr3ErrorCode::Quota,
        Rr3ErrorCode::TtsUnsupported,
        Rr3ErrorCode::NoSpeech,
        Rr3ErrorCode::TooLong,
        Rr3ErrorCode::Noise,
        Rr3ErrorCode::SegmentOverflow,
        Rr3ErrorCode::PlaybackFail,
        Rr3ErrorCode::ActuatorRejected,
        Rr3ErrorCode::ActTimeout,
        Rr3ErrorCode::LowBattery,
        Rr3ErrorCode::Deadline,
    ] {
        assert!(CONTRACT.contains(code.name()), "缺错误码 {}", code.name());
    }
    assert!(CONTRACT.contains("turn_deadline_ms = 45000"));
    assert!(CONTRACT.contains("play_budget_ms = 30000"));
    assert!(CONTRACT.contains("cancel_budget_ms = 200"));
    assert_eq!(TURN_DEADLINE_MS, 45_000);
    assert_eq!(PLAY_BUDGET_MS, 30_000);
    assert_eq!(CANCEL_BUDGET_MS, 200);
    assert_eq!(Rr3Stage::Play.budget_ms(), PLAY_BUDGET_MS);
    assert_eq!(Rr3Stage::Complete.budget_ms(), TURN_DEADLINE_MS);
}

#[test]
fn turn_reaches_done() {
    let mut t = Rr3Turn::new(0);
    assert_eq!(t.state(), Rr3TurnState::Idle);
    let seq = [
        (Rr3TurnEvent::Wake, Rr3TurnState::Listening, Rr3Stage::Wake),
        (
            Rr3TurnEvent::SegmentStart,
            Rr3TurnState::Segmenting,
            Rr3Stage::Capture,
        ),
        (
            Rr3TurnEvent::SegmentDone,
            Rr3TurnState::Recognizing,
            Rr3Stage::Asr,
        ),
        (
            Rr3TurnEvent::AsrDone,
            Rr3TurnState::Thinking,
            Rr3Stage::Intent,
        ),
        (
            Rr3TurnEvent::IntentDone,
            Rr3TurnState::Speaking,
            Rr3Stage::Tts,
        ),
        (Rr3TurnEvent::TtsDone, Rr3TurnState::Playing, Rr3Stage::Play),
        (Rr3TurnEvent::PlayDone, Rr3TurnState::Acting, Rr3Stage::Act),
        (
            Rr3TurnEvent::ActDone,
            Rr3TurnState::VerifyingEffect,
            Rr3Stage::Complete,
        ),
        (
            Rr3TurnEvent::VerifyOk,
            Rr3TurnState::Done,
            Rr3Stage::Complete,
        ),
    ];
    let mut now = 100;
    for (ev, want_state, want_stage) in seq {
        assert_eq!(t.on_event(ev, now).unwrap(), want_state);
        assert_eq!(t.stage(), want_stage);
        now += 10;
    }
    let rec = t.record(now);
    assert_eq!(rec.state, Rr3TurnState::Done);
    assert_eq!(rec.attempts, 0);
    assert_eq!(rec.error, None);
    assert_eq!(rec.elapsed_ms, now);
    assert_eq!(
        t.on_event(Rr3TurnEvent::Wake, now),
        Err(Rr3TurnErr::Terminal)
    );
}

#[test]
fn illegal_transition() {
    let mut t = Rr3Turn::new(0);
    assert_eq!(
        t.on_event(Rr3TurnEvent::AsrDone, 10),
        Err(Rr3TurnErr::IllegalTransition)
    );
    assert_eq!(t.state(), Rr3TurnState::Idle);
    t.on_event(Rr3TurnEvent::Wake, 10).unwrap();
    assert_eq!(
        t.on_event(Rr3TurnEvent::PlayDone, 20),
        Err(Rr3TurnErr::IllegalTransition)
    );
}

#[test]
fn deadline_cancels() {
    let mut t = Rr3Turn::new(0);
    assert_eq!(t.tick(TURN_DEADLINE_MS - 1), Rr3TurnTick::Idle);
    assert_eq!(
        t.tick(TURN_DEADLINE_MS),
        Rr3TurnTick::Cancelled(Rr3CancelReason::Deadline)
    );
    assert_eq!(t.state(), Rr3TurnState::Cancelled);
    assert_eq!(t.cancel_reason(), Some(Rr3CancelReason::Deadline));
    let rec = t.record(TURN_DEADLINE_MS);
    assert_eq!(rec.cancel, Some(Rr3CancelReason::Deadline));
    assert_eq!(rec.elapsed_ms, TURN_DEADLINE_MS);
}

#[test]
fn cancel_wins_before() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 10).unwrap();
    assert_eq!(
        t.on_event(Rr3TurnEvent::Cancel, 20).unwrap(),
        Rr3TurnState::Cancelled
    );
    assert_eq!(t.cancel_reason(), Some(Rr3CancelReason::User));
    assert_eq!(t.tick(30), Rr3TurnTick::Idle);
}

#[test]
fn cancel_with_reason_and_terminal() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 10).unwrap();
    assert!(t.cancel_with(Rr3CancelReason::Deadline, 40));
    assert_eq!(t.state(), Rr3TurnState::Cancelled);
    assert_eq!(t.cancel_reason(), Some(Rr3CancelReason::Deadline));
    let rec = t.record(50);
    assert_eq!(rec.cancel, Some(Rr3CancelReason::Deadline));
    assert_eq!(rec.marks[Rr3TurnEvent::Cancel as usize], Some(40));
    assert!(
        !t.cancel_with(Rr3CancelReason::User, 60),
        "终态后不得改写取消原因"
    );
    assert_eq!(t.cancel_reason(), Some(Rr3CancelReason::Deadline));
}

#[test]
fn retry_fail_cloud() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentStart, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentDone, 0).unwrap();
    assert_eq!(t.stage(), Rr3Stage::Asr);
    assert_eq!(
        t.on_fail(Rr3ErrorCode::NetworkTimeout, 100).unwrap(),
        Rr3TurnState::Recognizing
    );
    assert_eq!(t.attempts(), 1);
    assert_eq!(
        t.on_fail(Rr3ErrorCode::AsrBad, 200).unwrap(),
        Rr3TurnState::Failed
    );
    assert_eq!(t.error(), Some(Rr3ErrorCode::AsrBad));
}

#[test]
fn retry_budget_out() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentStart, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentDone, 0).unwrap();
    assert_eq!(
        t.on_fail(Rr3ErrorCode::RateLimited, 10).unwrap(),
        Rr3TurnState::Recognizing
    );
    assert_eq!(
        t.on_fail(Rr3ErrorCode::RateLimited, 20).unwrap(),
        Rr3TurnState::Recognizing
    );
    assert_eq!(
        t.on_fail(Rr3ErrorCode::RateLimited, 30).unwrap(),
        Rr3TurnState::Failed
    );
    assert_eq!(t.error(), Some(Rr3ErrorCode::RateLimited));
    assert_eq!(
        t.on_fail(Rr3ErrorCode::RateLimited, 40),
        Err(Rr3TurnErr::Terminal)
    );
}

#[test]
fn nonretry_stage_fail() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentStart, 0).unwrap();
    assert_eq!(
        t.on_fail(Rr3ErrorCode::SegmentOverflow, 10).unwrap(),
        Rr3TurnState::Failed
    );
    assert_eq!(t.error(), Some(Rr3ErrorCode::SegmentOverflow));
    assert_eq!(t.attempts(), 0);
}

#[test]
fn stage_timeout_retry() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentStart, 0).unwrap();
    t.on_event(Rr3TurnEvent::SegmentDone, 0).unwrap();
    let budget = Rr3Stage::Asr.budget_ms();
    assert_eq!(t.tick(budget), Rr3TurnTick::Retry);
    assert_eq!(t.attempts(), 1);
    assert_eq!(
        t.on_fail(Rr3ErrorCode::AsrTimeout, budget + 10).unwrap(),
        Rr3TurnState::Recognizing
    );
    assert_eq!(
        t.on_fail(Rr3ErrorCode::AsrTimeout, budget + 20).unwrap(),
        Rr3TurnState::Failed
    );
    assert_eq!(t.error(), Some(Rr3ErrorCode::AsrTimeout));
}

/// N-21④：事件到达时已超 deadline 不得 Ok 静默，须回 Deadline 并落取消账。
#[test]
fn on_event_deadline_is_error() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    assert_eq!(
        t.on_event(Rr3TurnEvent::SegmentStart, TURN_DEADLINE_MS),
        Err(Rr3TurnErr::Deadline)
    );
    assert_eq!(t.state(), Rr3TurnState::Cancelled);
    assert_eq!(t.cancel_reason(), Some(Rr3CancelReason::Deadline));
    let rec = t.record(TURN_DEADLINE_MS);
    assert_eq!(
        rec.marks[Rr3TurnEvent::Cancel as usize],
        Some(TURN_DEADLINE_MS)
    );
}

/// N-21③：播报开始后 deadline 重锚为独立播报预算，不再受认知预算截断。
#[test]
fn extend_deadline_replaces_cognitive_budget() {
    let mut t = Rr3Turn::new_budget(0, 15_000);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    t.extend_deadline(PLAY_BUDGET_MS);
    assert_eq!(t.deadline_ms(), PLAY_BUDGET_MS);
    assert_eq!(t.tick(20_000), Rr3TurnTick::Idle);
    assert_eq!(
        t.tick(PLAY_BUDGET_MS),
        Rr3TurnTick::Cancelled(Rr3CancelReason::Deadline)
    );
}

#[test]
fn nonretry_timeout_fail() {
    let mut t = Rr3Turn::new(0);
    t.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    assert_eq!(
        t.tick(Rr3Stage::Wake.budget_ms()),
        Rr3TurnTick::Failed(Rr3ErrorCode::Deadline)
    );
    assert_eq!(t.state(), Rr3TurnState::Failed);
}

#[test]
fn marks_track_events() {
    let mut t = Rr3Turn::new(0);
    let seq = [
        Rr3TurnEvent::Wake,
        Rr3TurnEvent::SegmentStart,
        Rr3TurnEvent::SegmentDone,
        Rr3TurnEvent::AsrDone,
        Rr3TurnEvent::IntentDone,
        Rr3TurnEvent::TtsDone,
        Rr3TurnEvent::PlayDone,
        Rr3TurnEvent::ActDone,
        Rr3TurnEvent::VerifyOk,
    ];
    for (i, ev) in seq.into_iter().enumerate() {
        t.on_event(ev, (i as u64 + 1) * 10).unwrap();
    }
    let rec = t.record(100);
    let marks: [u64; 4] = [5, 6, 7, 8].map(|i| rec.marks[i].expect("四阶段事件时点"));
    assert_eq!(marks, [60, 70, 80, 90], "四阶段时点严格单调");
    let mut t2 = Rr3Turn::new(0);
    t2.on_event(Rr3TurnEvent::Wake, 0).unwrap();
    assert!(matches!(
        t2.tick(TURN_DEADLINE_MS),
        Rr3TurnTick::Cancelled(_)
    ));
    let rec2 = t2.record(TURN_DEADLINE_MS);
    assert!(
        rec2.marks[5..=8].iter().all(Option::is_none),
        "未达四阶段时点如实缺席"
    );
}

#[test]
fn error_matrix_shape() {
    assert!(Rr3ErrorCode::NetworkTimeout.retryable());
    assert!(Rr3ErrorCode::Server5xx.retryable());
    assert!(Rr3ErrorCode::RateLimited.retryable());
    assert!(!Rr3ErrorCode::Quota.retryable());
    assert!(!Rr3ErrorCode::LowBattery.retryable());
    assert_eq!(
        Rr3TurnState::ALL.iter().filter(|s| s.is_terminal()).count(),
        3
    );
    assert_eq!(Rr3Stage::ALL.len(), 8);
    assert!(Rr3Stage::Asr.retryable());
    assert!(!Rr3Stage::Act.retryable());
    assert!(CONTRACT.contains("esp32_classic = \"no_go\""));
    assert!(CONTRACT.contains("k1_k3 = \"pending_hardware\""));
}

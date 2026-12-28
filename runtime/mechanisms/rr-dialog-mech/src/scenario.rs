// SPDX-License-Identifier: Apache-2.0
//! 固定场景（R2-e）：本地离线应答（classic 无云闭环）的合法迁移序列收拢在
//! 机制核内，应用层不再手写轮次事件序列；注入时钟语义与运行器一致。

use crate::{Rr3ErrorCode, Rr3Turn, Rr3TurnEvent, Rr3TurnRecord};

const RR3_LOCAL_EVENTS: [Rr3TurnEvent; 6] = [
    Rr3TurnEvent::AsrDone,
    Rr3TurnEvent::IntentDone,
    Rr3TurnEvent::TtsDone,
    Rr3TurnEvent::PlayDone,
    Rr3TurnEvent::ActDone,
    Rr3TurnEvent::VerifySkipped,
];

/// 本地应答场景：开场 Wake/Segment* →（可选失败落 on_fail）→ 六步合法序列；
/// 任一步超 deadline 即取消并停止后续事件。返回终态记录。
pub fn rr3_local_ack<F: FnMut() -> u64>(mut now: F, fail: Option<Rr3ErrorCode>) -> Rr3TurnRecord {
    let start = now();
    let mut turn = Rr3Turn::new(start);
    let mut opened = true;
    for ev in [
        Rr3TurnEvent::Wake,
        Rr3TurnEvent::SegmentStart,
        Rr3TurnEvent::SegmentDone,
    ] {
        if turn.on_event(ev, now()).is_err() {
            opened = false;
            break;
        }
    }
    if !opened {
        return turn.record(now());
    }
    if let Some(code) = fail {
        let _ = turn.on_fail(code, now());
        return turn.record(now());
    }
    for ev in RR3_LOCAL_EVENTS {
        if turn.on_event(ev, now()).is_err() {
            break;
        }
    }
    turn.record(now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ack_done() {
        let r = rr3_local_ack(|| 10, None);
        assert_eq!(r.state.name(), "Done");
        assert!(!r.effect_verified, "本地无回读按 VerifySkipped");
        assert_eq!(r.marks[Rr3TurnEvent::VerifySkipped as usize], Some(10));
    }

    #[test]
    fn local_ack_fail_and_deadline() {
        let r = rr3_local_ack(|| 0, Some(Rr3ErrorCode::NoSpeech));
        assert_eq!(r.state.name(), "Failed");
        assert_eq!(r.error, Some(Rr3ErrorCode::NoSpeech));
        let first = std::cell::Cell::new(true);
        let r = rr3_local_ack(
            || {
                if first.replace(false) {
                    0
                } else {
                    46_000
                }
            },
            None,
        );
        assert_eq!(r.state.name(), "Cancelled", "开场后超 deadline 落取消");
    }
}

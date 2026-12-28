// SPDX-License-Identifier: Apache-2.0
//! 黄金向量复放（§0.18 R2-a）：契约 `wire/golden/dialog-runner/*.json` 双端复用。

use std::format;
use std::string::{String, ToString};
use std::vec::Vec;

use rr_dialog_mech::{Rr3CancelReason, Rr3ErrorCode};
use serde_json::Value;

use super::{rr3_caps, Rr3ScriptPort};
use crate::*;

const VECTORS: [(&str, &str); 9] = [
    (
        "success",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/success.json"),
    ),
    (
        "asr_empty",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/asr_empty.json"),
    ),
    (
        "tts_class",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/tts_class.json"),
    ),
    (
        "retry3",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/retry3.json"),
    ),
    (
        "deadline",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/deadline.json"),
    ),
    (
        "cancel",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/cancel.json"),
    ),
    (
        "play_timeout",
        include_str!(
            "../../../../../../rock3-contracts/wire/golden/dialog-runner/play_timeout.json"
        ),
    ),
    (
        "actions_say",
        include_str!(
            "../../../../../../rock3-contracts/wire/golden/dialog-runner/actions_say.json"
        ),
    ),
    (
        "caps_skip",
        include_str!("../../../../../../rock3-contracts/wire/golden/dialog-runner/caps_skip.json"),
    ),
];

fn rr3_ack_name(a: Rr3PlayAck) -> &'static str {
    match a {
        Rr3PlayAck::Played => "played",
        Rr3PlayAck::Queued => "queued",
        Rr3PlayAck::Stopped => "stopped",
        Rr3PlayAck::Timeout => "timeout",
    }
}

fn rr3_ev_name(ev: Rr3RunEvent) -> String {
    match ev {
        Rr3RunEvent::StageStart(s) => format!("start:{}", s.name()),
        Rr3RunEvent::StageSkipped(s) => format!("skip:{}", s.name()),
        Rr3RunEvent::StageUnsupported(s) => format!("unsup:{}", s.name()),
        Rr3RunEvent::StageFail(s, c) => format!("fail:{}:{}", s.name(), c.name()),
        Rr3RunEvent::StageRetry(s, n) => format!("retry:{}:{n}", s.name()),
        Rr3RunEvent::ActionPhase(p) => match p {
            Rr3ActionPhase::Intent => "phase:intent".to_string(),
            Rr3ActionPhase::Say => "phase:say".to_string(),
        },
        Rr3RunEvent::PlayAck(a) => format!("ack:{}", rr3_ack_name(a)),
        Rr3RunEvent::PlayoutStopped { played_ms, sealed } => {
            format!("stop:{played_ms}:{}", u8::from(sealed))
        }
        Rr3RunEvent::Done => "done".to_string(),
        Rr3RunEvent::Cancelled(r) => format!("cancel:{}", r.name()),
    }
}

fn rr3_check_core(exp: &Value, out: &Rr3RunOutcome) -> Result<(), String> {
    let state = out.record.state.name();
    let want = exp["state"].as_str().ok_or("expect.state")?;
    if state != want {
        return Err(format!("state={state} want={want}"));
    }
    let err = out.record.error.map(Rr3ErrorCode::name);
    let want_err = exp["error"].as_str();
    if err != want_err {
        return Err(format!("error={err:?} want={want_err:?}"));
    }
    let cancel = out.record.cancel.map(Rr3CancelReason::name);
    let want_cancel = exp["cancel"].as_str();
    if cancel != want_cancel {
        return Err(format!("cancel={cancel:?} want={want_cancel:?}"));
    }
    let want_att = exp["attempts"].as_u64().ok_or("expect.attempts")?;
    if u64::from(out.record.attempts) != want_att {
        return Err(format!("attempts={} want={want_att}", out.record.attempts));
    }
    let want_ms = exp["elapsed_ms"].as_u64().ok_or("expect.elapsed_ms")?;
    if out.record.elapsed_ms != want_ms {
        return Err(format!("elapsed={} want={want_ms}", out.record.elapsed_ms));
    }
    let want_play = exp["played_ms"].as_u64().ok_or("expect.played_ms")?;
    if u64::from(out.played_ms) != want_play {
        return Err(format!("played={} want={want_play}", out.played_ms));
    }
    let want_ver = exp["effect_verified"].as_bool().ok_or("effect_verified")?;
    if out.record.effect_verified != want_ver {
        return Err(format!(
            "verified={} want={want_ver}",
            out.record.effect_verified
        ));
    }
    Ok(())
}

fn rr3_check_budgets(exp: &Value, port: &Rr3ScriptPort) -> Result<(), String> {
    let Some(want) = exp["budgets"].as_object() else {
        return Ok(());
    };
    let got = port.budgets.borrow();
    for (k, arr) in want {
        let w: Vec<u32> = arr
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_u64().map(|v| v as u32))
                    .collect()
            })
            .unwrap_or_default();
        let g = got.get(k).cloned().unwrap_or_default();
        if g != w {
            return Err(format!("budget {k}={g:?} want={w:?}"));
        }
    }
    Ok(())
}

fn rr3_check_events(exp: &Value, port: &Rr3ScriptPort) -> Result<(), String> {
    let Some(arr) = exp["events"].as_array() else {
        return Ok(());
    };
    let want: Vec<String> = arr
        .iter()
        .filter_map(|x| x.as_str().map(ToString::to_string))
        .collect();
    let got: Vec<String> = port
        .events
        .borrow()
        .iter()
        .map(|e| rr3_ev_name(*e))
        .collect();
    if got != want {
        return Err(format!("events={got:?} want={want:?}"));
    }
    Ok(())
}

fn rr3_golden(raw: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let caps = rr3_caps(&v["caps"]);
    let mut port = Rr3ScriptPort::rr3_new(&v);
    let trace = v["trace"].as_u64().unwrap_or(1);
    let out = rr3_run_turn(&mut port, &caps, &[1, 2, 3], trace);
    rr3_check_core(&v["expect"], &out)?;
    rr3_check_budgets(&v["expect"], &port)?;
    rr3_check_events(&v["expect"], &port)
}

#[test]
fn text_turn_skips_asr() {
    let v: Value = serde_json::from_str(include_str!(
        "../../../../../../rock3-contracts/wire/golden/dialog-runner/success.json"
    ))
    .unwrap();
    let caps = rr3_caps(&v["caps"]);
    let mut port = Rr3ScriptPort::rr3_new(&v);
    let out = rr3_run_turn_text(&mut port, &caps, "打开客厅灯", 7);
    assert_eq!(out.record.state.name(), "Done", "文本轮应直达 Done");
    let events: Vec<String> = port
        .events
        .borrow()
        .iter()
        .map(|e| rr3_ev_name(*e))
        .collect();
    assert!(
        events.contains(&"skip:asr".to_string()),
        "文本轮须申报 skip:asr: {events:?}"
    );
    assert!(
        !events.contains(&"start:asr".to_string()),
        "文本轮不得启动 ASR 端口: {events:?}"
    );
    assert!(out.record.effect_verified, "文本轮动作回执仍需核验");
}

#[test]
fn golden_vectors() {
    for (name, raw) in VECTORS {
        rr3_golden(raw).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

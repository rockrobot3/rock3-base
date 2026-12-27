// SPDX-License-Identifier: Apache-2.0
//! 对话轮黄金向量复放：契约 `wire/golden/dialog-turn/*.json` 逐条驱动 FSM。

use super::super::*;
use std::format;
use std::string::{String, ToString};

const GOLDEN_NORMAL: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/normal.json");
const GOLDEN_FAILURE: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/failure.json");
const GOLDEN_CANCEL: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/cancel.json");
const GOLDEN_TIMEOUT: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/timeout.json");
const GOLDEN_RETRY: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/retry.json");
const GOLDEN_QUOTA: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/quota.json");
const GOLDEN_SKIP: &str =
    include_str!("../../../../../../rock3-contracts/wire/golden/dialog-turn/verify_skipped.json");

fn golden_step(t: &mut Rr3Turn, step: &serde_json::Value) -> Result<(), String> {
    let at = step["at_ms"].as_u64().ok_or("at_ms")?;
    match step["kind"].as_str().ok_or("kind")? {
        "event" => {
            let name = step["value"].as_str().ok_or("value")?;
            let ev = Rr3TurnEvent::from_name(name).ok_or_else(|| format!("事件未定义: {name}"))?;
            t.on_event(ev, at).map_err(|e| format!("{name}: {e:?}"))?;
        }
        "fail" => {
            let name = step["code"].as_str().ok_or("code")?;
            let code =
                Rr3ErrorCode::from_name(name).ok_or_else(|| format!("错误码未定义: {name}"))?;
            t.on_fail(code, at).map_err(|e| format!("{name}: {e:?}"))?;
        }
        "tick" => {
            let _ = t.tick(at);
        }
        other => return Err(format!("未知步骤类型: {other}")),
    }
    Ok(())
}

fn golden_run(raw: &str) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let mut t = Rr3Turn::new(0);
    let steps = v["steps"].as_array().ok_or("缺 steps")?;
    for step in steps {
        golden_step(&mut t, step)?;
    }
    let exp = &v["expect"];
    let want_state = exp["state"].as_str().ok_or("expect.state")?;
    if t.state().name() != want_state {
        return Err(format!("state={} want={want_state}", t.state().name()));
    }
    let want_err = exp["error"].as_str();
    if t.error().map(Rr3ErrorCode::name) != want_err {
        return Err(format!(
            "error={:?} want={want_err:?}",
            t.error().map(Rr3ErrorCode::name)
        ));
    }
    let want_cancel = exp["cancel"].as_str();
    if t.cancel_reason().map(Rr3CancelReason::name) != want_cancel {
        return Err(format!(
            "cancel={:?} want={want_cancel:?}",
            t.cancel_reason().map(Rr3CancelReason::name)
        ));
    }
    let want_attempts = exp["attempts"].as_u64().ok_or("expect.attempts")?;
    if u64::from(t.attempts()) != want_attempts {
        return Err(format!("attempts={} want={want_attempts}", t.attempts()));
    }
    let last_at = v["steps"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|s| s["at_ms"].as_u64())
        .ok_or("last at_ms")?;
    let want_elapsed = exp["elapsed_ms"].as_u64().ok_or("expect.elapsed_ms")?;
    if t.record(last_at).elapsed_ms != want_elapsed {
        return Err(format!(
            "elapsed_ms={} want={want_elapsed}",
            t.record(last_at).elapsed_ms
        ));
    }
    if let Some(want) = exp["effect_verified"].as_bool() {
        if t.record(last_at).effect_verified != want {
            return Err(format!(
                "effect_verified={} want={want}",
                t.record(last_at).effect_verified
            ));
        }
    }
    Ok(())
}

#[test]
fn golden_fsm_match() {
    for (name, raw) in [
        ("normal", GOLDEN_NORMAL),
        ("failure", GOLDEN_FAILURE),
        ("cancel", GOLDEN_CANCEL),
        ("timeout", GOLDEN_TIMEOUT),
        ("retry", GOLDEN_RETRY),
        ("quota", GOLDEN_QUOTA),
        ("verify_skipped", GOLDEN_SKIP),
    ] {
        golden_run(raw).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

// SPDX-License-Identifier: Apache-2.0
//! conn 发布/路由全路径单测：在进程内直调 rr3_publish / rr3_route_call /
//! rr3_route_response，覆盖归属门、扇出、低电兜底与 rr3.call 在途回程。

use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::registry::{Rr3FanFrame, Rr3SendMiss};

fn rr3_facts(name: &str, exposes: &[&str]) -> crate::manifest::Rr3ManifestFacts {
    let rpc = if exposes.is_empty() {
        String::new()
    } else {
        let list = exposes
            .iter()
            .map(|t| format!("\"{t}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[rpc]\nexposes = [{list}]\n\n")
    };
    let text = format!(
        r#"[manifest]
schema_version = 1
name = "{name}"
version = "0.0.1"
type = "module"
lang = "rust"
entry = "/usr/bin/{name}"

[events]
publishes = []
subscribes = []

{rpc}[resources]
restart_policy = "never"

[health]
heartbeat_ms = 100
watchdog_timeout_ms = 500
"#
    );
    crate::manifest::rr3_manifest_parse(&text).expect("manifest")
}

fn rr3_topics() -> Rr3TopicSet {
    rr_registry::rr3_topic_parse(
        r#"schema_version = 1
[[owner]]
name = "rr3-sima"
[[topic]]
name = "rr3-sima/ping/state"
kind = "event"
owner = "rr3-sima"
[[owner]]
name = "rr3-power"
[[topic]]
name = "rr3-power/battery/low"
kind = "event"
owner = "rr3-power"
[[topic]]
name = "rr3-power/battery/ok"
kind = "event"
owner = "rr3-power"
[[topic]]
name = "rr3-cal/echo/state"
kind = "event"
owner = "rr3-cal"
"#,
    )
}

fn rr3_ctx() -> Rr3ConnCtx {
    let mut ctx = super::rr3_test_ctx();
    ctx.topics = Arc::new(rr3_topics());
    ctx
}

fn rr3_reg(ctx: &Rr3ConnCtx, name: &str, exposes: &[&str]) -> (u64, mpsc::Receiver<Rr3FanFrame>) {
    let (tx, rx) = mpsc::sync_channel(64);
    let task = rr3_lock(&ctx.shared)
        .rr3_reg_add(&rr3_facts(name, exposes), tx, 0)
        .expect("注册入表");
    (task, rx)
}

fn rr3_peer(task: u64, name: &str) -> Rr3Peer {
    Rr3Peer::rr3_new(task, name.to_string(), Arc::new(AtomicBool::new(false)))
}

#[test]
fn publish_paths_and_low_power() {
    let ctx = rr3_ctx();
    let (me_task, _me_rx) = rr3_reg(&ctx, "rr3-sima", &[]);
    let (_other_task, other_rx) = rr3_reg(&ctx, "rr3-simb", &[]);
    let (pow_task, _pow_rx) = rr3_reg(&ctx, "rr3-power", &[]);
    let me = rr3_peer(me_task, "rr3-sima");
    let pow = rr3_peer(pow_task, "rr3-power");
    let (client, writer) = UnixStream::pair().expect("pair");
    let out = Arc::new(Mutex::new(writer));
    let body = json!({"topic": "rr3-sima/ping/state", "msg": 1}).to_string();
    let flow = super::super::publish::rr3_publish(&out, &ctx, &me, body.as_bytes()).unwrap();
    assert!(matches!(flow, Rr3Flow::Keep));
    let f = other_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("扇出帧");
    assert_eq!(f.header.src_task, me_task);
    drop(client);
    let bad = super::super::publish::rr3_publish(&out, &ctx, &me, b"not-json").unwrap();
    assert!(matches!(bad, Rr3Flow::Keep));
    let no_topic = super::super::publish::rr3_publish(&out, &ctx, &me, b"{}").unwrap();
    assert!(matches!(no_topic, Rr3Flow::Keep));
    let deny = super::super::publish::rr3_publish(
        &out,
        &ctx,
        &me,
        br#"{"topic":"rr3-power/battery/low"}"#,
    )
    .unwrap();
    assert!(matches!(deny, Rr3Flow::Keep));
    let low = super::super::publish::rr3_publish(
        &out,
        &ctx,
        &pow,
        br#"{"topic":"rr3-power/battery/low","percent":7,"voltage_mv":3200}"#,
    )
    .unwrap();
    assert!(matches!(low, Rr3Flow::Keep));
    let low2 = super::super::publish::rr3_publish(
        &out,
        &ctx,
        &pow,
        br#"{"topic":"rr3-power/battery/low","percent":6}"#,
    )
    .unwrap();
    assert!(matches!(low2, Rr3Flow::Keep));
    let ok = super::super::publish::rr3_publish(
        &out,
        &ctx,
        &pow,
        br#"{"topic":"rr3-power/battery/ok","percent":90,"voltage_mv":4100}"#,
    )
    .unwrap();
    assert!(matches!(ok, Rr3Flow::Keep));
    let ok2 = super::super::publish::rr3_publish(
        &out,
        &ctx,
        &pow,
        br#"{"topic":"rr3-power/battery/ok","percent":90}"#,
    )
    .unwrap();
    assert!(matches!(ok2, Rr3Flow::Keep));
}

#[test]
fn route_call_and_response() {
    let ctx = rr3_ctx();
    let (caller_task, caller_rx) = rr3_reg(&ctx, "rr3-sima", &[]);
    let (callee_task, callee_rx) = rr3_reg(&ctx, "rr3-cal", &["rr3-cal/echo/state"]);
    let caller = rr3_peer(caller_task, "rr3-sima");
    let callee = rr3_peer(callee_task, "rr3-cal");
    let (_client, writer) = UnixStream::pair().expect("pair");
    let out = Arc::new(Mutex::new(writer));
    let params = json!({"topic": "rr3-cal/echo/state"});
    let body = json!({"id": 42, "method": "rr3.echo"}).to_string();
    let flow =
        super::super::route::rr3_route_call(&out, &ctx, &caller, 42, &params, body.as_bytes())
            .unwrap();
    assert!(matches!(flow, Rr3Flow::Keep));
    let req = callee_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("收到转发 Request");
    assert_eq!(req.header.src_task, caller_task);
    assert_eq!(req.header.dst_task, callee_task);
    assert_eq!(req.header.trace_id, caller_task);
    let mut resp = (*req).clone();
    resp.header.trace_id = caller_task;
    resp.header.src_task = callee_task;
    let rbody = json!({"id": 42, "result": {"ok": true}}).to_string();
    let flow =
        super::super::route::rr3_route_response(&out, &ctx, &callee, &resp, rbody.as_bytes())
            .unwrap();
    assert!(matches!(flow, Rr3Flow::Keep));
    let got = caller_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("收到回程 Response");
    assert_eq!(got.header.dst_task, caller_task);
    // 拒法：畸形参数 / 缺 topic / trace_id=0 / 无在途登记。
    let bad =
        super::super::route::rr3_route_call(&out, &ctx, &caller, 43, &json!({}), b"{}").unwrap();
    assert!(matches!(bad, Rr3Flow::Keep));
    let mut zero = resp.clone();
    zero.header.trace_id = 0;
    let flow = super::super::route::rr3_route_response(&out, &ctx, &callee, &zero, b"{}").unwrap();
    assert!(matches!(flow, Rr3Flow::Keep));
    let no_bind =
        super::super::route::rr3_route_response(&out, &ctx, &callee, &resp, br#"{"id":99}"#)
            .unwrap();
    assert!(matches!(no_bind, Rr3Flow::Keep));
    let _ = Rr3SendMiss::Gone;
}

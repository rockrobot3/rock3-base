// SPDX-License-Identifier: Apache-2.0
//! 一次性类角色（批904 自 `sim_peer` 拆出）：`publish_once`/`call_once`/
//! `exit_clean`/`abort` 四臂，做完一件事即退场。收帧/喂狗原语在父册。

use std::os::unix::net::UnixStream;

use rr_ipc::Rr3PayloadType;
use serde_json::{json, Value};

use super::{rr3_beat, rr3_drain_incoming, rr3_peer_env, rr3_send, rr3_wait_reply};

/// publish_once：主题名从自己的 manifest 取（约定 2），不硬编码；发一帧后喂一颗
/// 心跳退出。
pub(super) fn rr3_peer_once(stream: &mut UnixStream, task: u64, text: &str) -> Result<(), String> {
    let topic = rr3_first_publish(text).ok_or("publish_once 需要 publishes 非空")?;
    rr3_send(
        stream,
        Rr3PayloadType::Event,
        task,
        &json!({"topic": topic, "seq": 1}),
    )?;
    println!("sim-peer: 已发布 {topic}");
    rr3_beat(stream, task, 10)
}

/// call_once：发 `rr3.call` 并等 Response 回路；error 应答即 Err（负向判据靠它）。
pub(super) fn rr3_peer_call(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    let topic = rr3_peer_env("RR3_SIM_PEER_CALL_TOPIC")
        .ok_or_else(|| "call_once 需要 RR3_SIM_PEER_CALL_TOPIC".to_string())?;
    let args: Value = match rr3_peer_env("RR3_SIM_PEER_CALL_ARGS") {
        Some(s) => serde_json::from_str(&s)
            .map_err(|e| format!("RR3_SIM_PEER_CALL_ARGS 不是合法 JSON: {e}"))?,
        None => Value::Null,
    };
    rr3_send(
        stream,
        Rr3PayloadType::Request,
        task,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "rr3.call",
                "params": {"topic": topic, "args": args}}),
    )?;
    let reply = rr3_wait_reply(stream, 2)?;
    if reply["error"].is_object() {
        return Err(format!("call 被拒: {}", reply["error"]));
    }
    println!("sim-peer: call {topic} 回路 result={}", reply["result"]);
    rr3_beat(stream, task, 10)
}

/// exit_clean：主动 `rr3.unregister`，应答后返回即 drop 掉 stream。
pub(super) fn rr3_peer_exit(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    rr3_send(
        stream,
        Rr3PayloadType::Request,
        task,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "rr3.unregister", "params": {}}),
    )?;
    let r = rr3_wait_reply(stream, 2)?;
    if r["error"].is_object() {
        return Err(format!("退场被拒: {}", r["error"]));
    }
    println!("sim-peer: 已主动退场");
    Ok(()) // 返回即 drop 掉 stream
}

/// abort：先排空接收队列、显式 shutdown，再打死进程。
///
/// 为什么 shutdown 是判据的一部分：测试要钉的是"对端走 EOF → `unregistered`"这条
/// 读分支，而**不 close 直接 abort** 时，drain 与进程死亡之间只要又到了一帧广播，
/// 内核就把关闭改成 RST → rrd 读到 ECONNRESET → 走 `failed`（comment 口径的
/// "10 次红 1 次"；2026-11-28 CI 连续两次红）。`shutdown(Both)` 先把连接状态
/// 定格为 FIN，此后再 abort 不改变 rrd 看到的 EOF；"进程被暴力终止"的语义保留
/// （不 unregister、不跑析构），FIN/RST 双路归 Task 11 的崩溃检测。
pub(super) fn rr3_peer_abort(stream: &mut UnixStream, task: u64) -> Result<(), String> {
    rr3_beat(stream, task, 10)?;
    rr3_drain_incoming(stream)?;
    println!("sim-peer: 即将 abort");
    let _ = stream.shutdown(std::net::Shutdown::Both);
    std::process::abort();
}
/// `events.publishes[0]`（约定 2）。取不到返回 None，由调用方决定是不是错。
fn rr3_first_publish(text: &str) -> Option<String> {
    let root: toml::Value = text.parse().ok()?;
    root.get("events")?
        .get("publishes")?
        .as_array()?
        .first()?
        .as_str()
        .map(str::to_string)
}

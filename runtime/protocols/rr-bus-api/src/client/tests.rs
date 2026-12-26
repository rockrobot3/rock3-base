// SPDX-License-Identifier: Apache-2.0
//! 总线客户端用例：假 rrd 的帧面夹具（请求/事件/心跳）、注册与心跳、
//! 上行调用与订阅分发——判据只读线上字节，不碰真实 rrd。

use super::conn::{rr3_bus_path, rr3_now_ns};

use super::*;

use rr_core::{RR3_METHOD_CALL, RR3_TASK_RRD};

use rr_ipc::{
    opcode, rr3_body_encode, rr3_body_split, rr3_frame_read, rr3_frame_write, Rr3Frame, Rr3Header,
    Rr3PayloadType, RR3_BUS_PATH_ENV, RR3_FRAMING_PLEN_CAP_DEFAULT, RR3_UDS_PATH_DEFAULT,
};

use serde_json::{json, Value};

use std::os::unix::net::{UnixListener, UnixStream};

use std::path::{Path, PathBuf};

use std::sync::mpsc;

use std::sync::{Arc, Mutex};

use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANIFEST: &str = "[manifest]\nschema_version = 1\nname = \"rr3-bus-t\"\nversion = \"0.0.1\"\ntype = \"module\"\nlang = \"rust\"\nentry = \"/bin/true\"\n\n[events]\npublishes = []\nsubscribes = []\n\n[health]\nheartbeat_ms = 50\n";

/// 假 rrd 的 Request 支路：注册回 src_task=7、心跳回 accepted，别的回 noop；
/// 点名 Request 原样记账，其余回标准应答。返回 false 表示写失败、连接该收尾。
fn fake_rrd_request(
    stream: &mut UnixStream,
    v: &Value,
    log: &Arc<Mutex<Vec<(String, Value)>>>,
) -> bool {
    let method = v["method"].as_str().unwrap_or("").to_string();
    let id = v["id"].as_u64().unwrap_or(0);
    let (result, ok): (Value, bool) = match method.as_str() {
        "rr3.register" => (json!({"src_task": 7}), true),
        "rr3.heartbeat" => (json!({"beat": "accepted"}), true),
        _ => (json!({"noop": true}), true),
    };
    log.lock()
        .unwrap()
        .push((method.clone(), v["params"].clone()));
    if method != RR3_METHOD_CALL {
        let reply = if ok {
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        } else {
            v.clone()
        };
        let payload = rr3_body_encode(Rr3PayloadType::Response, reply.to_string().as_bytes());
        let out = frame_send(payload);
        rr3_frame_write(stream, &out).is_ok()
    } else {
        true
    }
}

/// 假 rrd 的 Event 支路：记账并回播一条广播。返回 false 表示写失败、连接该收尾。
fn fake_rrd_event(
    stream: &mut UnixStream,
    v: &Value,
    log: &Arc<Mutex<Vec<(String, Value)>>>,
) -> bool {
    log.lock().unwrap().push(("EVENT".into(), v.clone()));
    let payload = rr3_body_encode(
        Rr3PayloadType::Event,
        json!({"topic": "rr3-fake/echo", "echo": true})
            .to_string()
            .as_bytes(),
    );
    let out = frame_send(payload);
    rr3_frame_write(stream, &out).is_ok()
}

/// 假 rrd：收注册回 src_task=7；心跳回 accepted；Event 记账并回播一条广播；
/// 点名 Request 原样记账。行为写死（测试夹具，不是通用服务器）。
fn fake_rrd(listener: UnixListener, log: Arc<Mutex<Vec<(String, Value)>>>) {
    let (mut stream, _) = listener.accept().expect("假 rrd 应接受到连接");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    loop {
        let Some(frame) = rr3_frame_read(&mut stream).ok() else {
            return;
        };
        let Ok((ty, body)) = rr3_body_split(&frame.payload) else {
            return;
        };
        let Ok(v) = serde_json::from_slice::<Value>(&body) else {
            return;
        };
        match ty {
            Rr3PayloadType::Request => {
                if !fake_rrd_request(&mut stream, &v, &log) {
                    return;
                }
            }
            Rr3PayloadType::Event => {
                if !fake_rrd_event(&mut stream, &v, &log) {
                    return;
                }
            }
            _ => return,
        }
    }
}

fn tmp_bus_path(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "rr3-bus-t-{tag}-{}-{}.sock",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    p
}

/// 假 rrd 应答帧（三处同一构造）：SEND 头，时间戳与 CRC 按 payload 现算
fn frame_send(payload: Vec<u8>) -> Rr3Frame {
    Rr3Frame {
        header: Rr3Header {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: rr3_now_ns(),
            src_task: RR3_TASK_RRD,
            dst_task: 7,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    }
}

/// 起一台假 rrd 并返回总线路径（连接方式由调用方选）。
fn fake_on(tag: &str, log: Arc<Mutex<Vec<(String, Value)>>>) -> PathBuf {
    let path = tmp_bus_path(tag);
    let listener = UnixListener::bind(&path).unwrap();
    std::thread::spawn(move || fake_rrd(listener, log));
    path
}

fn connect_on(tag: &str, log: Arc<Mutex<Vec<(String, Value)>>>) -> (Rr3BusClient, PathBuf) {
    let path = fake_on(tag, log);
    let client = Rr3BusClient::rr3_connect_with(
        path.to_str().unwrap(),
        rr3_manifest_ident(MANIFEST).unwrap(),
        MANIFEST,
    )
    .expect("连假 rrd 应成功");
    (client, path)
}

/// 第一段：等一个不带 counters 的心跳（空增量 → params = {}）
fn wait_empty_hb(log: &Arc<Mutex<Vec<(String, Value)>>>) {
    use std::time::Instant;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let has_empty = log
            .lock()
            .unwrap()
            .iter()
            .any(|(m, p)| m == "rr3.heartbeat" && p.get("counters").is_none());
        assert!(
            has_empty || Instant::now() < deadline,
            "bump 前应出现过 params={{}} 的心跳"
        );
        if has_empty {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 第二段：等带 counters 的心跳，返回首见的 counters 快照
fn wait_counters_hb(log: &Arc<Mutex<Vec<(String, Value)>>>) -> Value {
    use std::time::Instant;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let hit = {
            let log = log.lock().unwrap();
            log.iter()
                .find(|(m, p)| m == "rr3.heartbeat" && p.get("counters").is_some())
                .map(|(_, p)| p["counters"].clone())
        };
        if let Some(c) = hit {
            return c;
        }
        assert!(Instant::now() < deadline, "bump 后应出现带 counters 的心跳");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 第三段：只看观测点之后的新增日志（旧拍仍在账上，整表倒查会撞旧值），
/// 等下一次带 counters 的心跳并返回其快照
fn wait_incr_hb(log: &Arc<Mutex<Vec<(String, Value)>>>, observed_len: usize) -> Value {
    use std::time::Instant;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let hit = {
            let log = log.lock().unwrap();
            log[observed_len..]
                .iter()
                .rev()
                .find(|(m, p)| m == "rr3.heartbeat" && p.get("counters").is_some())
                .map(|(_, p)| p["counters"].clone())
        };
        if let Some(c) = hit {
            return c;
        }
        assert!(Instant::now() < deadline, "再 bump 后应出现带增量的心跳");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 假 rrd：完成注册握手后挂起等信号，测试发令后才退场（drop stream → 对端 EOF）。
fn spawn_dead_rrd(listener: UnixListener, close_rx: mpsc::Receiver<()>) {
    std::thread::spawn(move || {
        let Ok(mut stream) = listener.accept().map(|(s, _)| s) else {
            return;
        };
        if rr3_frame_read(&mut stream).is_err() {
            return;
        }
        let payload = rr3_body_encode(
            Rr3PayloadType::Response,
            json!({"jsonrpc": "2.0", "id": 1, "result": {"src_task": 7}})
                .to_string()
                .as_bytes(),
        );
        let out = frame_send(payload);
        if rr3_frame_write(&mut stream, &out).is_err() {
            return;
        }
        let _ = close_rx.recv(); // 挂到测试发令再退场（drop stream → 对端 EOF）
    });
}

/// 总线端点 env 裁决：未设走缺省端点；合法值 trim 后生效；空/非 UTF-8 点名拒
/// （旧写法 `env::var().unwrap_or_else(缺省)` 把坏配置静默连到缺省总线）。
#[test]
fn bus_env_bad_named() {
    assert_eq!(rr3_bus_path(None).unwrap(), RR3_UDS_PATH_DEFAULT);
    assert_eq!(
        rr3_bus_path(Some(" /tmp/bus.sock ".into())).unwrap(),
        "/tmp/bus.sock"
    );
    let e = rr3_bus_path(Some("  ".into())).unwrap_err();
    assert!(
        e.contains(RR3_BUS_PATH_ENV) && e.contains("拒绝回落"),
        "{e}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::ffi::OsString::from_vec(vec![0xff]);
        assert!(rr3_bus_path(Some(bad)).unwrap_err().contains("非 UTF-8"));
    }
}

mod connect;
mod publish;
mod runtime;
mod timeout;

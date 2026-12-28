// SPDX-License-Identifier: Apache-2.0
//! ota-confirm 健康门采集与判据（0.0.8 R3-b）：面板 healthz + rrd ctl 聚合。

use std::time::Duration;

use serde_json::Value;

use super::{rr3_read_text, Rr3Conf, RR3_TASK_RRD};

fn rr3_ctl_frame(method: &str) -> rr_ipc::Rr3Frame {
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": {}
    })
    .to_string();
    let payload = rr_ipc::rr3_body_encode(rr_ipc::Rr3PayloadType::Request, body.as_bytes());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    rr_ipc::Rr3Frame {
        header: rr_ipc::Rr3Header {
            opcode: rr_ipc::opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: now,
            src_task: 0,
            dst_task: RR3_TASK_RRD,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    }
}

fn rr3_ctl_io(
    stream: &mut std::os::unix::net::UnixStream,
    method: &str,
) -> Result<Vec<u8>, String> {
    let frame = rr3_ctl_frame(method);
    rr_ipc::rr3_frame_write(&mut *stream, &frame)
        .map_err(|e| format!("写 ctl {method} 请求失败：{e:?}"))?;
    let reply = rr_ipc::rr3_frame_read(&mut *stream)
        .map_err(|e| format!("读 ctl {method} 应答失败：{e:?}"))?;
    let (ty, body) =
        rr_ipc::rr3_body_split(&reply.payload).map_err(|e| format!("应答 payload 非法：{e:?}"))?;
    if ty != rr_ipc::Rr3PayloadType::Response {
        return Err(format!("ctl {method} 应答类型 {ty:?} 非 Response"));
    }
    Ok(body)
}

fn rr3_ctl_result(v: Value, method: &str) -> Result<Value, String> {
    v.get("error").map_or_else(
        || {
            v.get("result")
                .cloned()
                .ok_or_else(|| format!("ctl {method} 应答缺 result"))
        },
        |err| {
            let msg = err.get("message").and_then(Value::as_str).unwrap_or("?");
            Err(format!("ctl {method} 被拒：{msg}"))
        },
    )
}

fn rr3_ctl_query(bus: &str, method: &str) -> Result<Value, String> {
    std::os::unix::net::UnixStream::connect(bus)
        .map_err(|e| format!("连总线 {bus} 失败：{e}"))
        .and_then(|mut stream| {
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .map_err(|e| format!("设读超时失败：{e}"))
                .and_then(|_| rr3_ctl_io(&mut stream, method))
        })
        .and_then(|body| {
            serde_json::from_slice::<Value>(&body)
                .map_err(|e| format!("ctl {method} 应答非 JSON：{e}"))
        })
        .and_then(|v| rr3_ctl_result(v, method))
}

fn rr3_panel_probe(url: &str) -> Result<Value, String> {
    ureq::get(url)
        .timeout(Duration::from_secs(2))
        .call()
        .map_err(|e| format!("面板探针 {url} 失败：{e}"))
        .and_then(|resp| {
            resp.into_string()
                .map_err(|e| format!("面板探针 {url} 读应答失败：{e}"))
        })
        .and_then(|body| {
            serde_json::from_str(&body).map_err(|e| format!("面板探针 {url} 应答非 JSON：{e}"))
        })
}

fn rr3_health_fetch(cfg: &Rr3Conf) -> Result<Value, String> {
    if let Some(path) = &cfg.health_file {
        return rr3_read_text(path, "健康夹具", 1_048_576)
            .map_err(|(e, _)| e)
            .and_then(|raw| {
                serde_json::from_str(&raw).map_err(|e| format!("健康夹具 {path} 非 JSON：{e}"))
            });
    }
    rr3_panel_probe(&cfg.panel_url).and_then(|panel| {
        rr3_ctl_query(&cfg.bus, "rr3.ctl.status").and_then(|status| {
            rr3_ctl_query(&cfg.bus, "rr3.ctl.health").map(|health| {
                serde_json::json!({
                    "panel_ok": panel.get("ok").and_then(Value::as_bool).unwrap_or(false),
                    "panel": panel,
                    "status": status,
                    "health": health,
                })
            })
        })
    })
}

fn rr3_phase_ok(rows: &Value, what: &str) -> Result<(), String> {
    let Some(arr) = rows.get("modules").and_then(Value::as_array) else {
        return Err(format!("{what} 缺 modules 数组"));
    };
    if arr.len() != 6 {
        return Err(format!("{what} 模块数 {} ≠ 6", arr.len()));
    }
    for m in arr {
        let name = m.get("name").and_then(Value::as_str).unwrap_or("?");
        let phase = m.get("phase").and_then(Value::as_str).unwrap_or("?");
        if phase != "running" {
            return Err(format!("{what} 模块 {name} phase={phase}（须 running）"));
        }
    }
    Ok(())
}

fn rr3_degraded_ok(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Object(o)) => o
            .get("count")
            .map_or(o.is_empty(), |c| c.as_u64() == Some(0)),
        Some(_) => false,
    }
}

fn rr3_health_extra(health: &Value) -> Result<(), String> {
    let exhausted = health
        .get("restart_exhausted")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if exhausted {
        return Err("ctl.health restart_exhausted 非空".to_string());
    }
    if health
        .get("watchdog_overruns")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        != 0
    {
        return Err("ctl.health watchdog_overruns 非 0".to_string());
    }
    if !rr3_degraded_ok(health.get("degraded")) {
        return Err("ctl.health degraded 非空".to_string());
    }
    Ok(())
}

/// 健康门判据（纯函数，夹具与生产同源）：面板存活 + 六模块 running + 聚合无降级。
fn rr3_health_ok(v: &Value) -> Result<(), String> {
    if v.get("panel_ok").and_then(Value::as_bool) != Some(true) {
        return Err("面板 /api/healthz 未 ok".to_string());
    }
    let status = v.get("status").ok_or("缺 status 聚合")?;
    rr3_phase_ok(status, "ctl.status")?;
    let health = v.get("health").ok_or("缺 health 聚合")?;
    rr3_phase_ok(health, "ctl.health")?;
    rr3_health_extra(health)
}

pub(super) fn rr3_gate_check(cfg: &Rr3Conf) -> Result<(), String> {
    rr3_health_fetch(cfg).and_then(|v| rr3_health_ok(&v))
}

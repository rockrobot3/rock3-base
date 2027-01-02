// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota_check` 只读更新检查（U2）：解析当前目标身份与构建版本，委托
//! `rr3-ota-ctl update-check` 验签索引、按通道防回滚并判 action。
//!
//! 目标身份单点来自契约 `deploy/ota-targets.toml`（machine ↔ platform ↔ board），
//! machine 取装配快照的接线档名（最终 `--machine` 覆盖后的机型名）；当前版本单点
//! 取编译期 `rr3_build_version`。索引源与通道参数可选，缺省读装配 env
//! `RR3_OTA_INDEX_URL` / `RR3_OTA_CHANNEL`；URL 走受控 host 允许表（fail-closed）。
//! 检查为只读：不写槽位/不切引导，无需 confirm；失败按 `action=error` 如实回报。

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Output;

use rr_ipc::Rr3StatusCode;
use serde_json::{json, Value};

use super::trust::Rr3OtaTrust;
use super::{rr3_ota_err, rr3_ota_spawn, rr3_ota_url_host, Rr3OtaRes};
use crate::rr3_log;

const RR3_CHECK_KEYS: [&str; 2] = ["channel", "index_url"];
const RR3_CHECK_ACTIONS: [&str; 4] = ["up-to-date", "update-available", "blocked", "error"];
const RR3_CHECK_TARGETS: &str = "deploy/ota-targets.toml";
const RR3_CHECK_MAX: u64 = 64 * 1024;

struct Rr3CheckSpec {
    index_url: String,
    channel: String,
    platform: String,
    board: String,
    current: String,
    key_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rr3CheckTarget {
    platform: String,
    board: String,
}

fn rr3_check_rej(msg: impl Into<String>) -> (Rr3StatusCode, String) {
    (Rr3StatusCode::Permission, msg.into())
}

/// `ctl.ota_check` 入口：装配快照取 machine + 契约目录取目标表后委托检查。
pub(super) fn rr3_ctl_ota_check(params: &Value) -> Rr3OtaRes<Value> {
    let machine = crate::assembly::rr3_assembly_snap().map(|s| s.profile_name.clone());
    let dir = crate::contracts::rr3_contracts_dir();
    let target = rr3_target_resolve(machine.as_deref(), dir.as_deref())?;
    super::sources::rr3_sources_guard(dir.as_deref())?;
    rr3_check_with(params, &Rr3OtaTrust::rr3_from_env(), target)
}

/// 参数对象白名单：`channel`/`index_url` 可选，其余键即拒。
fn rr3_check_obj(params: &Value) -> Rr3OtaRes<Option<&serde_json::Map<String, Value>>> {
    if params.is_null() {
        return Ok(None);
    }
    let Some(obj) = params.as_object() else {
        return Err(rr3_ota_err("ota_check 参数须为对象（可空）"));
    };
    obj.keys()
        .find(|k| !RR3_CHECK_KEYS.contains(&k.as_str()))
        .map_or(Ok(Some(obj)), |k| {
            Err(rr3_ota_err(format!(
                "ota_check 未知参数键 {k}（在册：channel/index_url）"
            )))
        })
}

fn rr3_check_field(
    obj: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Rr3OtaRes<Option<String>> {
    let raw = obj.and_then(|o| o.get(key));
    if matches!(raw, None | Some(Value::Null)) {
        return Ok(None);
    }
    let Some(s) = raw.and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(rr3_ota_err(format!(
            "ota_check 参数 {key} 必须是非空字符串"
        )));
    };
    Ok(Some(s.to_string()))
}

fn rr3_check_env(key: &str) -> Rr3OtaRes<Option<String>> {
    rr_ipc::rr3_env_utf8(key, std::env::var_os(key)).map_err(rr3_ota_err)
}

/// 通道：参数 > env `RR3_OTA_CHANNEL` > `stable`；必须在通道词表内。
fn rr3_check_channel(obj: Option<&serde_json::Map<String, Value>>) -> Rr3OtaRes<String> {
    let from_param = rr3_check_field(obj, "channel")?.filter(|s| !s.is_empty());
    let from_env = rr3_check_env("RR3_OTA_CHANNEL")?.filter(|s| !s.is_empty());
    let val = from_param
        .or(from_env)
        .unwrap_or_else(|| "stable".to_string());
    if rr_ota::update_index::RR3_INDEX_CHANNELS.contains(&val.as_str()) {
        return Ok(val);
    }
    Err(rr3_ota_err(format!(
        "ota_check channel {val} 不在通道词表（在册：{}）",
        rr_ota::update_index::RR3_INDEX_CHANNELS.join("/")
    )))
}

/// 索引 URL：参数 > env `RR3_OTA_INDEX_URL`；缺源即拒并过受控 host 允许表。
fn rr3_check_index(
    obj: Option<&serde_json::Map<String, Value>>,
    trust: &Rr3OtaTrust,
) -> Rr3OtaRes<String> {
    let url = rr3_pick_or_env(obj, "index_url", "RR3_OTA_INDEX_URL")?;
    trust.rr3_val_chk("index_url", &url)?;
    Ok(url)
}

fn rr3_pick_or_env(
    obj: Option<&serde_json::Map<String, Value>>,
    key: &str,
    env: &str,
) -> Rr3OtaRes<String> {
    let missing = format!("ota_check 缺索引源：参数 {key} 与环境 {env} 均未提供");
    let from_param = rr3_check_field(obj, key)?.filter(|s| !s.is_empty());
    let from_env = rr3_check_env(env)?.filter(|s| !s.is_empty());
    from_param.or(from_env).ok_or_else(|| rr3_ota_err(missing))
}

/// 目标表选行：machine 唯一命中，取 platform/board；表形状不符或未命中即点名拒。
fn rr3_target_pick(text: &str, machine: &str) -> Result<Rr3CheckTarget, String> {
    let root: toml::Value =
        toml::from_str(text).map_err(|e| format!("ota-targets.toml 解析失败：{e}"))?;
    let shape = (
        root.get("schema_version").and_then(toml::Value::as_integer),
        root.get("schema").and_then(toml::Value::as_str),
    ) == (Some(1), Some("ota-targets"));
    if !shape {
        return Err("ota-targets.toml schema_version/schema 不符".to_string());
    }
    let rows = root
        .get("target")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "ota-targets.toml 缺 [[target]]".to_string())?;
    let hits: Vec<&toml::Value> = rows
        .iter()
        .filter(|row| row.get("machine").and_then(toml::Value::as_str) == Some(machine))
        .collect();
    if hits.len() != 1 {
        return Err(format!(
            "ota-targets.toml machine={machine} 命中 {} 行（须唯一）",
            hits.len()
        ));
    }
    let row = hits[0];
    let get = |k: &str| {
        row.get(k)
            .and_then(toml::Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let miss = ["platform", "board"].into_iter().find(|k| get(k).is_none());
    miss.map_or_else(
        || {
            Ok(Rr3CheckTarget {
                platform: get("platform").unwrap_or_default().to_string(),
                board: get("board").unwrap_or_default().to_string(),
            })
        },
        |k| Err(format!("ota-targets.toml machine={machine} 缺 {k}")),
    )
}

/// 从契约目录读目标表并按 machine 选行（未 boot 装配单/缺表 fail-closed 点名）。
fn rr3_target_resolve(machine: Option<&str>, dir: Option<&Path>) -> Rr3OtaRes<Rr3CheckTarget> {
    let machine = machine
        .ok_or_else(|| rr3_check_rej("装配快照未定格（未以 --profile 启动），无法解析目标身份"))?;
    let dir = dir.ok_or_else(|| rr3_check_rej("契约记账快照不可得，无法定位目标表"))?;
    let path = dir.join(RR3_CHECK_TARGETS);
    let text = rr_ipc::read::rr3_text_read(&path, RR3_CHECK_MAX)
        .map_err(|e| rr3_check_rej(format!("读 {} 失败：{e}", path.display())))?;
    rr3_target_pick(&text, machine).map_err(rr3_check_rej)
}

/// 拼装 `rr3-ota-ctl update-check` 参数（无 shell；全部来自已校验参数面与目标表）。
fn rr3_check_args(spec: &Rr3CheckSpec) -> Vec<String> {
    vec![
        "update-check".to_string(),
        "--index-url".to_string(),
        spec.index_url.clone(),
        "--channel".to_string(),
        spec.channel.clone(),
        "--platform".to_string(),
        spec.platform.clone(),
        "--board".to_string(),
        spec.board.clone(),
        "--current-version".to_string(),
        spec.current.clone(),
        "--pub-dir".to_string(),
        spec.key_dir.clone(),
        "--mode".to_string(),
        "check".to_string(),
    ]
}

/// 稳定行 `key=value` 拆包并验封闭 action 词表。
fn rr3_check_parse(line: &str) -> Rr3OtaRes<Value> {
    let mut map: BTreeMap<&str, &str> = BTreeMap::new();
    line.split_whitespace()
        .filter_map(|p| p.split_once('='))
        .for_each(|(k, v)| {
            map.insert(k, v);
        });
    let need = ["action", "current", "latest", "reason"];
    let miss = need
        .iter()
        .find(|k| map.get(*k).is_none_or(|v| v.is_empty()));
    if let Some(k) = miss {
        return Err(rr3_check_rej(format!(
            "update-check 输出缺字段 {k}：{line}"
        )));
    }
    let action = map["action"];
    if !RR3_CHECK_ACTIONS.contains(&action) {
        return Err(rr3_check_rej(format!(
            "update-check 输出 action 不在封闭词表：{action}"
        )));
    }
    Ok(json!({
        "action": action,
        "current": map["current"],
        "latest": map["latest"],
        "reason": map["reason"],
        "platform": map.get("platform").copied().unwrap_or("-"),
        "board": map.get("board").copied().unwrap_or("-"),
        "min_supported": map.get("min_supported").copied(),
        "serial": map.get("serial").and_then(|s| s.parse::<u64>().ok()),
    }))
}

/// 子进程结果 → 检查结果；网络/验签/IO 失败归类 `action=error` 并保留失败文案。
fn rr3_check_res(
    ok: bool,
    code: Option<i32>,
    stdout: &str,
    stderr: &str,
    current: &str,
) -> Rr3OtaRes<Value> {
    if ok {
        return rr3_check_parse(stdout.trim());
    }
    let msg = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    if code == Some(2) {
        return Err(rr3_ota_err(format!("update-check 用法错：{msg}")));
    }
    Ok(json!({
        "action": "error",
        "current": current,
        "latest": "none",
        "reason": "check-failed",
        "message": msg,
    }))
}

fn rr3_check_out(out: &Output, current: &str) -> Rr3OtaRes<Value> {
    rr3_check_res(
        out.status.success(),
        out.status.code(),
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
        current,
    )
}

fn rr3_check_log(reply: &Value) {
    if reply["action"] == "error" {
        rr3_log(&format!(
            "ctl.ota_check 失败（current={}）：{} scope=ota_check stage=result code=error",
            reply["current"].as_str().unwrap_or("-"),
            reply["message"].as_str().unwrap_or("")
        ));
        return;
    }
    rr3_log(&format!(
        "ctl.ota_check 完成：action={} current={} latest={} reason={}",
        reply["action"].as_str().unwrap_or("-"),
        reply["current"].as_str().unwrap_or("-"),
        reply["latest"].as_str().unwrap_or("-"),
        reply["reason"].as_str().unwrap_or("-")
    ));
}

/// 参数面与目标齐备后的执行入口（单测注入受控表/目标）。
fn rr3_check_with(params: &Value, trust: &Rr3OtaTrust, target: Rr3CheckTarget) -> Rr3OtaRes<Value> {
    let obj = rr3_check_obj(params)?;
    let channel = rr3_check_channel(obj)?;
    let index_url = rr3_check_index(obj, trust)?;
    let key_dir = trust
        .keys
        .first()
        .ok_or_else(|| rr3_ota_err("ota_check 公钥目录表为空（RR3_OTA_TRUST_KEYS 未注入）"))?;
    let spec = Rr3CheckSpec {
        index_url,
        channel,
        platform: target.platform,
        board: target.board,
        current: rr_ipc::rr3_build_version().to_string(),
        key_dir: key_dir.display().to_string(),
    };
    rr3_log(&format!(
        "ctl.ota_check 发起更新检查（channel={} host={} platform={} board={} current={}） scope=ota_check stage=start",
        spec.channel,
        rr3_ota_url_host(&spec.index_url),
        spec.platform,
        spec.board,
        spec.current
    ));
    let out = rr3_ota_spawn(&rr3_check_args(&spec))?;
    let mut reply = rr3_check_out(&out, &spec.current)?;
    reply["index_url"] = json!(spec.index_url);
    reply["channel"] = json!(spec.channel);
    rr3_check_log(&reply);
    Ok(reply)
}

#[cfg(test)]
mod tests;

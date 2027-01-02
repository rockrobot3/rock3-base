// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 执行面（M6 板上批收口）：在线 OTA 下载链与标准四步升级委托给
//! `rr3-ota-ctl online-upgrade`——验签/写槽/上膛/切引导的真值单点仍在
//! `rr-ota` + `rr3-ota-ctl`，本文件只做参数面 fail-closed 校验、参数拼装、
//! 子进程无 shell 调用与退出码映射（2=用法错→Invalid；其余拒→Permission）。
//!
//! 安全边界：`confirm` 必须显式为 true；`slot` 只收 rr_a/rr_b（rr_factory 只读
//! 不可作为升级目标）；`--slot-dev`/`--dev-dir` 与 `--pub`/`--pub-dir` 各自二选一；
//! `allow_downgrade` 必须与 `current_version` 成对；未知参数键一律拒（防手误被
//! 静默吞掉）。路径/公钥/URL 值域由 `trust` 子模块按装配数据注入的受控目录
//! 前缀表与 host 允许表校验（规范化后拒 `..` 与符号链接逃逸，空表 fail-closed）。

use super::super::*;
use std::process::{Command, Output};

/// OTA 契约 TOML 头部形制判据：schema_version=1 且 schema 词匹配（目标表/源表共用）。
pub(super) fn rr3_ota_schema_ok(root: &toml::Value, schema: &str) -> bool {
    (
        root.get("schema_version").and_then(toml::Value::as_integer),
        root.get("schema").and_then(toml::Value::as_str),
    ) == (Some(1), Some(schema))
}

mod check;
mod factory;
mod index;
mod sources;
mod status;
mod trust;
mod watch;
use trust::Rr3OtaTrust;

/// `ctl.ota.status` 入口（R4-b ota_status）：读面接线，判据与取数在 status 子模块。
pub(super) fn rr3_ctl_ota_status(params: &Value) -> Rr3OtaRes<Value> {
    status::rr3_ctl_ota_status(params)
}

/// `ctl.ota.factory` 入口（R4-b factory_reset）：恢复出厂一次性引导，判据在 factory 子模块。
pub(super) fn rr3_ctl_ota_factory(params: &Value) -> Rr3OtaRes<Value> {
    factory::rr3_ctl_ota_factory(params)
}

/// `ctl.ota_check` 入口（U2 ota_check）：更新检查读面，判据在 check 子模块。
pub(super) fn rr3_ctl_ota_check(params: &Value) -> Rr3OtaRes<Value> {
    check::rr3_ctl_ota_check(params)
}

/// 周期检查线程启动（U3 检查段，daemon 就绪后调用；未配置索引源不建线程）。
pub(crate) fn rr3_ota_watch_start() {
    watch::rr3_watch_spawn();
}

/// 周期检查状态快照（ctl.status.ota_watch 读面）。
pub(crate) fn rr3_ota_watch_json() -> Value {
    watch::rr3_watch_json()
}

/// 参数键白名单（未知键即拒，避免拼写错误被静默忽略）。
const RR3_OTA_KEYS: [&str; 19] = [
    "url",
    "index_url",
    "channel",
    "platform",
    "board",
    "version",
    "current_version",
    "allow_downgrade",
    "pub",
    "pub_dir",
    "slot",
    "slot_dev",
    "dev_dir",
    "bootconf",
    "env",
    "cmdline",
    "altcmd",
    "limit",
    "confirm",
];

/// 必填项 → CLI flag 表（顺序即送出顺序）。
const RR3_OTA_REQ: [(&str, &str); 8] = [
    ("url", "--url"),
    ("platform", "--platform"),
    ("board", "--board"),
    ("version", "--version"),
    ("bootconf", "--bootconf"),
    ("env", "--env"),
    ("cmdline", "--cmdline"),
    ("altcmd", "--altcmd"),
];

/// 可写槽位白名单（rr_factory 只读，不可作升级目标）。
const RR3_OTA_SLOTS: [&str; 2] = ["rr_a", "rr_b"];

type Rr3OtaRes<T> = Result<T, (Rr3StatusCode, String)>;

/// 参数面非法（Invalid）错误构造。
fn rr3_ota_err(msg: impl Into<String>) -> (Rr3StatusCode, String) {
    (Rr3StatusCode::Invalid, msg.into())
}

/// 工具路径裁决（单一读点）：默认装机路径；env `RR3_OTA_CTL` 非空覆盖；非 UTF-8
/// 点名拒（不静默落装机路径：坏注入会调用到另一份 OTA 工具）。
fn rr3_ota_bin_of(raw: Option<std::ffi::OsString>) -> Rr3OtaRes<String> {
    let Some(os) = raw else {
        return Ok("/usr/bin/rr3-ota-ctl".to_string());
    };
    let Some(s) = os.to_str() else {
        return Err(rr3_ota_err(
            "环境变量 RR3_OTA_CTL 已设置但非 UTF-8（拒绝回落装机工具路径）",
        ));
    };
    Ok(if s.is_empty() {
        "/usr/bin/rr3-ota-ctl".to_string()
    } else {
        s.to_string()
    })
}

/// 工具路径：默认装机路径，env `RR3_OTA_CTL` 可覆盖（测试/排障）。
fn rr3_ota_bin() -> Rr3OtaRes<String> {
    rr3_ota_bin_of(std::env::var_os("RR3_OTA_CTL"))
}

/// 参数对象必须只含白名单键（`tag` 为日志/报错前缀，表随入口传入）。
pub(super) fn rr3_ota_key_gate(params: &Value, keys: &[&str], tag: &str) -> Rr3OtaRes<()> {
    let Some(obj) = params.as_object() else {
        return Err(rr3_ota_err(format!("{tag} 参数必须是 JSON 对象")));
    };
    obj.keys()
        .find(|k| !keys.contains(&k.as_str()))
        .map_or(Ok(()), |k| {
            Err(rr3_ota_err(format!(
                "{tag} 未知参数键 {k}（在册：{}）",
                keys.join("/")
            )))
        })
}

/// `ctl.ota` 参数对象白名单门。
fn rr3_ota_keys(params: &Value) -> Rr3OtaRes<()> {
    rr3_ota_key_gate(params, &RR3_OTA_KEYS, "ota")
}

/// 必填非空字符串。
fn rr3_ota_str(params: &Value, key: &str) -> Rr3OtaRes<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| rr3_ota_err(format!("ota 缺必填参数 {key}（非空字符串）")))
}

/// 可选非空字符串（缺席/null 为 None；类型错即拒）。
fn rr3_ota_opt_str(params: &Value, key: &str) -> Rr3OtaRes<Option<String>> {
    let raw = params.get(key);
    if raw.is_none() | matches!(raw, Some(Value::Null)) {
        return Ok(None);
    }
    raw.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()))
        .ok_or_else(|| rr3_ota_err(format!("ota 参数 {key} 必须是非空字符串")))
}

/// 追加一对 `--flag value`。
fn rr3_ota_push(args: &mut Vec<String>, flag: &str, val: String) {
    args.push(flag.to_string());
    args.push(val);
}

/// 按表取必填项、验值域并展开成 `--flag value` 列表。
fn rr3_ota_pairs(
    params: &Value,
    table: &[(&str, &str)],
    trust: &Rr3OtaTrust,
) -> Rr3OtaRes<Vec<String>> {
    let mut out = Vec::new();
    for (key, flag) in table {
        let val = rr3_ota_str(params, key)?;
        trust.rr3_val_chk(key, &val)?;
        rr3_ota_push(&mut out, flag, val);
    }
    Ok(out)
}

/// 二选一参数：返回 (flag, value)；缺一多一都拒。
fn rr3_ota_one_of(params: &Value, a: &str, b: &str) -> Rr3OtaRes<(String, String)> {
    let av = rr3_ota_opt_str(params, a)?;
    let bv = rr3_ota_opt_str(params, b)?;
    if av.is_some() == bv.is_some() {
        return Err(rr3_ota_err(format!("ota 参数 --{a} 与 --{b} 必须二选一")));
    }
    let (key, val) = av
        .map(|v| (a, v))
        .unwrap_or_else(|| (b, bv.unwrap_or_default()));
    Ok((format!("--{}", key.replace('_', "-")), val))
}

/// 校验二选一参数、验值域并追加到参数表。
fn rr3_ota_pair_chk(
    args: &mut Vec<String>,
    params: &Value,
    a: &str,
    b: &str,
    trust: &Rr3OtaTrust,
) -> Rr3OtaRes<()> {
    let (flag, val) = rr3_ota_one_of(params, a, b)?;
    let key = flag.trim_start_matches("--").replace('-', "_");
    trust.rr3_val_chk(&key, &val)?;
    rr3_ota_push(args, &flag, val);
    Ok(())
}

/// 降级开关：缺席/null 为 false，非布尔即拒。
fn rr3_ota_allow(params: &Value) -> Rr3OtaRes<bool> {
    let raw = params.get("allow_downgrade");
    if raw.is_none() | matches!(raw, Some(Value::Null)) {
        return Ok(false);
    }
    raw.and_then(Value::as_bool)
        .ok_or_else(|| rr3_ota_err("ota 参数 allow_downgrade 必须是布尔值"))
}

/// 降级相关参数：current_version/allow_downgrade 成对校验并追加。
fn rr3_ota_down(args: &mut Vec<String>, params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<()> {
    let current = rr3_ota_opt_str(params, "current_version")?;
    let allow = rr3_ota_allow(params)?;
    if allow & current.is_none() {
        return Err(rr3_ota_err(
            "ota 参数 allow_downgrade=true 必须同时给 current_version",
        ));
    }
    if let Some(v) = current {
        trust.rr3_val_chk("current_version", &v)?;
        rr3_ota_push(args, "--current-version", v);
    }
    args.extend(allow.then(|| "--allow-downgrade".to_string()));
    Ok(())
}

/// 目标槽位：只收 rr_a/rr_b（rr_factory 只读不可写）。
fn rr3_ota_slot(params: &Value) -> Rr3OtaRes<String> {
    let slot = rr3_ota_str(params, "slot")?;
    if RR3_OTA_SLOTS.contains(&slot.as_str()) {
        return Ok(slot);
    }
    Err(rr3_ota_err(format!(
        "ota 参数 slot 只收 rr_a|rr_b（收到 {slot}；rr_factory 只读不可写）"
    )))
}

/// 回滚上限：必须是 >=1 的 u32 无符号整数。
fn rr3_ota_limit(args: &mut Vec<String>, params: &Value) -> Rr3OtaRes<()> {
    let raw = params.get("limit").and_then(Value::as_u64).unwrap_or(0);
    if !(1..=u32::MAX as u64).contains(&raw) {
        return Err(rr3_ota_err("ota 参数 limit 必须是 >=1 的无符号整数"));
    }
    rr3_ota_push(args, "--limit", raw.to_string());
    Ok(())
}

/// 两模式共用的收尾参数：pub 二选一、槽位、槽设备二选一、回滚上限、confirm 门。
fn rr3_ota_tail(args: &mut Vec<String>, params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<()> {
    rr3_ota_pair_chk(args, params, "pub", "pub_dir", trust)?;
    rr3_ota_push(args, "--slot", rr3_ota_slot(params)?);
    rr3_ota_pair_chk(args, params, "slot_dev", "dev_dir", trust)?;
    rr3_ota_limit(args, params)?;
    args.push("--confirm".to_string());
    Ok(())
}

/// 拼装 `rr3-ota-ctl online-upgrade` 参数（显式模式或索引模式，全部来自已校验参数面与信任表）。
fn rr3_ota_args_with(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Vec<String>> {
    if index::rr3_ota_idx_mode(params) {
        return index::rr3_ota_idx_args(params, trust);
    }
    let mut args = vec!["online-upgrade".to_string()];
    args.extend(rr3_ota_pairs(params, &RR3_OTA_REQ, trust)?);
    rr3_ota_down(&mut args, params, trust)?;
    rr3_ota_tail(&mut args, params, trust)?;
    Ok(args)
}

/// 生产入口：从装配环境变量装载受控表后拼装参数。
fn rr3_ota_args(params: &Value) -> Rr3OtaRes<Vec<String>> {
    rr3_ota_args_with(params, &Rr3OtaTrust::rr3_from_env())
}

/// 确认门：必须显式 `confirm: true`，否则 Permission 拒并留痕。
fn rr3_ota_confirm(params: &Value) -> Rr3OtaRes<()> {
    if params.get("confirm") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    rr3_log(
        "ctl.ota 被拒：缺 confirm=true（在线升级会写槽位/env/引导，必须显式确认） scope=ota stage=confirm code=permission",
    );
    Err((
        Rr3StatusCode::Permission,
        "ota 会写槽位/env/引导，必须显式传 confirm=true".to_string(),
    ))
}

/// URL 只取 scheme+host 进日志（userinfo/查询串可能带凭据，一律剥离）。
fn rr3_ota_url_host(url: &str) -> String {
    rr_ipc::url::rr3_url_scheme_host(url).unwrap_or_else(|| "<非法 URL>".to_string())
}

/// 启动子进程（无 shell；工具路径裁决在 [`rr3_ota_bin`]，失败映射 Permission）。
fn rr3_ota_spawn(args: &[String]) -> Rr3OtaRes<Output> {
    let bin = rr3_ota_bin()?;
    Command::new(&bin).args(args).output().map_err(|e| {
        rr3_log(&format!(
            "ctl.ota 执行失败：无法启动 {bin}（{e}） scope=ota stage=spawn code=permission"
        ));
        (
            Rr3StatusCode::Permission,
            format!("ota 无法执行 {bin}：{e}"),
        )
    })
}

/// 子进程退出码 → 业务码（2=用法错→Invalid；其余拒→Permission）。
fn rr3_ota_code(out: &Output) -> Rr3StatusCode {
    if out.status.code() == Some(2) {
        Rr3StatusCode::Invalid
    } else {
        Rr3StatusCode::Permission
    }
}

/// 执行子进程并统一解码回执：成功返回 trim 后 stdout；失败按退出码映射并留痕。
pub(super) fn rr3_ota_exec(args: &[String], tag: &str, prefix: &str) -> Rr3OtaRes<String> {
    let out = rr3_ota_spawn(args)?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        rr3_log(&format!(
            "{tag}完成：{} scope=ota stage=exec code=0",
            stdout.lines().next().unwrap_or("")
        ));
        return Ok(stdout);
    }
    let msg = [stderr, stdout]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let code = rr3_ota_code(&out);
    let c = code as i32;
    rr3_log(&format!(
        "{tag}被拒（code={c}）：{msg} scope=ota stage=exec code={c}"
    ));
    Err((code, format!("{prefix}被拒：{msg}")))
}

/// 发起日志（只记 host 与关键字段，不记 URL 查询串/凭据）。
fn rr3_ota_log_start(params: &Value) {
    let raw = params
        .get("url")
        .or_else(|| params.get("index_url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let host = rr3_ota_url_host(raw);
    let field = |k: &str| {
        params
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("-")
            .to_string()
    };
    rr3_log(&format!(
        "ctl.ota 发起在线升级（host={host} platform={} version={} slot={}） scope=ota stage=start",
        field("platform"),
        field("version"),
        field("slot")
    ));
}

/// `ctl.ota`：校验 → 委托 `rr3-ota-ctl online-upgrade` → 映射退出码。
pub(super) fn rr3_ctl_ota(_ctx: &Rr3ConnCtx, params: &Value) -> Rr3OtaRes<Value> {
    rr3_ota_keys(params)?;
    rr3_ota_confirm(params)?;
    let args = rr3_ota_args(params)?;
    rr3_ota_log_start(params);
    let stdout = rr3_ota_exec(&args, "ctl.ota 在线升级", "OTA 在线升级")?;
    Ok(json!({"ok": true, "message": stdout}))
}

#[cfg(test)]
mod tests;

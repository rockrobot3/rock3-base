// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 执行面（M6 板上批收口）：在线 OTA 下载链与标准四步升级委托给
//! `rr3-ota-ctl online-upgrade`——验签/写槽/上膛/切引导的真值单点仍在
//! `rr-ota` + `rr3-ota-ctl`，本文件只做参数面 fail-closed 校验、参数拼装、
//! 子进程无 shell 调用与退出码映射（2=用法错→Invalid；其余拒→Permission）。
//!
//! 安全边界：`confirm` 必须显式为 true；`slot` 只收 rr_a/rr_b（rr_factory 只读
//! 不可作为升级目标）；`--slot-dev`/`--dev-dir` 与 `--pub`/`--pub-dir` 各自二选一；
//! `allow_downgrade` 必须与 `current_version` 成对；未知参数键一律拒（防手误被
//! 静默吞掉）。

use super::super::*;
use std::process::Command;

/// 参数键白名单（未知键即拒，避免拼写错误被静默忽略）。
const RR3_OTA_KEYS: [&str; 17] = [
    "url",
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

/// 工具路径：默认装机路径，env `RR3_OTA_CTL` 可覆盖（测试/排障）。
fn rr3_ota_bin() -> String {
    std::env::var("RR3_OTA_CTL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/bin/rr3-ota-ctl".to_string())
}

/// 参数对象必须只含白名单键。
fn rr3_ota_keys(params: &Value) -> Result<(), (Rr3StatusCode, String)> {
    let Some(obj) = params.as_object() else {
        return Err((
            Rr3StatusCode::Invalid,
            "ota 参数必须是 JSON 对象".to_string(),
        ));
    };
    for k in obj.keys() {
        if !RR3_OTA_KEYS.contains(&k.as_str()) {
            return Err((
                Rr3StatusCode::Invalid,
                format!("ota 未知参数键 {k}（在册：{}）", RR3_OTA_KEYS.join("/")),
            ));
        }
    }
    Ok(())
}

/// 必填非空字符串。
fn rr3_ota_str(params: &Value, key: &str) -> Result<String, (Rr3StatusCode, String)> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            (
                Rr3StatusCode::Invalid,
                format!("ota 缺必填参数 {key}（非空字符串）"),
            )
        })
}

/// 可选非空字符串（缺席/null 为 None；类型错即拒）。
fn rr3_ota_opt_str(params: &Value, key: &str) -> Result<Option<String>, (Rr3StatusCode, String)> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => Err((
            Rr3StatusCode::Invalid,
            format!("ota 参数 {key} 必须是非空字符串"),
        )),
    }
}

/// 二选一参数：返回 (flag, value)；缺一多一都拒。
fn rr3_ota_one_of(
    params: &Value,
    a: &str,
    b: &str,
) -> Result<(String, String), (Rr3StatusCode, String)> {
    match (rr3_ota_opt_str(params, a)?, rr3_ota_opt_str(params, b)?) {
        (Some(v), None) => Ok((format!("--{}", a.replace('_', "-")), v)),
        (None, Some(v)) => Ok((format!("--{}", b.replace('_', "-")), v)),
        _ => Err((
            Rr3StatusCode::Invalid,
            format!("ota 参数 --{a} 与 --{b} 必须二选一"),
        )),
    }
}

/// 确认门：必须显式 `confirm: true`，否则 Permission 拒并留痕。
fn rr3_ota_confirm(params: &Value) -> Result<(), (Rr3StatusCode, String)> {
    if params.get("confirm") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    rr3_log("ctl.ota 被拒：缺 confirm=true（在线升级会写槽位/env/引导，必须显式确认）");
    Err((
        Rr3StatusCode::Permission,
        "ota 会写槽位/env/引导，必须显式传 confirm=true".to_string(),
    ))
}

/// 拼装 `rr3-ota-ctl online-upgrade` 参数（全部来自已校验参数面）。
fn rr3_ota_args(params: &Value) -> Result<Vec<String>, (Rr3StatusCode, String)> {
    let mut args = vec!["online-upgrade".to_string()];
    rr3_ota_push(&mut args, "--url", rr3_ota_str(params, "url")?);
    rr3_ota_push(&mut args, "--platform", rr3_ota_str(params, "platform")?);
    rr3_ota_push(&mut args, "--board", rr3_ota_str(params, "board")?);
    rr3_ota_push(&mut args, "--version", rr3_ota_str(params, "version")?);
    let current = rr3_ota_opt_str(params, "current_version")?;
    if let Some(v) = &current {
        rr3_ota_push(&mut args, "--current-version", v.clone());
    }
    let allow = match params.get("allow_downgrade") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err((
                Rr3StatusCode::Invalid,
                "ota 参数 allow_downgrade 必须是布尔值".to_string(),
            ));
        }
    };
    if allow && current.is_none() {
        return Err((
            Rr3StatusCode::Invalid,
            "ota 参数 allow_downgrade=true 必须同时给 current_version".to_string(),
        ));
    }
    if allow {
        args.push("--allow-downgrade".to_string());
    }
    let (pf, pv) = rr3_ota_one_of(params, "pub", "pub_dir")?;
    rr3_ota_push(&mut args, &pf, pv);
    let slot = rr3_ota_str(params, "slot")?;
    if slot != "rr_a" && slot != "rr_b" {
        return Err((
            Rr3StatusCode::Invalid,
            format!("ota 参数 slot 只收 rr_a|rr_b（收到 {slot}；rr_factory 只读不可写）"),
        ));
    }
    rr3_ota_push(&mut args, "--slot", slot);
    let (df, dv) = rr3_ota_one_of(params, "slot_dev", "dev_dir")?;
    rr3_ota_push(&mut args, &df, dv);
    rr3_ota_push(&mut args, "--bootconf", rr3_ota_str(params, "bootconf")?);
    rr3_ota_push(&mut args, "--env", rr3_ota_str(params, "env")?);
    rr3_ota_push(&mut args, "--cmdline", rr3_ota_str(params, "cmdline")?);
    rr3_ota_push(&mut args, "--altcmd", rr3_ota_str(params, "altcmd")?);
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|n| *n >= 1 && *n <= u32::MAX as u64)
        .ok_or_else(|| {
            (
                Rr3StatusCode::Invalid,
                "ota 参数 limit 必须是 >=1 的无符号整数".to_string(),
            )
        })?;
    rr3_ota_push(&mut args, "--limit", limit.to_string());
    args.push("--confirm".to_string());
    Ok(args)
}

/// 追加一对 `--flag value`。
fn rr3_ota_push(args: &mut Vec<String>, flag: &str, val: String) {
    args.push(flag.to_string());
    args.push(val);
}

/// URL 只取 scheme+host 进日志（userinfo/查询串可能带凭据，一律剥离）。
fn rr3_ota_url_host(url: &str) -> String {
    match url.split_once("://") {
        Some((s, rest)) => {
            let auth = rest.split('/').next().unwrap_or("");
            let host = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
            format!("{s}://{host}")
        }
        None => "<非法 URL>".to_string(),
    }
}

/// `ctl.ota`：校验 → 委托 `rr3-ota-ctl online-upgrade` → 映射退出码。
pub(super) fn rr3_ctl_ota(
    _ctx: &Rr3ConnCtx,
    params: &Value,
) -> Result<Value, (Rr3StatusCode, String)> {
    rr3_ota_keys(params)?;
    rr3_ota_confirm(params)?;
    let args = rr3_ota_args(params)?;
    let bin = rr3_ota_bin();
    let host = rr3_ota_url_host(params.get("url").and_then(Value::as_str).unwrap_or(""));
    rr3_log(&format!(
        "ctl.ota 发起在线升级（host={host} platform={} version={} slot={}）",
        params
            .get("platform")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        params.get("version").and_then(Value::as_str).unwrap_or("?"),
        params.get("slot").and_then(Value::as_str).unwrap_or("?"),
    ));
    let out = match Command::new(&bin).args(&args).output() {
        Ok(o) => o,
        Err(e) => {
            rr3_log(&format!("ctl.ota 执行失败：无法启动 {bin}（{e}）"));
            return Err((
                Rr3StatusCode::Permission,
                format!("ota 无法执行 {bin}：{e}"),
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        rr3_log(&format!(
            "ctl.ota 在线升级完成：{}",
            stdout.lines().next().unwrap_or("")
        ));
        return Ok(json!({"ok": true, "message": stdout}));
    }
    let msg = if stderr.is_empty() { stdout } else { stderr };
    let code = if out.status.code() == Some(2) {
        Rr3StatusCode::Invalid
    } else {
        Rr3StatusCode::Permission
    };
    rr3_log(&format!("ctl.ota 在线升级被拒（code={code:?}）：{msg}"));
    Err((code, format!("OTA 在线升级被拒：{msg}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: Value) -> Value {
        v
    }

    fn base() -> Value {
        json!({
            "url": "https://example.test/ota",
            "platform": "rk3566",
            "board": "radxa-zero3",
            "version": "0.0.9",
            "pub": "/keys/a.pub",
            "slot": "rr_b",
            "slot_dev": "/tmp/rr_b.dev",
            "bootconf": "/tmp/extlinux.conf",
            "env": "/tmp/fw_env.config",
            "cmdline": "/tmp/cmdline",
            "altcmd": "run altbootcmd",
            "limit": 3,
            "confirm": true
        })
    }

    /// 缺 confirm/false 一律 Permission 拒，不拼参数、不碰子进程。
    #[test]
    fn ota_confirm_gate() {
        let mut v = base();
        v.as_object_mut().unwrap().remove("confirm");
        let (code, msg) = rr3_ota_confirm(&v).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Permission);
        assert!(msg.contains("confirm"), "拒因: {msg}");
        let v = p(json!({"confirm": false}));
        assert!(rr3_ota_confirm(&v).is_err());
        assert!(rr3_ota_confirm(&base()).is_ok());
    }

    /// 参数面 fail-closed：未知键、slot 越权、二选一破坏、降级开关孤立、limit 非法。
    #[test]
    fn ota_param_gate() {
        assert!(rr3_ota_keys(&base()).is_ok());
        let mut bad = base();
        bad["bogus"] = json!(1);
        let (code, msg) = rr3_ota_keys(&bad).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains("bogus"));

        let mut bad = base();
        bad["slot"] = json!("rr_factory");
        let (code, msg) = rr3_ota_args(&bad).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains("rr_factory"), "拒因: {msg}");

        let mut bad = base();
        bad["dev_dir"] = json!("/dev/disk/by-label");
        let (code, _) = rr3_ota_args(&bad).unwrap_err();
        assert_eq!(
            code,
            Rr3StatusCode::Invalid,
            "slot_dev 与 dev_dir 同给必须拒"
        );

        let mut bad = base();
        bad["pub_dir"] = json!("/keys");
        assert!(rr3_ota_args(&bad).is_err(), "pub 与 pub_dir 同给必须拒");

        let mut bad = base();
        bad["allow_downgrade"] = json!(true);
        let (code, msg) = rr3_ota_args(&bad).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains("current_version"), "拒因: {msg}");

        let mut bad = base();
        bad["limit"] = json!(0);
        assert!(rr3_ota_args(&bad).is_err(), "limit=0 必须拒");
    }

    /// 参数拼装：必填项按 flag 成对送出，--confirm 恒在末尾。
    #[test]
    fn ota_args_assembly() {
        let args = rr3_ota_args(&base()).unwrap();
        assert_eq!(args[0], "online-upgrade");
        for (flag, val) in [
            ("--url", "https://example.test/ota"),
            ("--platform", "rk3566"),
            ("--board", "radxa-zero3"),
            ("--version", "0.0.9"),
            ("--pub", "/keys/a.pub"),
            ("--slot", "rr_b"),
            ("--slot-dev", "/tmp/rr_b.dev"),
            ("--bootconf", "/tmp/extlinux.conf"),
            ("--env", "/tmp/fw_env.config"),
            ("--cmdline", "/tmp/cmdline"),
            ("--altcmd", "run altbootcmd"),
            ("--limit", "3"),
        ] {
            let i = args.iter().position(|a| a == flag).unwrap();
            assert_eq!(args[i + 1], val, "flag {flag}");
        }
        assert_eq!(args.last().map(String::as_str), Some("--confirm"));
        assert_eq!(
            rr3_ota_url_host("https://user:tok@ghcr.io/a/b?x=1"),
            "https://ghcr.io",
            "日志只留 scheme+host，userinfo/查询串剥离"
        );
    }
}

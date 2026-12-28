// SPDX-License-Identifier: Apache-2.0
//! `ctl.module.restart`（R4-b module_restart）：单模块手动重启。
//!
//! 只向监督面投递杀旧请求，重启由既有收尸→崩溃记账→到期重启链完成（不另起
//! 进程、不绕过重启策略与退避）；参数白名单 module/confirm，confirm 必须显式
//! true；仅放行本守护托管、当前在运行、重启策略非 never 且未达崩溃上限的模块。

use super::*;

const RR3_MOD_KEYS: [&str; 2] = ["module", "confirm"];

/// `ctl.module.restart` 入口：参数校验 → 托管/策略/在运行/上限四道门 → 投递监督面。
pub(super) fn rr3_ctl_mod_restart(
    ctx: &Rr3ConnCtx,
    params: &Value,
) -> Result<Value, (Rr3StatusCode, String)> {
    let name = rr3_mod_name(params)?;
    let facts = rr3_lock(&ctx.shared).rr3_reg_facts(&name);
    let Some(facts) = facts else {
        return Err((
            Rr3StatusCode::Invalid,
            format!("模块 {name} 未在册，拒绝手动重启"),
        ));
    };
    if !matches!(facts.restart_policy.as_str(), "always" | "on-failure") {
        return Err((
            Rr3StatusCode::Permission,
            format!(
                "模块 {name} 的 restart_policy={} 不会自动拉起，拒绝手动重启",
                facts.restart_policy
            ),
        ));
    }
    if crate::supervisor::rr3_sup_child_lookup(&name).is_none() {
        return Err((
            Rr3StatusCode::Permission,
            format!("模块 {name} 非本守护托管进程，拒绝手动重启"),
        ));
    }
    let live = rr3_lock(&ctx.shared).rr3_reg_live(&name);
    if !live {
        return Err((
            Rr3StatusCode::Permission,
            format!("模块 {name} 当前不在运行，拒绝手动重启（等待既有重启计划）"),
        ));
    }
    if let Some(streak) = rr3_lock(&ctx.shared).rr3_reg_cap_streak(&name) {
        return Err((
            Rr3StatusCode::Permission,
            format!("模块 {name} 崩溃连击 {streak} 已达上限，自动重启已停，拒绝手动重启"),
        ));
    }
    ctx.sup.rr3_restart_now(name.clone());
    rr3_log(&format!(
        "ctl.module.restart 投递手动重启：{name}（经监督面收尸→重启链）"
    ));
    Ok(json!({ "ok": true, "module": name, "requested": true }))
}

/// 参数面校验：对象/白名单键/confirm=true/module 非空字符串。
fn rr3_mod_name(params: &Value) -> Result<String, (Rr3StatusCode, String)> {
    let Some(obj) = params.as_object() else {
        return Err((
            Rr3StatusCode::Invalid,
            "module.restart 参数须为 JSON 对象".into(),
        ));
    };
    if let Some(k) = obj.keys().find(|k| !RR3_MOD_KEYS.contains(&k.as_str())) {
        return Err((
            Rr3StatusCode::Invalid,
            format!("module.restart 未知参数键 {k}（在册：module/confirm）"),
        ));
    }
    if obj.get("confirm") != Some(&Value::Bool(true)) {
        rr3_log("ctl.module.restart 被拒：缺 confirm=true");
        return Err((
            Rr3StatusCode::Permission,
            "模块重启会中断该模块服务，必须显式传 confirm=true".into(),
        ));
    }
    obj.get("module")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            (
                Rr3StatusCode::Invalid,
                "module.restart 缺必填参数 module（非空字符串）".into(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_name_gate() {
        let ok = rr3_mod_name(&json!({"module": "rr3-act", "confirm": true})).unwrap();
        assert_eq!(ok, "rr3-act");

        let (code, msg) = rr3_mod_name(&json!({"module": "rr3-act"})).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Permission);
        assert!(msg.contains("confirm"), "{msg}");

        let (code, msg) =
            rr3_mod_name(&json!({"module": "rr3-act", "confirm": true, "x": 1})).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains('x'), "{msg}");

        let (code, msg) = rr3_mod_name(&json!({"confirm": true})).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains("module"), "{msg}");

        let (code, _) = rr3_mod_name(&json!([])).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
    }
}

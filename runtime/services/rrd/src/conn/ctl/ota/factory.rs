// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota.factory`（R4-b factory_reset）：恢复出厂一次性引导。
//!
//! 参数面只收 `confirm`/`bootconf`：confirm 必须显式为 true；bootconf 必填且过
//! 受控目录前缀表（与 ctl.ota 同一 trust 表）。委托 `rr3-ota-ctl factory
//! --bootconf <路径>`，真值单点仍在 rr-ota::bootconf（只改引导配置，rr_factory
//! 分区本体永不写入）。不自动重启：重启由既有 `rr3.ctl.reboot` 独立承担。

use super::super::*;
use super::trust::Rr3OtaTrust;
use super::{
    rr3_ota_bin, rr3_ota_code, rr3_ota_confirm, rr3_ota_err, rr3_ota_spawn, rr3_ota_str, Rr3OtaRes,
};

/// 参数键白名单（未知键即拒，防手误被静默吞掉）。
const RR3_FAC_KEYS: [&str; 2] = ["confirm", "bootconf"];

/// `ctl.ota.factory` 入口：参数校验 → 受控表核验 → 委托 CLI → 映射回执。
pub(super) fn rr3_ctl_ota_factory(params: &Value) -> Rr3OtaRes<Value> {
    let args = rr3_fac_args(params, &Rr3OtaTrust::rr3_from_env())?;
    rr3_log("ctl.ota.factory 发起恢复出厂：引导切 rr_factory（一次性，分区本体不写）");
    let out = rr3_ota_spawn(&rr3_ota_bin()?, &args)?;
    rr3_fac_reply(out)
}

/// 参数面校验与参数拼装（不碰子进程，单测可注入受控表）。
fn rr3_fac_args(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Vec<String>> {
    let Some(obj) = params.as_object() else {
        return Err(rr3_ota_err("factory 参数必须是 JSON 对象"));
    };
    if let Some(k) = obj.keys().find(|k| !RR3_FAC_KEYS.contains(&k.as_str())) {
        return Err(rr3_ota_err(format!(
            "factory 未知参数键 {k}（在册：confirm/bootconf）"
        )));
    }
    rr3_ota_confirm(params)?;
    let path = rr3_ota_str(params, "bootconf")?;
    trust.rr3_val_chk("bootconf", &path)?;
    Ok(vec!["factory".to_string(), "--bootconf".to_string(), path])
}

/// 子进程输出 → 成功回执或拒因（文案点明恢复出厂语义）。
fn rr3_fac_reply(out: std::process::Output) -> Rr3OtaRes<Value> {
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        rr3_log(&format!(
            "ctl.ota.factory 恢复出厂引导已切换：{}",
            stdout.lines().next().unwrap_or("")
        ));
        return Ok(json!({
            "ok": true,
            "message": stdout,
            "next": "重启后进入 rr_factory 一次性出厂恢复引导（rr_factory 分区本体不写）"
        }));
    }
    let msg = [stderr, stdout]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let code = rr3_ota_code(&out);
    rr3_log(&format!("ctl.ota.factory 被拒（code={code:?}）：{msg}"));
    Err((code, format!("恢复出厂被拒：{msg}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fix(tag: &str) -> (PathBuf, Rr3OtaTrust) {
        let root = std::env::temp_dir().join(format!("rr3-ota-fac-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let boot = root.join("boot");
        fs::create_dir_all(&boot).unwrap();
        fs::write(boot.join("extlinux.conf"), b"root=LABEL=rr_a\n").unwrap();
        let trust = Rr3OtaTrust {
            bootconf: vec![boot],
            ..Rr3OtaTrust::default()
        };
        (root, trust)
    }

    #[test]
    fn factory_param_gate() {
        let (root, trust) = fix("gate");
        let bootconf = root
            .join("boot/extlinux.conf")
            .to_string_lossy()
            .into_owned();
        let args = rr3_fac_args(&json!({"confirm": true, "bootconf": bootconf}), &trust).unwrap();
        assert_eq!(args[0], "factory");
        assert_eq!(args[1], "--bootconf");
        assert_eq!(args[2], bootconf);

        let bad = json!({"bootconf": bootconf});
        let (code, msg) = rr3_fac_args(&bad, &trust).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Permission);
        assert!(msg.contains("confirm"), "缺确认须 Permission: {msg}");

        let bad = json!({"confirm": true, "bootconf": bootconf, "slot": "rr_b"});
        let (code, msg) = rr3_fac_args(&bad, &trust).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(msg.contains("slot"), "未知键须拒: {msg}");

        let bad = json!({"confirm": true, "bootconf": "/etc/passwd"});
        let (code, msg) = rr3_fac_args(&bad, &trust).unwrap_err();
        assert_eq!(code, Rr3StatusCode::Invalid);
        assert!(
            msg.contains("bootconf") && msg.contains("受控目录"),
            "受控表外路径须拒: {msg}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

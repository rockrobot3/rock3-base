// SPDX-License-Identifier: Apache-2.0
//! 周期检查下载段（U3 download）：命中 update-available 后委托
//! `rr3-ota-ctl stage-update` 完成签名索引复核、下载验签与受控暂存原子落位。
//! 不切槽/不重启；参数来自已校验周期配置与 `ctl.ota_check` 回执身份。

use serde_json::Value;

use super::super::Rr3OtaTrust;
use super::Rr3WatchCfg;

fn rr3_stage_argv(cfg: &Rr3WatchCfg, reply: &Value) -> Result<Vec<String>, String> {
    let field = |k: &str| -> Result<String, String> {
        reply[k]
            .as_str()
            .filter(|s| !matches!(*s, "" | "-"))
            .map(str::to_string)
            .ok_or_else(|| format!("ota_check 回执缺 {k}（无法执行下载暂存）"))
    };
    let mut vals = [String::new(), String::new(), String::new()];
    for (i, k) in ["platform", "board", "current"].iter().enumerate() {
        vals[i] = field(k)?;
    }
    let [platform, board, current] = vals;
    let trust = Rr3OtaTrust::rr3_from_env();
    let key_dir = trust
        .keys
        .first()
        .ok_or("RR3_OTA_TRUST_KEYS 未注入（无法执行下载暂存）")?;
    Ok(vec![
        "stage-update".to_string(),
        "--index-url".to_string(),
        cfg.index_url.clone(),
        "--channel".to_string(),
        cfg.channel.clone(),
        "--platform".to_string(),
        platform,
        "--board".to_string(),
        board,
        "--current-version".to_string(),
        current,
        "--pub-dir".to_string(),
        key_dir.display().to_string(),
        "--stage-dir".to_string(),
        cfg.stage_dir.clone(),
    ])
}

/// 执行下载暂存子进程：成功返回稳定行摘要，失败返回点名原因。
pub(super) fn rr3_watch_stage(cfg: &Rr3WatchCfg, reply: &Value) -> Result<String, String> {
    let args = rr3_stage_argv(cfg, reply)?;
    let out = super::super::rr3_ota_spawn(&args).map_err(|(_, e)| e)?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        return Ok(stdout.lines().next().unwrap_or("").to_string());
    }
    let detail = [stderr, stdout]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let code = out.status.code().unwrap_or(-1);
    Err(format!(
        "stage-update 失败（rc={code}）：{}",
        detail.lines().next().unwrap_or("")
    ))
}

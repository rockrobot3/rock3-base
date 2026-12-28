// SPDX-License-Identifier: Apache-2.0
//! 启动确认门（0.0.8 R3-b）：`ota-confirm --env P` 在健康门通过后解除回滚链。
//!
//! 健康门复用面板 `/api/healthz` 与 rrd `ctl.status`/`ctl.health` 聚合输出：
//! 六模块 running、无重启耗尽/看门狗越限/降级，稳定窗默认 5s，超时默认 60s；
//! 当前 boot_id 须与升级记录匹配（armed→confirming 过渡仅允许重启后一次）；
//! `upgrade_available` 非 1 时幂等成功，不重复写 env。

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rr_ota::{bootenv, Rr3Slot};

mod confirm_health;
use confirm_health::rr3_gate_check;

const RR3_RECORD_PHASE_ARMED: &str = "armed";
const RR3_RECORD_PHASE_CONFIRM: &str = "confirming";
const RR3_CONFIRM_DEF_STABLE: u64 = 5;
const RR3_CONFIRM_DEF_TIMEOUT: u64 = 60;
const RR3_CONFIRM_DEF_POLL_MS: u64 = 500;
const RR3_BOOT_ID_FILE: &str = "/proc/sys/kernel/random/boot_id";
const RR3_PANEL_HEALTH_URL: &str = "http://127.0.0.1:8080/api/healthz";
const RR3_TASK_RRD: u64 = 1;

/// 确认门配置（参数面全部显式落位，路径不靠隐式猜测）。
struct Rr3Conf {
    env: String,
    record: String,
    bus: String,
    panel_url: String,
    boot_id_file: String,
    health_file: Option<String>,
    stable_sec: u64,
    timeout_sec: u64,
    poll_ms: u64,
}

/// 升级记录（`<env>.ota-record`，key=value 行）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rr3Record {
    phase: String,
    boot_id: String,
    slot: String,
    version: String,
}

fn rr3_conf_use(msg: String) -> (String, ExitCode) {
    (msg, ExitCode::from(2))
}

fn rr3_conf_deny(msg: String) -> (String, ExitCode) {
    (msg, ExitCode::from(1))
}

fn rr3_conf_num(args: &[String], flag: &str, def: u64) -> Result<u64, (String, ExitCode)> {
    rr3_conf_opt(args, flag)?.map_or(Ok(def), |s| {
        s.parse::<u64>()
            .map_err(|_| rr3_conf_use(format!("{flag} 须为非负整数，实际 {s}")))
    })
}

fn rr3_conf_opt(args: &[String], flag: &str) -> Result<Option<String>, (String, ExitCode)> {
    crate::args::rr3_opt_arg(args, flag).map_err(rr3_conf_use)
}

pub(super) fn rr3_read_text(
    path: &str,
    what: &str,
    max: u64,
) -> Result<String, (String, ExitCode)> {
    rr_ipc::read::rr3_bytes_read(Path::new(path), max)
        .map_err(|e| rr3_conf_deny(format!("读{what} {path} 失败：{e}")))
        .and_then(|b| {
            String::from_utf8(b).map_err(|e| rr3_conf_deny(format!("{what} {path} 非 UTF-8：{e}")))
        })
}

fn rr3_conf_req(args: &[String], flag: &str) -> Result<String, (String, ExitCode)> {
    rr3_conf_opt(args, flag).and_then(|v| {
        v.ok_or_else(|| rr3_conf_use(format!("缺必需参数 {flag}（如 --env /etc/fw_env.config）")))
    })
}

fn rr3_conf_paths(args: &[String]) -> Result<(String, String, String), (String, ExitCode)> {
    rr3_conf_req(args, "--env").and_then(|env| {
        rr3_conf_opt(args, "--record")
            .map(|v| v.unwrap_or_else(|| format!("{env}.ota-record")))
            .and_then(|record| {
                rr3_conf_opt(args, "--bus-path").map(|v| {
                    let bus = v
                        .or_else(|| std::env::var("RR3_BUS_PATH").ok())
                        .unwrap_or_else(|| rr_ipc::RR3_UDS_PATH_DEFAULT.to_string());
                    (env.clone(), record, bus)
                })
            })
    })
}

fn rr3_conf_src(args: &[String]) -> Result<(String, String, Option<String>), (String, ExitCode)> {
    rr3_conf_opt(args, "--panel-url").and_then(|panel| {
        let panel_url = panel.unwrap_or_else(|| RR3_PANEL_HEALTH_URL.to_string());
        rr3_conf_opt(args, "--boot-id-file").and_then(|boot| {
            let boot_id_file = boot.unwrap_or_else(|| RR3_BOOT_ID_FILE.to_string());
            rr3_conf_opt(args, "--health-file")
                .map(|health_file| (panel_url, boot_id_file, health_file))
        })
    })
}

fn rr3_conf_win(args: &[String]) -> Result<(u64, u64, u64), (String, ExitCode)> {
    rr3_conf_num(args, "--stable-sec", RR3_CONFIRM_DEF_STABLE).and_then(|stable| {
        rr3_conf_num(args, "--timeout-sec", RR3_CONFIRM_DEF_TIMEOUT).and_then(|timeout| {
            rr3_conf_num(args, "--poll-ms", RR3_CONFIRM_DEF_POLL_MS)
                .map(|poll| (stable, timeout, poll))
        })
    })
}

fn rr3_conf_parse(args: &[String]) -> Result<Rr3Conf, (String, ExitCode)> {
    rr3_conf_paths(args).and_then(|(env, record, bus)| {
        rr3_conf_src(args).and_then(|(panel_url, boot_id_file, health_file)| {
            rr3_conf_win(args).map(|(stable_sec, timeout_sec, poll_ms)| Rr3Conf {
                env,
                record,
                bus,
                panel_url,
                boot_id_file,
                health_file,
                stable_sec,
                timeout_sec,
                poll_ms,
            })
        })
    })
}

fn rr3_boot_id(path: &str) -> Result<String, (String, ExitCode)> {
    let s = rr3_read_text(path, "boot_id", 128)?;
    let id = s.trim();
    if id.is_empty() {
        return Err(rr3_conf_deny(format!("boot_id {path} 为空，拒绝确认")));
    }
    Ok(id.to_string())
}

fn rr3_record_line(r: &mut Rr3Record, line: &str) -> Result<(), String> {
    let Some((k, v)) = line.split_once('=') else {
        return Err(format!("升级记录行缺 '='：{line}"));
    };
    if k == "phase" {
        r.phase = v.to_string();
        return Ok(());
    }
    if k == "boot_id" {
        r.boot_id = v.to_string();
        return Ok(());
    }
    if k == "slot" {
        r.slot = v.to_string();
        return Ok(());
    }
    if k == "version" {
        r.version = v.to_string();
        return Ok(());
    }
    Err(format!("升级记录未知键 {k}"))
}

fn rr3_record_parse(text: &str) -> Result<Rr3Record, String> {
    let mut r = Rr3Record {
        phase: String::new(),
        boot_id: String::new(),
        slot: String::new(),
        version: String::new(),
    };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        rr3_record_line(&mut r, line)?;
    }
    if !matches!(
        r.phase.as_str(),
        RR3_RECORD_PHASE_ARMED | RR3_RECORD_PHASE_CONFIRM
    ) {
        return Err(format!("升级记录 phase 非法：{}", r.phase));
    }
    if [&r.boot_id, &r.slot].iter().any(|s| s.is_empty()) {
        return Err("升级记录缺 boot_id/slot".to_string());
    }
    Ok(r)
}

fn rr3_record_load(path: &str) -> Result<Rr3Record, (String, ExitCode)> {
    rr3_read_text(path, "升级记录", 4096).and_then(|text| {
        rr3_record_parse(&text).map_err(|e| rr3_conf_deny(format!("升级记录 {path} 非法：{e}")))
    })
}

fn rr3_record_render(r: &Rr3Record) -> String {
    format!(
        "phase={}\nboot_id={}\nslot={}\nversion={}\n",
        r.phase, r.boot_id, r.slot, r.version
    )
}

fn rr3_record_store(path: &str, r: &Rr3Record) -> Result<(), (String, ExitCode)> {
    let tmp = format!("{path}.{}.tmp", std::process::id());
    std::fs::write(&tmp, rr3_record_render(r))
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            rr3_conf_deny(format!("写升级记录 {path} 失败：{e}"))
        })
}

/// 升级编排成功后写 armed 记录（boot_id 为重启前旧值，confirm 首次启动核对已重启）。
pub(crate) fn rr3_conf_record_arm(
    env_cfg: &str,
    slot: Rr3Slot,
    version: &str,
) -> Result<String, String> {
    let boot_id = rr3_read_text(RR3_BOOT_ID_FILE, "boot_id", 128)
        .map_err(|(e, _)| e)?
        .trim()
        .to_string();
    if boot_id.is_empty() {
        return Err("boot_id 为空，拒绝写升级记录".into());
    }
    let rec = Rr3Record {
        phase: RR3_RECORD_PHASE_ARMED.to_string(),
        boot_id,
        slot: slot.rr3_slot_label().to_string(),
        version: version.to_string(),
    };
    let path = format!("{env_cfg}.ota-record");
    rr3_record_store(&path, &rec).map_err(|(e, _)| e)?;
    Ok(path)
}

fn rr3_record_advance(cfg: &Rr3Conf, current: &str) -> Result<Rr3Record, (String, ExitCode)> {
    let mut rec = rr3_record_load(&cfg.record)?;
    if rec.phase == RR3_RECORD_PHASE_ARMED {
        if rec.boot_id == current {
            return Err(rr3_conf_deny(format!(
                "升级记录仍为 armed 且 boot_id 未变（{current}）：尚未重启到新槽，拒绝确认"
            )));
        }
        rec.phase = RR3_RECORD_PHASE_CONFIRM.to_string();
        rec.boot_id = current.to_string();
        rr3_record_store(&cfg.record, &rec)?;
        return Ok(rec);
    }
    if rec.boot_id != current {
        return Err(rr3_conf_deny(format!(
            "当前 boot_id {current} 与升级记录 {} 不匹配（异常重启/错槽），拒绝确认",
            rec.boot_id
        )));
    }
    Ok(rec)
}

fn rr3_confirm_wait(cfg: &Rr3Conf) -> Result<(), (String, ExitCode)> {
    let start = Instant::now();
    let stable = Duration::from_secs(cfg.stable_sec);
    let limit = Duration::from_secs(cfg.timeout_sec);
    let mut since: Option<Instant> = None;
    let mut last = "未采集".to_string();
    loop {
        let res = rr3_gate_check(cfg);
        if res.is_ok() {
            let t = *since.get_or_insert_with(Instant::now);
            if t.elapsed() >= stable {
                return Ok(());
            }
        } else {
            since = None;
            last = res.err().unwrap_or_default();
        }
        if start.elapsed() >= limit {
            return Err(rr3_conf_deny(format!(
                "健康门超时 {}s：最近原因={last}；未解除回滚链（bootlimit/altbootcmd 保持兜底）",
                cfg.timeout_sec
            )));
        }
        std::thread::sleep(Duration::from_millis(cfg.poll_ms.max(1)));
    }
}

fn rr3_confirm_apply(cfg: &Rr3Conf) -> Result<String, (String, ExitCode)> {
    let path = Path::new(&cfg.env);
    let _lock = bootenv::rr3_env_lock(path).map_err(rr3_conf_deny)?;
    let dev = crate::bootconf_cmd::rr3_env_dev(path)?;
    let mut env =
        bootenv::rr3_env_read(&dev).map_err(|e| rr3_conf_deny(format!("读 env 失败：{e}")))?;
    if env.rr3_env_get("upgrade_available") != Some("1") {
        return Ok("已确认（upgrade_available 已为 0，幂等成功）".to_string());
    }
    env.rr3_rollback_ok()
        .map_err(|e| rr3_conf_deny(format!("解除回滚链失败：{e}")))?;
    bootenv::rr3_env_write(&dev, &env).map_err(|e| rr3_conf_deny(format!("写回 env 失败：{e}")))?;
    Ok(format!(
        "rollback ok：upgrade_available=0 bootcount=0（bootlimit/altbootcmd 保留排障） env={}",
        cfg.env
    ))
}

fn rr3_env_is_pending(env: &str) -> Result<bool, (String, ExitCode)> {
    let dev = crate::bootconf_cmd::rr3_env_dev(Path::new(env))?;
    let e = bootenv::rr3_env_read(&dev).map_err(|e| rr3_conf_deny(format!("读 env 失败：{e}")))?;
    Ok(e.rr3_env_get("upgrade_available") == Some("1"))
}

fn rr3_confirm_pre(args: &[String]) -> Result<Option<Rr3Conf>, (String, ExitCode)> {
    let cfg = rr3_conf_parse(args)?;
    if !rr3_env_is_pending(&cfg.env)? {
        return Ok(None);
    }
    Ok(Some(cfg))
}

/// `ota-confirm --env P`：健康门通过且 boot_id 对账后执行一次 rollback ok。
pub(crate) fn rr3_cmd_confirm(args: &[String]) -> Result<String, (String, ExitCode)> {
    let Some(cfg) = rr3_confirm_pre(args)? else {
        return Ok("OTA 确认：upgrade_available 非 1，无需确认（幂等成功）".to_string());
    };
    let current = rr3_boot_id(&cfg.boot_id_file)?;
    let rec = rr3_record_advance(&cfg, &current)?;
    rr3_confirm_wait(&cfg)?;
    let msg = rr3_confirm_apply(&cfg)?;
    Ok(format!(
        "OTA 确认 PASS：slot={} version={} boot_id={current} stable={}s timeout={}s；{msg}",
        rec.slot, rec.version, cfg.stable_sec, cfg.timeout_sec
    ))
}

#[cfg(test)]
mod tests;

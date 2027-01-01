// SPDX-License-Identifier: Apache-2.0
//! rrd 周期更新检查线程（U3 检查段）：启动后延迟首查 + 周期检查（默认日级，
//! 周期钳位 [300s, 7d]、±min(1h, 周期/4) 抖动、失败指数退避封顶到周期）。
//!
//! 配置走装机 env（`/etc/rockrobot3/ota.env` 注入）：`RR3_OTA_INDEX_URL` 缺省
//! 即关闭（不建线程）；`RR3_OTA_CHANNEL` 默认 stable 且必须过通道词表；
//! `RR3_OTA_UPDATE_MODE` 本轮只接受 notify（download/apply 未启用自动动作时
//! fail-closed 关闭并点名，不静默降级）；`RR3_OTA_CHECK_PERIOD_S` 非法按缺省。
//! 检查复用 `ctl.ota_check` 同一执行链（目标表/受控表/验签索引单点），失败
//! 统一归类 error 并计入状态快照（ctl.status.ota_watch），不阻塞启动主链。

use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::rr3_log;

use super::Rr3OtaRes;

/// 周期钳位下限（防高频打扰）与上限（防永不检查）。
const RR3_WATCH_MIN_S: u64 = 300;
const RR3_WATCH_MAX_S: u64 = 7 * 86_400;
/// 缺省检查周期（日级）。
const RR3_WATCH_PERIOD_S: u64 = 86_400;
/// 抖动的绝对上界（±1h），小周期时按周期的 1/4 收窄。
const RR3_WATCH_JITTER_S: u64 = 3_600;
/// 启动首查延迟：不阻塞开机主链，等网络/业务起齐后再查一次。
const RR3_WATCH_BOOT_S: u64 = 60;
/// 失败指数退避的起始秒（首败后等 5 分钟，逐败翻倍直到周期上限）。
const RR3_WATCH_BACKOFF_S: u64 = 300;

struct Rr3WatchCfg {
    index_url: String,
    channel: String,
    period_s: u64,
    jitter_s: u64,
}

/// 周期检查状态快照（日志环之外的机器可读账：ctl.status.ota_watch）。
struct Rr3WatchSnap {
    checks: u64,
    errors: u64,
    last_action: String,
    last_error: String,
}

static WATCH: Mutex<Rr3WatchSnap> = Mutex::new(Rr3WatchSnap {
    checks: 0,
    errors: 0,
    last_action: String::new(),
    last_error: String::new(),
});

/// 读环境串（坏 UTF-8 留痕并按缺省处理；空串视作未设）。
fn rr3_watch_env(key: &str) -> Option<String> {
    rr_ipc::rr3_env_utf8(key, std::env::var_os(key))
        .unwrap_or_else(|e| {
            rr3_log(&format!("OTA 周期检查关闭：{e}"));
            None
        })
        .filter(|s| !s.is_empty())
}

/// 配置解析：索引源缺失=关闭；通道/模式/周期均过词表或钳位并留痕。
fn rr3_watch_cfg() -> Option<Rr3WatchCfg> {
    let index_url = rr3_watch_env("RR3_OTA_INDEX_URL")?;
    let channel = rr3_watch_env("RR3_OTA_CHANNEL").unwrap_or_else(|| "stable".to_string());
    if !rr_ota::update_index::RR3_INDEX_CHANNELS.contains(&channel.as_str()) {
        rr3_log(&format!(
            "OTA 周期检查关闭：RR3_OTA_CHANNEL={channel} 不在通道词表（在册：{}）",
            rr_ota::update_index::RR3_INDEX_CHANNELS.join("/")
        ));
        return None;
    }
    let mode = rr3_watch_env("RR3_OTA_UPDATE_MODE").unwrap_or_else(|| "notify".to_string());
    if mode != "notify" {
        rr3_log(&format!(
            "OTA 周期检查关闭：RR3_OTA_UPDATE_MODE={mode} 尚未启用自动动作（仅 notify 可启用检查线程）"
        ));
        return None;
    }
    let raw = crate::envnum::rr3_env_num("RR3_OTA_CHECK_PERIOD_S", RR3_WATCH_PERIOD_S);
    let period_s = raw.clamp(RR3_WATCH_MIN_S, RR3_WATCH_MAX_S);
    if period_s != raw {
        rr3_log(&format!(
            "OTA 检查周期钳位：RR3_OTA_CHECK_PERIOD_S={raw} → {period_s}（合法域 [{RR3_WATCH_MIN_S}, {RR3_WATCH_MAX_S}]）"
        ));
    }
    let jitter_s = (period_s / 4).min(RR3_WATCH_JITTER_S);
    Some(Rr3WatchCfg {
        index_url,
        channel,
        period_s,
        jitter_s,
    })
}

/// 计算下一拍休眠秒数：成功回周期基准；失败按 300s 翻倍封顶周期；再叠 ±抖动。
fn rr3_watch_sleep(cfg: &Rr3WatchCfg, fails: u32) -> u64 {
    let base = cfg.period_s;
    let delay = if fails == 0 {
        base
    } else {
        (RR3_WATCH_BACKOFF_S << fails.saturating_sub(1).min(12)).min(base)
    };
    let span = cfg.jitter_s.min(delay / 4);
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    delay - span + seed % (span * 2 + 1)
}

/// 记一拍检查结果（成功/失败分类计数 + 日志），返回下一拍失败计数。
fn rr3_watch_apply(res: &Rr3OtaRes<Value>, fails: u32) -> u32 {
    let (act, detail) = match res {
        Ok(v) => (
            v["action"].as_str().unwrap_or("-"),
            v["message"]
                .as_str()
                .or_else(|| v["reason"].as_str())
                .unwrap_or(""),
        ),
        Err((_, e)) => ("error", e.as_str()),
    };
    let bad = act == "error";
    let (checks, errors) = rr3_watch_note(act, detail, bad);
    rr3_log(&format!(
        "OTA 周期检查#{checks}：action={act} detail={detail} errors={errors}"
    ));
    if bad {
        fails.saturating_add(1)
    } else {
        0
    }
}

fn rr3_watch_note(act: &str, detail: &str, bad: bool) -> (u64, u64) {
    let mut s = crate::rr3_lock(&WATCH);
    s.checks += 1;
    s.errors += u64::from(bad);
    s.last_action = act.to_string();
    s.last_error = if bad {
        detail.to_string()
    } else {
        String::new()
    };
    (s.checks, s.errors)
}

/// 周期循环：首查延迟后进入 check→note→sleep 循环（配置/参数面已定格）。
fn rr3_watch_loop(cfg: Rr3WatchCfg) {
    let params = json!({ "index_url": cfg.index_url, "channel": cfg.channel });
    std::thread::sleep(Duration::from_secs(RR3_WATCH_BOOT_S));
    let mut fails = 0u32;
    loop {
        let res = super::check::rr3_ctl_ota_check(&params);
        fails = rr3_watch_apply(&res, fails);
        std::thread::sleep(Duration::from_secs(rr3_watch_sleep(&cfg, fails)));
    }
}

/// 启动周期检查线程（索引源未配置/模式不支持时不建线程，仅启动成功才打印一行）。
pub(super) fn rr3_watch_spawn() {
    let Some(cfg) = rr3_watch_cfg() else {
        return;
    };
    rr3_log(&format!(
        "OTA 周期检查已启动：channel={} host={} period={}s jitter=±{}s mode=notify（首查延迟 {}s）",
        cfg.channel,
        super::rr3_ota_url_host(&cfg.index_url),
        cfg.period_s,
        cfg.jitter_s,
        RR3_WATCH_BOOT_S
    ));
    let spawned = std::thread::Builder::new()
        .name("rr3-ota-watch".to_string())
        .spawn(move || rr3_watch_loop(cfg));
    if let Err(e) = spawned {
        rr3_log(&format!("OTA 周期检查线程启动失败（周期检查未启用）: {e}"));
    }
}

/// 状态快照 JSON（ctl.status.ota_watch 消费；不泄露索引 URL）。
pub(super) fn rr3_watch_json() -> Value {
    let s = crate::rr3_lock(&WATCH);
    json!({
        "checks": s.checks,
        "errors": s.errors,
        "last_action": s.last_action,
        "last_error": s.last_error,
    })
}

#[cfg(test)]
mod tests;

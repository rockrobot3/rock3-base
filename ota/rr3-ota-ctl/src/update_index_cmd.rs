// SPDX-License-Identifier: Apache-2.0
//! `update-check`：拉取签名更新索引、验签、按通道 serial 防回滚、选目标比版本。
//!
//! 只读检查（不写槽位/不切引导）：索引与签名走既有 HTTP 流式下载上限与信任面，
//! 索引正文由 `rr-ota::update_index` 严格解析/验签，serial 状态原子落盘到
//! `ota-index-<channel>.state`；输出稳定行式供 rrd/面板消费。

use std::cmp::Ordering::{Equal, Greater, Less};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rr_ota::sign;
use rr_ota::update_index::{
    rr3_index_accept, rr3_index_digest, rr3_index_find, rr3_index_parse, rr3_state_parse,
    rr3_state_render, Rr3IndexState, Rr3UpdateIndex, RR3_INDEX_HOSTS, RR3_STATE_MAX,
};

use crate::args::{rr3_fail, rr3_opt_use, rr3_pairs_check, rr3_req_arg, rr3_use};
use crate::fetch_cmd::{http, trust::Rr3FetchTrust};
use crate::sign_cmd::{io, rr3_key_src};

const CHECK_FLAGS: [&str; 9] = [
    "--index-url",
    "--channel",
    "--platform",
    "--board",
    "--current-version",
    "--state-dir",
    "--mode",
    "--pub",
    "--pub-dir",
];

const CHECK_REQ: [(&str, &str); 5] = [
    ("--index-url", "update-check 必须显式传 --index-url"),
    ("--channel", "update-check 必须显式传 --channel"),
    ("--platform", "update-check 必须显式传 --platform"),
    ("--board", "update-check 必须显式传 --board"),
    (
        "--current-version",
        "update-check 必须显式传 --current-version",
    ),
];

pub(crate) struct Rr3CheckArgs {
    pub(crate) index_url: String,
    pub(crate) channel: String,
    pub(crate) platform: String,
    pub(crate) board: String,
    pub(crate) current: String,
    pub(crate) pubkey: Option<PathBuf>,
    pub(crate) pub_dir: Option<PathBuf>,
    pub(crate) state_dir: PathBuf,
}

/// 索引模式解析结果（供 `online-upgrade --index-url/--channel` 复用）。
pub(crate) struct Rr3IndexHit {
    pub(crate) action: &'static str,
    pub(crate) version: String,
    pub(crate) base_url: String,
    pub(crate) reason: String,
    pub(crate) min_supported: String,
    pub(crate) serial: u64,
}

fn rr3_check_req(args: &[String]) -> Result<[String; 5], (String, ExitCode)> {
    let mut out: [String; 5] = std::array::from_fn(|_| String::new());
    for (i, (flag, why)) in CHECK_REQ.iter().enumerate() {
        out[i] = rr3_req_arg(args, flag, why)?;
    }
    Ok(out)
}

fn rr3_check_shape(v: &[String; 5]) -> Result<(), (String, ExitCode)> {
    sign::rr3_token_check(&v[2], 32, "--platform").map_err(rr3_use)?;
    sign::rr3_token_check(&v[3], 32, "--board").map_err(rr3_use)?;
    let _ = sign::rr3_version_parse(&v[4])
        .map_err(|e| rr3_use(format!("--current-version 形制非法：{e}")))?;
    Ok(())
}

fn rr3_check_mode(args: &[String]) -> Result<(), (String, ExitCode)> {
    let Some(m) = rr3_opt_use(args, "--mode")? else {
        return Ok(());
    };
    if m == "check" {
        return Ok(());
    }
    Err(rr3_use(format!(
        "update-check 仅支持 --mode check（收到 {m:?}；下载/应用走 online-upgrade）"
    )))
}

fn rr3_check_parse(args: &[String]) -> Result<[String; 5], (String, ExitCode)> {
    rr3_pairs_check(args, &CHECK_FLAGS, "update-check")?;
    let req = rr3_check_req(args)?;
    rr3_check_shape(&req)?;
    rr3_check_mode(args)?;
    Ok(req)
}

fn rr3_check_keys(
    args: &[String],
    trust: &Rr3FetchTrust,
) -> Result<(Option<PathBuf>, Option<PathBuf>), (String, ExitCode)> {
    let (pubkey, pub_dir) = rr3_key_src(args)?;
    let pubkey = pubkey.map(|p| trust.rr3_key_chk("pub", &p)).transpose()?;
    let pub_dir = pub_dir
        .map(|d| trust.rr3_key_chk("pub-dir", &d))
        .transpose()?;
    Ok((pubkey, pub_dir))
}

fn rr3_state_dir(args: &[String]) -> Result<PathBuf, (String, ExitCode)> {
    if let Some(d) = rr3_opt_use(args, "--state-dir")? {
        return Ok(PathBuf::from(d));
    }
    let base = std::env::var("RR3_DATA_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/rr3"));
    Ok(base)
}

fn rr3_assemble(req: [String; 5], args: &[String]) -> Result<Rr3CheckArgs, (String, ExitCode)> {
    let [index_url, channel, platform, board, current] = req;
    let trust = Rr3FetchTrust::rr3_load();
    let index_url = trust.rr3_url_chk(&index_url)?;
    let (pubkey, pub_dir) = rr3_check_keys(args, &trust)?;
    let state_dir = rr3_state_dir(args)?;
    Ok(Rr3CheckArgs {
        index_url,
        channel,
        platform,
        board,
        current,
        pubkey,
        pub_dir,
        state_dir,
    })
}

fn rr3_check_args(args: &[String]) -> Result<Rr3CheckArgs, (String, ExitCode)> {
    let req = rr3_check_parse(args)?;
    rr3_assemble(req, args)
}

/// 索引模式参数装配（`online-upgrade` 的其余升级参数不参与成对门）。
pub(crate) fn rr3_args_online(args: &[String]) -> Result<Rr3CheckArgs, (String, ExitCode)> {
    let req = rr3_check_req(args)?;
    rr3_check_shape(&req)?;
    rr3_assemble(req, args)
}

fn rr3_fetch_idx(a: &Rr3CheckArgs, dir: &Path) -> Result<(Vec<u8>, String), (String, ExitCode)> {
    let idx_path = dir.join("rr3-index.txt");
    let sig_path = dir.join("rr3-index.txt.sig");
    let sig_url = format!("{}.sig", a.index_url);
    let agent = http::rr3_agent();
    http::rr3_http_get(&agent, &a.index_url, &idx_path, http::RR3_FETCH_TEXT_MAX)?;
    http::rr3_http_get(&agent, &sig_url, &sig_path, http::RR3_FETCH_TEXT_MAX)?;
    let bytes = io::rr3_read_capped(&idx_path, "索引临时件", http::RR3_FETCH_TEXT_MAX)?;
    let sig = io::rr3_read_trimmed(&sig_path, "索引签名")?;
    Ok((bytes, sig))
}

fn rr3_pub_hex(a: &Rr3CheckArgs, key_id: [u8; 8]) -> Result<String, (String, ExitCode)> {
    let path = a.pubkey.clone().unwrap_or_else(|| {
        a.pub_dir
            .as_ref()
            .map(|d| d.join(format!("{}.pub", sign::rr3_hex_encode(&key_id))))
            .unwrap_or_default()
    });
    let hex = io::rr3_read_trimmed(&path, "公钥")?;
    sign::rr3_pubkey_parse(&hex).map_err(|e| rr3_fail(format!("公钥形制非法：{e}")))?;
    Ok(hex)
}

fn rr3_verify_index(a: &Rr3CheckArgs, dir: &Path) -> Result<Vec<u8>, (String, ExitCode)> {
    let (bytes, sig) = rr3_fetch_idx(a, dir)?;
    let idx = rr3_index_parse(&bytes, &a.channel, &RR3_INDEX_HOSTS).map_err(rr3_fail)?;
    let pub_hex = rr3_pub_hex(a, idx.key_id)?;
    sign::rr3_verify_raw(&bytes, &sig, &pub_hex, idx.key_id)
        .map_err(|e| rr3_fail(format!("索引验签失败：{e}")))?;
    Ok(bytes)
}

fn rr3_state_path(a: &Rr3CheckArgs) -> PathBuf {
    a.state_dir.join(format!("ota-index-{}.state", a.channel))
}

fn rr3_state_load(path: &Path, channel: &str) -> Result<Option<Rr3IndexState>, (String, ExitCode)> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = io::rr3_read_capped(path, "索引状态", RR3_STATE_MAX as u64)?;
    rr3_state_parse(&bytes, channel)
        .map(Some)
        .map_err(|e| rr3_fail(format!("索引状态损坏（{}）：{e}", path.display())))
}

fn rr3_state_save(
    path: &Path,
    channel: &str,
    st: &Rr3IndexState,
) -> Result<(), (String, ExitCode)> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|e| rr3_fail(format!("创建状态目录 {} 失败：{e}", dir.display())))?;
    io::rr3_write_atomic(path, rr3_state_render(channel, st).as_bytes())
}

fn rr3_state_commit(a: &Rr3CheckArgs, bytes: &[u8], serial: u64) -> Result<(), (String, ExitCode)> {
    let path = rr3_state_path(a);
    let old = rr3_state_load(&path, &a.channel)?;
    let sha = rr3_index_digest(bytes);
    let st = rr3_index_accept(old.as_ref(), serial, sha).map_err(rr3_fail)?;
    rr3_state_save(&path, &a.channel, &st)
}

fn rr3_verdict(cur: &str, latest: &str, withdrawn: bool) -> (&'static str, String, String) {
    let ord = sign::rr3_version_cmp(cur, latest).unwrap_or(Equal);
    match ord {
        Less => {
            let reason = if withdrawn { "current-withdrawn" } else { "ok" };
            ("update-available", latest.to_string(), reason.to_string())
        }
        Equal => ("up-to-date", latest.to_string(), "ok".to_string()),
        Greater => (
            "blocked",
            latest.to_string(),
            "downgrade-blocked".to_string(),
        ),
    }
}

fn rr3_decide<'a>(idx: &'a Rr3UpdateIndex<'a>, a: &Rr3CheckArgs) -> (&'static str, String, String) {
    let Some(t) = rr3_index_find(idx, &a.platform, &a.board) else {
        return ("blocked", "none".to_string(), "no-target".to_string());
    };
    let key = (a.platform.as_str(), a.board.as_str());
    if let Some(p) = idx.pauses.iter().find(|p| (p.platform, p.board) == key) {
        return (
            "blocked",
            t.version.to_string(),
            format!("paused:{}", p.reason),
        );
    }
    let old = sign::rr3_version_cmp(&a.current, idx.min_supported).is_ok_and(|o| o == Less);
    if old {
        return (
            "blocked",
            t.version.to_string(),
            "manual-upgrade-required".to_string(),
        );
    }
    let withdrawn = idx.withdraws.iter().any(|w| {
        (w.platform, w.board, w.version)
            == (a.platform.as_str(), a.board.as_str(), a.current.as_str())
    });
    rr3_verdict(&a.current, t.version, withdrawn)
}

fn rr3_work<T>(
    tag: &str,
    f: impl FnOnce(&Path) -> Result<T, (String, ExitCode)>,
) -> Result<T, (String, ExitCode)> {
    static RR3_WORK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = RR3_WORK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rr3-{tag}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| rr3_fail(format!("创建临时目录 {} 失败：{e}", dir.display())))?;
    let out = f(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn rr3_check_line(
    action: &str,
    a: &Rr3CheckArgs,
    latest: &str,
    min_supported: &str,
    serial: u64,
    reason: &str,
) -> String {
    format!(
        "action={action} current={} latest={latest} platform={} board={} \
min_supported={min_supported} serial={serial} reason={reason}",
        a.current, a.platform, a.board
    )
}

fn rr3_run_check(a: &Rr3CheckArgs, dir: &Path) -> Result<String, (String, ExitCode)> {
    let bytes = rr3_verify_index(a, dir)?;
    let idx = rr3_index_parse(&bytes, &a.channel, &RR3_INDEX_HOSTS).map_err(rr3_fail)?;
    rr3_state_commit(a, &bytes, idx.serial)?;
    let (action, latest, reason) = rr3_decide(&idx, a);
    Ok(rr3_check_line(
        action,
        a,
        &latest,
        idx.min_supported,
        idx.serial,
        &reason,
    ))
}

fn rr3_resolve_hit(a: &Rr3CheckArgs, dir: &Path) -> Result<Rr3IndexHit, (String, ExitCode)> {
    let bytes = rr3_verify_index(a, dir)?;
    let idx = rr3_index_parse(&bytes, &a.channel, &RR3_INDEX_HOSTS).map_err(rr3_fail)?;
    rr3_state_commit(a, &bytes, idx.serial)?;
    let (action, latest, reason) = rr3_decide(&idx, a);
    let base_url = rr3_index_find(&idx, &a.platform, &a.board)
        .map(|t| t.base_url.to_string())
        .unwrap_or_default();
    Ok(Rr3IndexHit {
        action,
        version: latest,
        base_url,
        reason,
        min_supported: idx.min_supported.to_string(),
        serial: idx.serial,
    })
}

/// update-check：校验参数 → 下载验签 → serial 防回滚 → 目标判定输出稳定行。
pub(crate) fn rr3_cmd_update_check(args: &[String]) -> Result<String, (String, ExitCode)> {
    let a = rr3_check_args(args)?;
    rr3_work("update-check", |dir| rr3_run_check(&a, dir))
}

/// 索引模式查询：供 online-upgrade 取目标版本/基址并更新 serial 状态。
pub(crate) fn rr3_query_hit(args: &[String]) -> Result<Rr3IndexHit, (String, ExitCode)> {
    let a = rr3_args_online(args)?;
    rr3_work("index-query", |dir| rr3_resolve_hit(&a, dir))
}

#[cfg(test)]
mod tests;

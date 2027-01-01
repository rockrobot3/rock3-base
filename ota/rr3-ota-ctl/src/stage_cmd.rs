// SPDX-License-Identifier: Apache-2.0
//! `stage-update`（U3 下载段）：按签名更新索引判定有可用更新后，复用 `fetch`
//! 的下载/验签链把规范三件套落到受控暂存根的独占临时目录，复核后原子改名发布
//! 为 `<channel>-<platform>-<board>-<version>`，并清理该目标同通道旧版暂存。
//!
//! 边界：不碰槽位/env/引导、不重启；索引/目标/版本/验签全部走既有单点；临时件
//! 失败即删；暂存根必须为绝对路径且不含穿越分量，符号链接一律拒。

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use crate::args::{rr3_fail, rr3_opt_use, rr3_pairs_check, rr3_req_arg, rr3_use};
use crate::fetch_cmd;
use crate::update_index_cmd::{self, Rr3IndexHit};

const RR3_STAGE_FLAGS: [&str; 9] = [
    "--index-url",
    "--channel",
    "--platform",
    "--board",
    "--current-version",
    "--state-dir",
    "--pub",
    "--pub-dir",
    "--stage-dir",
];

struct Rr3StagePlan {
    hit: Rr3IndexHit,
    channel: String,
    platform: String,
    board: String,
    current: String,
    root: PathBuf,
    label: String,
    prefix: String,
    tmp: PathBuf,
    final_dir: PathBuf,
}

fn rr3_stage_parse(args: &[String]) -> Result<(), (String, ExitCode)> {
    rr3_pairs_check(args, &RR3_STAGE_FLAGS, "stage-update")
}

fn rr3_stage_root(args: &[String]) -> Result<PathBuf, (String, ExitCode)> {
    let raw = rr3_req_arg(
        args,
        "--stage-dir",
        "stage-update 必须显式传 --stage-dir <暂存根目录>",
    )?;
    let p = Path::new(&raw);
    let clean = p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    if !clean {
        return Err(rr3_use(format!(
            "--stage-dir {raw} 非法（须绝对路径且不得含 . / .. 穿越分量）"
        )));
    }
    fetch_cmd::rr3_dir_prepare(&raw, "--stage-dir")
}

fn rr3_stage_join(
    args: &[String],
    root: PathBuf,
    hit: Rr3IndexHit,
) -> Result<Rr3StagePlan, (String, ExitCode)> {
    let channel = rr3_req_arg(args, "--channel", "stage-update 必须显式传 --channel")?;
    let platform = rr3_req_arg(args, "--platform", "stage-update 必须显式传 --platform")?;
    let board = rr3_req_arg(args, "--board", "stage-update 必须显式传 --board")?;
    let current = rr3_req_arg(
        args,
        "--current-version",
        "stage-update 必须显式传 --current-version",
    )?;
    let prefix = format!("{channel}-{platform}-{board}-");
    let label = format!("{prefix}{}", hit.version);
    let seq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let tmp = root.join(format!(".tmp-{label}-{}-{seq}", std::process::id()));
    let final_dir = root.join(&label);
    Ok(Rr3StagePlan {
        hit,
        channel,
        platform,
        board,
        current,
        root,
        label,
        prefix,
        tmp,
        final_dir,
    })
}

fn rr3_stage_plan(args: &[String]) -> Result<Rr3StagePlan, (String, ExitCode)> {
    rr3_stage_parse(args)?;
    let _ = update_index_cmd::rr3_args_online(args)?;
    let hit = update_index_cmd::rr3_query_hit(args)?;
    if hit.action != "update-available" {
        return Err(rr3_fail(format!(
            "索引判定 action={} latest={} reason={}（不执行暂存）",
            hit.action, hit.version, hit.reason
        )));
    }
    let root = rr3_stage_root(args)?;
    rr3_stage_join(args, root, hit)
}

fn rr3_stage_args(args: &[String], p: &Rr3StagePlan) -> Result<Vec<String>, (String, ExitCode)> {
    let mut out = vec![
        "fetch".to_string(),
        "--url".to_string(),
        p.hit.base_url.clone(),
        "--platform".to_string(),
        p.platform.clone(),
        "--board".to_string(),
        p.board.clone(),
        "--version".to_string(),
        p.hit.version.clone(),
        "--current-version".to_string(),
        p.current.clone(),
        "--out-dir".to_string(),
        p.tmp.to_string_lossy().into_owned(),
    ];
    for flag in ["--pub", "--pub-dir"] {
        if let Some(v) = rr3_opt_use(args, flag)? {
            out.push(flag.to_string());
            out.push(v);
        }
    }
    Ok(out)
}

fn rr3_stage_bytes(tmp: &Path, platform: &str, version: &str) -> Result<u64, (String, ExitCode)> {
    let img = tmp.join(fetch_cmd::rr3_img_name(platform, version));
    std::fs::metadata(&img)
        .map(|m| m.len())
        .map_err(|e| rr3_fail(format!("暂存件复核失败 {}：{e}", img.display())))
}

fn rr3_stage_clean(root: &Path, prefix: &str, keep: &str) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(n) = name.to_str() else { continue };
        let stale = n.starts_with(prefix) && n != keep && e.file_type().is_ok_and(|t| t.is_dir());
        if stale {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn rr3_stage_commit(p: &Rr3StagePlan) -> Result<(), (String, ExitCode)> {
    if let Ok(md) = std::fs::symlink_metadata(&p.final_dir) {
        if md.file_type().is_symlink() || !md.file_type().is_dir() {
            return Err(rr3_fail(format!(
                "暂存目标 {} 非真目录（拒绝覆盖）",
                p.final_dir.display()
            )));
        }
        std::fs::remove_dir_all(&p.final_dir)
            .map_err(|e| rr3_fail(format!("清理旧暂存 {} 失败：{e}", p.final_dir.display())))?;
    }
    std::fs::rename(&p.tmp, &p.final_dir)
        .map_err(|e| rr3_fail(format!("暂存原子改名失败：{e}")))?;
    rr3_stage_clean(&p.root, &p.prefix, &p.label);
    Ok(())
}

fn rr3_stage_drop(p: &Rr3StagePlan) {
    let _ = std::fs::remove_dir_all(&p.tmp);
}

/// 下载并原子暂存；任一步失败清理独占临时目录，不触碰既有暂存。
pub(crate) fn rr3_cmd_stage(args: &[String]) -> Result<String, (String, ExitCode)> {
    let p = rr3_stage_plan(args)?;
    let fargs = rr3_stage_args(args, &p)?;
    if let Err(e) = fetch_cmd::rr3_cmd_fetch(&fargs) {
        rr3_stage_drop(&p);
        return Err(e);
    }
    let bytes = match rr3_stage_bytes(&p.tmp, &p.platform, &p.hit.version) {
        Ok(b) => b,
        Err(e) => {
            rr3_stage_drop(&p);
            return Err(e);
        }
    };
    if let Err(e) = rr3_stage_commit(&p) {
        rr3_stage_drop(&p);
        return Err(e);
    }
    Ok(format!(
        "下载暂存完成：version={} platform={} board={} bytes={bytes} channel={}（未切槽/未重启）",
        p.hit.version, p.platform, p.board, p.channel
    ))
}

#[cfg(test)]
mod tests;

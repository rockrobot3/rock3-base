// SPDX-License-Identifier: Apache-2.0
//! `stage-update`（U3 下载段）：按签名更新索引判定有可用更新后，复用 `fetch`
//! 的下载/验签链把规范三件套落到受控暂存根的独占临时目录，复核后原子改名发布
//! 为 `<channel>-<platform>-<board>-<version>`，并清理该目标同通道旧版暂存。
//!
//! 边界：不碰槽位/env/引导、不重启；索引/目标/版本/验签全部走既有单点；临时件
//! 失败即删；暂存根必须为绝对路径且不含穿越分量，符号链接一律拒。

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use crate::args::{rr3_fail, rr3_pairs_check, rr3_req_arg, rr3_use};
use crate::fetch_cmd;
use crate::update_index_cmd::{self, Rr3CheckArgs, Rr3IndexHit};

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
    root: PathBuf,
    label: String,
    prefix: String,
    tmp: PathBuf,
    final_dir: PathBuf,
    fetch: Vec<String>,
}

fn rr3_stage_root(args: &[String]) -> Result<PathBuf, (String, ExitCode)> {
    let raw = rr3_req_arg(
        args,
        "--stage-dir",
        "stage-update 必须显式传 --stage-dir <暂存根目录>",
    )?;
    let p = Path::new(&raw);
    let path_ok = p.is_absolute()
        & p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    if !path_ok {
        return Err(rr3_use(format!(
            "--stage-dir {raw} 非法（须绝对路径且不得含 . / .. 穿越分量）"
        )));
    }
    fetch_cmd::rr3_dir_prepare(&raw, "--stage-dir")
}

fn rr3_stage_join(root: PathBuf, hit: Rr3IndexHit, a: Rr3CheckArgs) -> Rr3StagePlan {
    let prefix = format!("{}-{}-{}-", a.channel, a.platform, a.board);
    let label = format!("{prefix}{}", hit.version);
    let seq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let tmp = root.join(format!(".tmp-{label}-{}-{seq}", std::process::id()));
    let final_dir = root.join(&label);
    let mut fetch = vec![
        "fetch".to_string(),
        "--url".to_string(),
        hit.base_url.clone(),
        "--platform".to_string(),
        a.platform.clone(),
        "--board".to_string(),
        a.board.clone(),
        "--version".to_string(),
        hit.version.clone(),
        "--current-version".to_string(),
        a.current.clone(),
        "--out-dir".to_string(),
        tmp.to_string_lossy().into_owned(),
    ];
    for (flag, val) in [("--pub", &a.pubkey), ("--pub-dir", &a.pub_dir)] {
        if let Some(v) = val {
            fetch.push(flag.to_string());
            fetch.push(v.to_string_lossy().into_owned());
        }
    }
    Rr3StagePlan {
        hit,
        root,
        label,
        prefix,
        tmp,
        final_dir,
        fetch,
        channel: a.channel,
        platform: a.platform,
        board: a.board,
    }
}

fn rr3_stage_clean(root: &Path, prefix: &str, keep: &str) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok().map(|n| (n, e.path())))
        .filter(|(n, _)| n.starts_with(prefix) & (n != keep))
        .for_each(|(_, p)| {
            let _ = std::fs::remove_dir_all(p);
        });
}

fn rr3_stage_commit(p: &Rr3StagePlan) -> Result<(), (String, ExitCode)> {
    if let Ok(md) = std::fs::symlink_metadata(&p.final_dir) {
        if !md.file_type().is_dir() {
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

struct Rr3StageTmp(PathBuf);

impl Drop for Rr3StageTmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn rr3_stage_prep(
    args: &[String],
) -> Result<(Rr3CheckArgs, Rr3IndexHit, PathBuf), (String, ExitCode)> {
    rr3_pairs_check(args, &RR3_STAGE_FLAGS, "stage-update")?;
    let a = update_index_cmd::rr3_args_online(args)?;
    let hit = update_index_cmd::rr3_query_hit(args)?;
    if hit.action != "update-available" {
        return Err(rr3_fail(format!(
            "索引判定 action={} latest={} reason={}（不执行暂存）",
            hit.action, hit.version, hit.reason
        )));
    }
    let root = rr3_stage_root(args)?;
    Ok((a, hit, root))
}

fn rr3_stage_ready(p: &Rr3StagePlan) -> bool {
    let (img, man, sig) = fetch_cmd::rr3_file_names(&p.platform, &p.hit.version);
    [img, man, sig]
        .iter()
        .all(|name| p.final_dir.join(name).is_file())
}

/// 下载并原子暂存；任一步失败由析构守卫清理独占临时目录，不触碰既有暂存。
pub(crate) fn rr3_cmd_stage(args: &[String]) -> Result<String, (String, ExitCode)> {
    let (a, hit, root) = rr3_stage_prep(args)?;
    let p = rr3_stage_join(root, hit, a);
    if rr3_stage_ready(&p) {
        rr3_stage_clean(&p.root, &p.prefix, &p.label);
        return Ok(format!(
            "暂存已就绪（幂等跳过下载）：version={} platform={} board={} channel={}",
            p.hit.version, p.platform, p.board, p.channel
        ));
    }
    let _tmp = Rr3StageTmp(p.tmp.clone());
    fetch_cmd::rr3_cmd_fetch(&p.fetch)?;
    let (img_name, _, _) = fetch_cmd::rr3_file_names(&p.platform, &p.hit.version);
    let img = p.tmp.join(img_name);
    let bytes = std::fs::metadata(&img)
        .map(|m| m.len())
        .map_err(|e| rr3_fail(format!("暂存件复核失败 {}：{e}", img.display())))?;
    rr3_stage_commit(&p)?;
    Ok(format!(
        "下载暂存完成：version={} platform={} board={} bytes={bytes} channel={}（未切槽/未重启）",
        p.hit.version, p.platform, p.board, p.channel
    ))
}

#[cfg(test)]
mod tests;

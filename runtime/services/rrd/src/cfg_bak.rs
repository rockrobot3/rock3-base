// SPDX-License-Identifier: Apache-2.0
//! 配置与轴标定备份/恢复（S40-4）：装配单 + 轴档案目录成束，manifest.json 记 sha256。
//!
//! 备份只收显式给定的装配单与轴档案目录（不扫全盘）；恢复先全量校验 manifest 与每件
//! sha256，全部通过后才逐件原子写回（tmp→fsync→rename），任何一件不符即拒且零改动。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::contracts::sha256::rr3_sha256_hex;
use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3BakMode {
    Backup,
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3BakArgs {
    pub mode: Rr3BakMode,
    pub profile: PathBuf,
    pub axis_dir: PathBuf,
    pub bundle: PathBuf,
}

const USAGE: &str = "用法: cfg_backup <backup|restore> --profile <装配单.toml> --axis-dir <轴档案目录> --bundle <备份目录>\n说明: 备份/恢复装配单与轴标定档案；manifest.json schema v1 记 sha256，恢复先全量校验后逐件原子写回。";

fn rr3_bak_flag(raw: &str) -> Result<u8, String> {
    let flags = ["backup", "restore", "--profile", "--axis-dir", "--bundle"];
    let Some(i) = flags.iter().position(|f| *f == raw) else {
        return Err(format!("未知参数 {raw}\n{USAGE}"));
    };
    Ok(i as u8)
}

fn rr3_bak_val(args: &[String], i: usize) -> Result<PathBuf, String> {
    let Some(raw) = args.get(i + 1).filter(|v| !v.starts_with('-')) else {
        return Err(format!("缺参数或开关疑似\n{USAGE}"));
    };
    Ok(PathBuf::from(raw))
}

pub fn rr3_bak_parse(args: &[String]) -> Result<Rr3BakArgs, String> {
    let mut mode = None;
    let mut paths: [Option<PathBuf>; 3] = [None, None, None];
    let mut i = 0;
    while i < args.len() {
        let code = rr3_bak_flag(&args[i])?;
        if code < 2 {
            mode = Some([Rr3BakMode::Backup, Rr3BakMode::Restore][code as usize]);
            i += 1;
        } else {
            paths[(code - 2) as usize] = Some(rr3_bak_val(args, i)?);
            i += 2;
        }
    }
    let (Some(mode), [Some(profile), Some(axis_dir), Some(bundle)]) = (mode, paths) else {
        return Err(format!("缺少模式或路径参数\n{USAGE}"));
    };
    Ok(Rr3BakArgs {
        mode,
        profile,
        axis_dir,
        bundle,
    })
}

fn rr3_bak_read(path: &Path) -> Result<String, String> {
    rr3_text_read(path, RR3_TEXT_FILE_MAX).map_err(|e| format!("读 {} 失败: {e}", path.display()))
}

fn rr3_bak_sha(text: &str) -> String {
    rr3_sha256_hex(text.as_bytes())
}

fn rr3_bak_join(base: &Path, name: &str) -> PathBuf {
    base.join(name)
}

fn rr3_bak_bundle_join(a: &Rr3BakArgs, name: &str) -> PathBuf {
    rr3_bak_join(&a.bundle, name)
}

fn rr3_bak_axis_join(a: &Rr3BakArgs, name: &str) -> PathBuf {
    rr3_bak_join(&a.axis_dir, name)
}

fn rr3_bak_reply(mode: &str, sha: &str, axes: usize) -> Value {
    json!({ "ok": true, "mode": mode, "profile_sha256": sha, "axes": axes })
}

#[cfg(unix)]
fn rr3_bak_write(path: &Path, body: &str) -> Result<(), String> {
    path.parent().map_or(Ok(()), |d| {
        std::fs::create_dir_all(d).map_err(|e| format!("建目录失败: {e}"))
    })?;
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    rr_ipc::persist::rr3_atomic_store(path, &PathBuf::from(tmp), body.as_bytes())
        .map_err(|e| format!("写 {} 失败: {e}", path.display()))
}

#[cfg(not(unix))]
fn rr3_bak_write(_path: &Path, _body: &str) -> Result<(), String> {
    Err("配置备份写回仅 unix 在册（rr3_atomic_store cfg 门）".into())
}

fn rr3_bak_name_ok(name: &str) -> bool {
    name.ends_with(".toml") && !name.is_empty() && !name.contains(['/', '\\'])
}

fn rr3_bak_manifest(profile_sha: &str, axes: &[(String, String)]) -> String {
    let rows: Vec<Value> = axes
        .iter()
        .map(|(n, h)| json!({ "name": n, "sha256": h }))
        .collect();
    json!({ "schema_version": 1, "profile_sha256": profile_sha, "axes": rows }).to_string()
}

fn rr3_bak_man_parse(text: &str) -> Result<(String, Vec<(String, String)>), String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("manifest.json 解析失败: {e}"))?;
    if v["schema_version"].as_u64() != Some(1) {
        return Err("manifest.json schema_version 必须为 1".into());
    }
    let (Some(sha), Some(rows)) = (v["profile_sha256"].as_str(), v["axes"].as_array()) else {
        return Err("manifest.json 缺 profile_sha256 或 axes".into());
    };
    let axes = rows
        .iter()
        .map(|row| {
            let name = row["name"]
                .as_str()
                .filter(|n| rr3_bak_name_ok(n))
                .ok_or("manifest 轴名非法")?;
            let sha = row["sha256"].as_str().ok_or("manifest 轴 sha256 缺失")?;
            Ok((name.to_string(), sha.to_string()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((sha.to_string(), axes))
}

fn rr3_bak_axis_names(dir: &Path) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map_err(|e| format!("读目录 {} 失败: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| rr3_bak_name_ok(n))
        .collect();
    names.sort();
    Ok(names)
}

pub fn rr3_bak_backup(a: &Rr3BakArgs) -> Result<Value, String> {
    let ptext = rr3_bak_read(&a.profile)?;
    let names = rr3_bak_axis_names(&a.axis_dir)?;
    let axes = names
        .iter()
        .map(|name| {
            let text = rr3_bak_read(&rr3_bak_axis_join(a, name))?;
            rr3_bak_write(&rr3_bak_bundle_join(a, &format!("axis/{name}")), &text)?;
            Ok((name.clone(), rr3_bak_sha(&text)))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let psha = rr3_bak_sha(&ptext);
    let man = rr3_bak_manifest(&psha, &axes);
    [
        (rr3_bak_bundle_join(a, "profile.toml"), ptext),
        (rr3_bak_bundle_join(a, "manifest.json"), man),
    ]
    .iter()
    .try_for_each(|(p, t)| rr3_bak_write(p, t))?;
    Ok(
        json!({ "ok": true, "mode": "backup", "profile_sha256": psha, "axes": names.len(), "bundle": a.bundle.display().to_string() }),
    )
}

fn rr3_bak_load_axes(
    bundle: &Path,
    axes: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    axes.iter()
        .map(|(name, sha)| {
            let text = rr3_bak_read(&rr3_bak_join(&rr3_bak_join(bundle, "axis"), name))?;
            if rr3_bak_sha(&text) != *sha {
                return Err(format!("备份轴档案 {name} sha256 不符"));
            }
            Ok((name.clone(), text))
        })
        .collect()
}

pub fn rr3_bak_restore(a: &Rr3BakArgs) -> Result<Value, String> {
    let man = rr3_bak_read(&a.bundle.join("manifest.json"))?;
    let (psha, axes) = rr3_bak_man_parse(&man)?;
    let ptext = rr3_bak_read(&rr3_bak_bundle_join(a, "profile.toml"))?;
    if rr3_bak_sha(&ptext) != psha {
        return Err("备份 profile.toml sha256 不符".into());
    }
    let loaded = rr3_bak_load_axes(&a.bundle, &axes)?;
    let mut writes = vec![(a.profile.clone(), ptext)];
    writes.extend(
        loaded
            .iter()
            .map(|(n, t)| (rr3_bak_axis_join(a, n), t.clone())),
    );
    writes.iter().try_for_each(|(p, t)| rr3_bak_write(p, t))?;
    Ok(rr3_bak_reply("restore", &psha, loaded.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[String]) -> Result<Value, String> {
        let a = rr3_bak_parse(args)?;
        match a.mode {
            Rr3BakMode::Backup => rr3_bak_backup(&a),
            Rr3BakMode::Restore => rr3_bak_restore(&a),
        }
    }

    fn args(mode: &str, root: &Path) -> Vec<String> {
        vec![
            mode.into(),
            "--profile".into(),
            root.join("profile.toml").display().to_string(),
            "--axis-dir".into(),
            root.join("axis").display().to_string(),
            "--bundle".into(),
            root.join("bundle").display().to_string(),
        ]
    }

    #[test]
    fn backup_restore_roundtrip() {
        let root = std::env::temp_dir().join(format!("rr3-cfgbak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("axis")).unwrap();
        std::fs::write(root.join("profile.toml"), "v = 1\n").unwrap();
        std::fs::write(root.join("axis/m1-servo.toml"), "center = 90\n").unwrap();
        let b = run(&args("backup", &root)).unwrap();
        assert_eq!(b["axes"], 1);
        std::fs::write(root.join("profile.toml"), "v = 2\n").unwrap();
        std::fs::write(root.join("axis/m1-servo.toml"), "center = 45\n").unwrap();
        let r = run(&args("restore", &root)).unwrap();
        assert_eq!(r["axes"], 1);
        assert_eq!(
            std::fs::read_to_string(root.join("profile.toml")).unwrap(),
            "v = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("axis/m1-servo.toml")).unwrap(),
            "center = 90\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_tamper_fail_closed() {
        let root = std::env::temp_dir().join(format!("rr3-cfgbak-t-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("axis")).unwrap();
        std::fs::write(root.join("profile.toml"), "v = 1\n").unwrap();
        std::fs::write(root.join("axis/m1-servo.toml"), "center = 90\n").unwrap();
        run(&args("backup", &root)).unwrap();
        std::fs::write(root.join("bundle/axis/m1-servo.toml"), "center = 1\n").unwrap();
        std::fs::write(root.join("profile.toml"), "v = 9\n").unwrap();
        let e = run(&args("restore", &root)).unwrap_err();
        assert!(e.contains("sha256 不符"), "{e}");
        assert_eq!(
            std::fs::read_to_string(root.join("profile.toml")).unwrap(),
            "v = 9\n",
            "校验失败不得半写"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_rejects_bad_args() {
        assert!(rr3_bak_parse(&["backup".into()]).is_err());
        assert!(rr3_bak_parse(&["backup".into(), "--profile".into(), "-x".into()]).is_err());
    }
}

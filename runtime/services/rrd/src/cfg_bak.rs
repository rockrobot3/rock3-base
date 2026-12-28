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

fn rr3_bak_chk(dir: &Path) -> Result<(), String> {
    let md = std::fs::symlink_metadata(dir);
    if md
        .as_ref()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let ft = md
        .map_err(|e| format!("目录 {} 不可访问: {e}", dir.display()))?
        .file_type();
    if ft.is_symlink() {
        return Err(format!("目录 {} 是符号链接（拒绝跟随）", dir.display()));
    }
    ft.is_dir()
        .then_some(())
        .ok_or_else(|| format!("路径 {} 不是目录", dir.display()))
}

#[cfg(unix)]
fn rr3_bak_write(path: &Path, body: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        rr3_bak_chk(d)?;
        std::fs::create_dir_all(d).map_err(|e| format!("建目录 {} 失败: {e}", d.display()))?;
    }
    let tmp = rr_ipc::persist::rr3_tmp_of(path, "tmp");
    rr_ipc::persist::rr3_atomic_store(path, &tmp, body.as_bytes())
        .map_err(|e| format!("写 {} 失败: {e}", path.display()))
}

#[cfg(not(unix))]
fn rr3_bak_write(_path: &Path, _body: &str) -> Result<(), String> {
    Err("配置备份写回仅 unix 在册（rr3_atomic_store cfg 门）".into())
}

fn rr3_bak_name_ok(name: &str) -> bool {
    name.ends_with(".toml") & !name.is_empty() & !name.contains(['/', '\\'])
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
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读目录 {} 失败: {e}", dir.display()))?;
    let mut names: Vec<String> = Vec::new();
    for entry in rd {
        let Ok(ent) = entry else {
            let why = entry.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(format!(
                "读目录 {} 条目失败（枚举中断，拒半量备份）: {why}",
                dir.display()
            ));
        };
        let Ok(name) = ent.file_name().into_string() else {
            continue;
        };
        if !rr3_bak_name_ok(&name) {
            continue;
        }
        let meta = ent.file_type();
        let Ok(ft) = meta else {
            let why = meta.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(format!("读轴档案 {} 类型失败: {why}", ent.path().display()));
        };
        if ft.is_symlink() {
            return Err(format!(
                "轴档案 {} 是符号链接（拒绝跟随）",
                ent.path().display()
            ));
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

fn rr3_bak_one(a: &Rr3BakArgs, name: &str) -> Result<(String, String), String> {
    let text = rr3_bak_read(&rr3_bak_axis_join(a, name))?;
    rr3_bak_write(&rr3_bak_bundle_join(a, &format!("axis/{name}")), &text)?;
    Ok((name.to_string(), rr3_bak_sha(&text)))
}

pub fn rr3_bak_backup(a: &Rr3BakArgs) -> Result<Value, String> {
    let ptext = rr3_bak_read(&a.profile)?;
    let names = rr3_bak_axis_names(&a.axis_dir)?;
    let axes = names
        .iter()
        .map(|name| rr3_bak_one(a, name))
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

fn rr3_bak_man_load(bundle: &Path) -> Result<(String, Vec<(String, String)>), String> {
    rr3_bak_chk(bundle)?;
    let text = rr3_bak_read(&bundle.join("manifest.json"))?;
    rr3_bak_man_parse(&text)
}

pub fn rr3_bak_restore(a: &Rr3BakArgs) -> Result<Value, String> {
    let (psha, axes) = rr3_bak_man_load(&a.bundle)?;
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    /// 轴档案目录不可读须点名拒备份（不得当空目录产出“漏件”备份）。
    #[cfg(unix)]
    #[test]
    fn bak_dir_err_rej() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("rr3-cfgbak-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("axis")).unwrap();
        std::fs::write(root.join("profile.toml"), "v = 1\n").unwrap();
        std::fs::write(root.join("axis/m1-servo.toml"), "center = 90\n").unwrap();
        let axis = root.join("axis");
        std::fs::set_permissions(&axis, std::fs::Permissions::from_mode(0o300)).unwrap();
        let e = run(&args("backup", &root)).unwrap_err();
        std::fs::set_permissions(&axis, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(e.contains("读目录") && e.contains("失败"), "{e}");
        let man = root.join("bundle/manifest.json");
        assert!(!man.exists(), "拒备份不得落半量清单");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn backup_axis_symlink_rej() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("rr3-cfgbak-l-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("axis")).unwrap();
        std::fs::write(root.join("profile.toml"), "v = 1\n").unwrap();
        std::fs::write(root.join("secret.toml"), "token = 1\n").unwrap();
        symlink(root.join("secret.toml"), root.join("axis/m1-servo.toml")).unwrap();
        let e = run(&args("backup", &root)).unwrap_err();
        assert!(e.contains("符号链接"), "{e}");
        assert!(!root.join("bundle/axis/m1-servo.toml").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn write_dir_symlink_rej() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("rr3-cfgbak-d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("axis")).unwrap();
        std::fs::create_dir_all(root.join("bundle")).unwrap();
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        std::fs::write(root.join("profile.toml"), "v = 1\n").unwrap();
        std::fs::write(root.join("axis/m1-servo.toml"), "center = 90\n").unwrap();
        symlink(root.join("elsewhere"), root.join("bundle/axis")).unwrap();
        let e = run(&args("backup", &root)).unwrap_err();
        assert!(e.contains("符号链接"), "{e}");
        assert!(!root.join("elsewhere/m1-servo.toml").exists());
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("manifest.json"), "{}").unwrap();
        std::fs::remove_dir_all(root.join("bundle")).unwrap();
        symlink(&real, root.join("bundle")).unwrap();
        let e = run(&args("restore", &root)).unwrap_err();
        assert!(e.contains("符号链接"), "{e}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

// SPDX-License-Identifier: Apache-2.0
//! persist 单测：原子写/独占建/两段式换位/权限与符号链接形制门（自 `persist.rs` 拆出）。

use super::*;

/// 固定 `.tmp` 被目录占据时配置换写不得卡死（S49-428）。
#[test]
fn cfg_swap_tmp_collision() {
    let dir = std::env::temp_dir().join(format!("rr3-swap-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, "v=1\n").unwrap();
    std::fs::create_dir(dir.join("config.toml.tmp")).unwrap();
    rr3_cfg_swap(&path, "v=1\n", "v=2\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "v=2\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
        "v=1\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cfg_swap_keeps_bak() {
    let dir = std::env::temp_dir().join(format!("rr3-swap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, "v=1\n").unwrap();
    rr3_cfg_swap(&path, "v=1\n", "v=2\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "v=2\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
        "v=1\n"
    );
    rr3_cfg_swap(&path, "v=2\n", "v=2\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
        "v=1\n",
        "no-op 不得改写备份"
    );
    assert!(!dir.join("config.toml.tmp").exists());
    let missing = dir.join("no-such").join("c.toml");
    assert!(rr3_cfg_swap(&missing, "a", "b").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn store_cleans_tmp_ok() {
    let dir = std::env::temp_dir().join(format!("rr3-persist-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("t.json");
    let tmp = dir.join("t.json.tmp");
    rr3_atomic_store(&path, &tmp, b"{\"v\":1}").unwrap();
    // rename 成功 = tmp 不残留
    assert!(!tmp.exists());
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"v\":1}");
    // 覆盖写：目标先旧后新，无半截态可观察
    rr3_atomic_store(&path, &tmp, b"{\"v\":2}").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"v\":2}");
    assert!(!tmp.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目录 fsync 机制：真实目录可刷，缺目录回错误（策略由调用方选）。
#[cfg(unix)]
#[test]
fn sync_dir_miss_parent() {
    let dir = std::env::temp_dir().join(format!("rr3-persist-sync-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let f = dir.join("x.json");
    rr3_sync_dir(&f).expect("父目录存在应可 fsync");
    let missing = dir.join("no-such-sub").join("y.json");
    assert!(rr3_sync_dir(&missing).is_err(), "缺父目录必须回错误");
    let _ = std::fs::remove_dir_all(&dir);
}

/// tmp 位预置符号链接不许写穿：清残留后独占建新档，受害文件原封——root 侧
/// 写口不得因同机可写目录里的链接变成任意文件截断器。
#[cfg(unix)]
#[test]
fn store_not_symlink() {
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("rr3-persist-link-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    let path = dir.join("t.json");
    let tmp = dir.join("t.json.tmp");
    symlink(&victim, &tmp).unwrap();
    rr3_atomic_store(&path, &tmp, b"{\"v\":1}").expect("独占建应换掉链接而不是写穿");
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "untouched",
        "链接目标不许被写"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"v\":1}");
    assert!(!tmp.exists(), "rename 后 tmp 不残留");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 两段式收口：候选档是符号链接时拒换位（不把链接换成正档、不写穿目标）。
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn commit_rejects_link_tmp() {
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("rr3-commit-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "keep").unwrap();
    let dst = dir.join("dst.toml");
    let tmp = dir.join("cand.tmp");
    symlink(&victim, &tmp).unwrap();
    let e = rr3_commit_staged(&dst, &tmp).expect_err("符号链接候选必须拒换位");
    assert!(
        e.contains("形制不合法") || e.contains("不是普通文件"),
        "{e}"
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    assert!(!dst.exists(), "不得把链接换位成正档");
    assert!(!tmp.exists(), "坏候选须清掉");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 两段式候选落盘：独占建 + 定权（0600），残留链接同样被换掉不写穿。
#[cfg(unix)]
#[test]
fn stage_restricted() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = std::env::temp_dir().join(format!("rr3-persist-stage-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    let link = dir.join("candidate.toml");
    symlink(&victim, &link).unwrap();
    rr3_stage_excl(&link, b"body", 0o600).expect("独占建必成");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "body");
    let mode = std::fs::metadata(&link).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "候选档只许属主读写");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 流式候选：大件逐块写 + fsync；预置链接同样被换掉不写穿；回调失败清 tmp。
#[cfg(unix)]
#[test]
fn stage_stream_excl() {
    use std::os::unix::fs::symlink;
    use std::vec;
    let dir = std::env::temp_dir().join(format!("rr3-persist-stream-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let victim = dir.join("victim.bin");
    std::fs::write(&victim, "untouched").unwrap();
    let tmp = dir.join("candidate.img");
    symlink(&victim, &tmp).unwrap();
    rr3_stage_stream(&tmp, 0o644, |out| {
        std::io::copy(&mut std::io::Cursor::new(vec![b'x'; 8192]), out).map(|_| ())
    })
    .expect("独占建应换掉链接而不是写穿");
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "untouched",
        "链接目标不许被写"
    );
    assert_eq!(std::fs::read(&tmp).unwrap().len(), 8192);
    let tmp2 = dir.join("candidate2.img");
    let e = rr3_stage_stream(&tmp2, 0o644, |_| Err(std::io::Error::other("boom")))
        .expect_err("写失败必须回错");
    assert!(e.contains("boom"), "{e}");
    assert!(!tmp2.exists(), "失败清 tmp");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 两段式候选换位：候选档独占建后直接换正档（不重写全量），候选不残留；
/// 候选缺位即回错且不动正档（预核对象消失不得静默成功）。
#[test]
fn commit_staged_swap() {
    let dir = std::env::temp_dir().join(format!("rr3-persist-staged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("profile.toml");
    std::fs::write(&path, "old\n").unwrap();
    let tmp = dir.join("profile.tmp-write.toml");
    rr3_stage_excl(&tmp, b"new\n", 0o644).unwrap();
    rr3_commit_staged(&path, &tmp).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
    assert!(!tmp.exists(), "换位后候选档不残留");
    let missing = dir.join("no-such.tmp");
    let e = rr3_commit_staged(&path, &missing).expect_err("候选缺位必须回错");
    assert!(e.contains("fsync"), "{e}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "new\n",
        "失败不得动正档"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 显式权限版：目标文件（rename 自 tmp）落在 0600——敏感面的写窗口与崩溃
/// 残留都不给同机他用户读的机会（umask 只会收紧不会放宽）。
#[cfg(unix)]
#[test]
fn perm_lands_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("rr3-persist-perm-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("s.json");
    let tmp = dir.join("s.json.tmp");
    rr3_store_perm(&path, &tmp, b"{\"k\":\"v\"}", 0o600).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "敏感落盘须 0600");
    assert!(!tmp.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

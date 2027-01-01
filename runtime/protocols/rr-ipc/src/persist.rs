// SPDX-License-Identifier: Apache-2.0
//! 本地落盘原子序（全仓唯一实现）：断电后目标文件要么旧全量、要么新全量。
//!
//! 写序：tmp 写全量 → `sync_all()` → 同目录 `rename` → 父目录 fsync（尽力而为）→
//! 失败清 tmp。目录 fsync 必需：只 fsync 文件不 fsync 目录，rename 可能掉电回旧态。
//! tmp 建时即定权（[`rr3_store_perm`]，敏感面 0600）且先清残留再 `create_new`
//! （[`rr3_stage_excl`]）——晚 chmod 会留同机他人读窗口，`create+truncate` 会跟
//! 预置符号链接写穿。
//!
//! 住 rr-ipc 的理由：轴档案、域阈值、`armed`、凭据的落盘复用这一份（第二条写路径
//! 即红）；rrd 与 rr3-interact 分属独立 workspace，rr-ipc 是双方最低公共依赖层。
//! 调用方（改动须同批过本注释）：rrd 计数账/轴档案/域写口候选换位、brain 模型行、
//! interact 凭据（0600）、ota-ctl 写件。

// no_std crate 的 std 显式恢复（与 evidence.rs 同径）：本模块是 std::fs 文件面，
// 与 evidence 同门编译（linux/macos/windows；权限位在非 unix 忽略）。
use std::format;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::string::String;

/// 原子写序：tmp 写全量 → fsync → rename（同目录原子覆盖）。任何一步失败都
/// 把错误交回调用方（daemon/conn 落日志点名，secrets 折 502 应答），不 panic
/// 不重试——重试在窗口判据再次成立时自然发生（R26 合并写）。
pub fn rr3_atomic_store(path: &Path, tmp: &Path, body: &[u8]) -> Result<(), String> {
    rr3_store_perm(path, tmp, body, 0o644)
}

/// 独占建 tmp（机制单点）：先清上次崩溃残留，再 `create_new` 建——清与建之间
/// 被换成符号链接时建直接失败（`AlreadyExists`），绝不跟链写穿。建时即定权
/// （unix `mode`；非 unix 忽略），避免"建后 chmod"的读窗口。
fn rr3_tmp_open(tmp: &Path, mode: u32) -> std::io::Result<File> {
    let _ = std::fs::remove_file(tmp);
    #[cfg(not(unix))]
    let _ = mode;
    let mut opt = std::fs::OpenOptions::new();
    opt.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(mode);
    }
    opt.open(tmp)
}

/// 两段式写的候选落盘（独占建 + 写全量，不 fsync 不 rename）：调用方要
/// "先落候选 → 过全判据 → 再原子换"时用（域写口的装载链预核、轴档案候选）。
/// 与 [`rr3_store_perm`] 同一独占建语义，候选档同样不给符号链接写穿面。
pub fn rr3_stage_excl(tmp: &Path, body: &[u8], mode: u32) -> Result<(), String> {
    let mut f = rr3_tmp_open(tmp, mode).map_err(|e| format!("建 {} 失败: {e}", tmp.display()))?;
    if let Err(e) = f.write_all(body) {
        return rr3_tmp_abort(tmp, f, format!("写 {} 失败: {e}", tmp.display()));
    }
    if let Err(e) = f.flush() {
        return rr3_tmp_abort(tmp, f, format!("刷 {} 失败: {e}", tmp.display()));
    }
    Ok(())
}

/// 流式候选落盘（独占建 + 调用方逐块写 + fsync，不 rename）：大件（OTA 镜像
/// 安装）用，避免把整件读进内存；独占建语义与 [`rr3_stage_excl`] 同一份
/// （预置链接被换掉而不写穿）。失败清 tmp、回原始失败点（批836）。
pub fn rr3_stage_stream(
    tmp: &Path,
    mode: u32,
    fill: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> Result<(), String> {
    let mut f = rr3_tmp_open(tmp, mode).map_err(|e| format!("建 {} 失败: {e}", tmp.display()))?;
    if let Err(e) = fill(&mut f) {
        return rr3_tmp_abort(tmp, f, format!("写 {} 失败: {e}", tmp.display()));
    }
    if let Err(e) = f.sync_all() {
        return rr3_tmp_abort(tmp, f, format!("fsync {} 失败: {e}", tmp.display()));
    }
    Ok(())
}

/// 已落候选档的原子换位（两段式写的收口）：候选档先过形制门 + fsync（[`rr3_stage_excl`]
/// 不带 fsync），再同目录 rename 覆盖目标，父目录 fsync（尽力而为）。供"先落
/// 候选 → 过全判据预核 → 再换正档"的写口用：预核过的候选不再经 [`rr3_store_perm`]
/// 删掉重写（那会白写全量 + 白 fsync，且换掉刚预核的对象）。失败清 tmp。
pub fn rr3_commit_staged(path: &Path, tmp: &Path) -> Result<(), String> {
    if let Err(e) = rr3_stage_sync(tmp) {
        return rr3_tmp_gone(tmp, e);
    }
    if let Err(e) = std::fs::rename(tmp, path) {
        return rr3_tmp_gone(
            tmp,
            format!("rename {} → {} 失败: {e}", tmp.display(), path.display()),
        );
    }
    let _ = rr3_sync_dir(path);
    Ok(())
}

/// 候选档换位前形制门 + fsync：Linux/macOS 侧 `O_NOFOLLOW|O_NONBLOCK` 单次 open
/// 并以同句柄 fstat 判普通文件（符号链接/非普通文件拒换位，不把链接换成正档），
/// 其余平台仅留同句柄 fstat 形制门；形制与落盘校验共用一 fd。
fn rr3_stage_sync(tmp: &Path) -> Result<(), String> {
    let mut opt = std::fs::OpenOptions::new();
    opt.write(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(crate::read::fl::NOFOLLOW | crate::read::fl::NONBLOCK);
    }
    let f = opt.open(tmp).map_err(|e| {
        format!(
            "候选档 {} 不可开或形制不合法（fsync 前形制门）: {e}",
            tmp.display()
        )
    })?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!("候选档 {} 不是普通文件（拒绝换位）", tmp.display()));
    }
    f.sync_all()
        .map_err(|e| format!("fsync {} 失败: {e}", tmp.display()))
}

/// 失败清 tmp（换位失败不留候选档）。
fn rr3_tmp_gone(tmp: &Path, msg: String) -> Result<(), String> {
    let _ = std::fs::remove_file(tmp);
    Err(msg)
}

/// 失败清 tmp（半截候选/半截新档不留）：先关句柄再删（Windows 打开中删不掉），
/// 删除本身尽力——下次独占建会再清；错误仍回原始失败点，删除失败不冒充主因。
fn rr3_tmp_abort(tmp: &Path, f: File, msg: String) -> Result<(), String> {
    drop(f);
    let _ = std::fs::remove_file(tmp);
    Err(msg)
}

/// 原子写序（显式权限版）：tmp **建时即**以 `mode` 落盘（unix；非 unix 忽略
/// `mode`），rename 原子替换后目标继承 tmp 权限——敏感面无须再二次 chmod。
pub fn rr3_store_perm(path: &Path, tmp: &Path, body: &[u8], mode: u32) -> Result<(), String> {
    rr3_store_full(tmp, body, mode)?;
    std::fs::rename(tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        format!("rename {} → {} 失败: {e}", tmp.display(), path.display())
    })?;
    // 目录 fsync（尽力而为）：POSIX 只保证文件 fsync 后内容在掉电后可见，
    // rename 的目录项持久化要父目录 fsync 才成立——不刷则掉电可能静默回旧值
    // （凭据/标定/计数全受影响）。失败不致命（tmpfs 等不支持时 EINVAL）：
    // 文件级保证仍在，比没有强；调用方无需感知。
    let _ = rr3_sync_dir(path);
    Ok(())
}

/// tmp 独占建 → 写全量 → fsync（不 rename：换名归调用方；失败清 tmp）。
fn rr3_store_full(tmp: &Path, body: &[u8], mode: u32) -> Result<(), String> {
    let mut f = rr3_tmp_open(tmp, mode).map_err(|e| format!("建 {} 失败: {e}", tmp.display()))?;
    if let Err(e) = f.write_all(body) {
        return rr3_tmp_abort(tmp, f, format!("写 {} 失败: {e}", tmp.display()));
    }
    if let Err(e) = f.sync_all() {
        return rr3_tmp_abort(tmp, f, format!("fsync {} 失败: {e}", tmp.display()));
    }
    Ok(())
}

/// 路径字面追加后缀（`config.toml` → `config.toml.bak`；不用 with_extension）。
fn rr3_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// 临时名唯一后缀（S49-428）：固定 `.tmp` 被并发换写共用中间态（后建者截断/
/// 删前者，rename 把半截文本提成正式配置），残留目录/异形件也会卡死换写。
fn rr3_tmp_suffix(path: &Path, tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    rr3_suffix(path, &format!(".{tag}.{}.{n}", std::process::id()))
}

/// 同目录唯一临时名（S49-455）：无进程锁的换写调用方（如面板令牌轮换）用，
/// 防固定 `.tmp` 残留/并发互删卡死。
pub fn rr3_tmp_of(path: &Path, tag: &str) -> PathBuf {
    rr3_tmp_suffix(path, tag)
}

/// 配置安全换写（S40-3g 通用入口）：旧新相同即 no-op（不动文件、不产 `.bak`）；
/// 否则先原子写 `.bak` 旧全量，再原子换新，最后回读核对——回读不符或失败立即
/// 原子恢复旧档并点名，不留半态。CAS 由调用方按各自键语义先核。
pub fn rr3_cfg_swap(path: &Path, old_text: &str, new_text: &str) -> Result<(), String> {
    if old_text == new_text {
        return Ok(());
    }
    let bak = rr3_suffix(path, ".bak");
    rr3_atomic_store(&bak, &rr3_tmp_suffix(path, "bak.tmp"), old_text.as_bytes())
        .map_err(|e| format!("写备份 {} 失败: {e}", bak.display()))?;
    rr3_atomic_store(path, &rr3_tmp_suffix(path, "tmp"), new_text.as_bytes())?;
    let read = crate::read::rr3_text_read(path, crate::read::RR3_TEXT_FILE_MAX);
    let t = match read {
        Ok(t) => t,
        Err(e) => return rr3_swap_fail(path, old_text, &format!("回读失败: {e}")),
    };
    if t != new_text {
        return rr3_swap_fail(path, old_text, "回读内容不符");
    }
    Ok(())
}

/// 换写回读失败面：原子恢复旧全量并带因点名（恢复本身失败也如实转达）。
fn rr3_swap_fail(path: &Path, old_text: &str, reason: &str) -> Result<(), String> {
    rr3_atomic_store(path, &rr3_tmp_suffix(path, "tmp"), old_text.as_bytes())
        .map_err(|e| format!("{reason}，且恢复旧档失败: {e}"))?;
    Err(format!("{reason}，已原子恢复旧档"))
}

/// 父目录 fsync（机制）：rename 的目录项要在掉电后仍然成立，必须刷父目录。
///
/// 错误交回调用方——**策略分属两侧**：通用落盘（[`rr3_store_perm`]）忽略它
/// （tmpfs 等不支持时 EINVAL 不该让写失败），OTA staging 等必须确认目录项
/// 落盘的场景可以据此 fail-closed。永远不 panic、不重试。
pub fn rr3_sync_dir(path: &Path) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests;

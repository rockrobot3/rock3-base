// SPDX-License-Identifier: Apache-2.0
//! env 写锁子模块（M6 批719 审计收口）：fw_env.config 旁 `.lock` 文件
//! 跨进程非阻塞排他（flock LOCK_EX|LOCK_NB），被占即 fail-closed 点名。

use std::path::{Path, PathBuf};

/// 跨进程 env 写锁：持有期间串行化读-改-写（Drop 解锁并关闭句柄）。
pub struct Rr3EnvLock {
    file: std::fs::File,
}

impl Drop for Rr3EnvLock {
    fn drop(&mut self) {
        let _ = rr3_lock_op(&self.file, RR3_LOCK_UN);
    }
}

/// flock(2) 排他/解锁操作码（sys/file.h，macOS 与 Linux 同值）。
const RR3_LOCK_EX: i32 = 2;
const RR3_LOCK_NB: i32 = 4;
const RR3_LOCK_UN: i32 = 8;

#[cfg(unix)]
fn rr3_lock_op(f: &std::fs::File, op: i32) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: flock 是 POSIX 声明的线程安全系统调用，fd 来自持有的 File 句柄，仅传 op 常量。
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    // SAFETY: fd 有效（File 持有中），op 只取 LOCK_EX|LOCK_NB / LOCK_UN 组合。
    let rc = unsafe { flock(f.as_raw_fd(), op) };
    if rc == 0 {
        return Ok(());
    }
    Err(std::io::Error::last_os_error())
}

#[cfg(not(unix))]
fn rr3_lock_op(_f: &std::fs::File, _op: i32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "env 写锁仅 unix 支持",
    ))
}

/// 锁文件路径：fw_env.config 同目录旁挂 `.lock`（与配置同生命周期，人工可见）。
fn rr3_lock_path(cfg: &Path) -> PathBuf {
    let mut s = cfg.as_os_str().to_os_string();
    s.push(".lock");
    PathBuf::from(s)
}

/// 锁文件形制门：已存在须普通文件且非符号链接（不跟链把锁写穿、不碰 FIFO 阻塞取锁）。
fn rr3_lock_chk(path: &Path) -> Result<(), String> {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let ft = md.file_type();
    if ft.is_symlink() {
        return Err(format!("env 锁 {} 是符号链接（拒绝跟随）", path.display()));
    }
    ft.is_file().then_some(()).ok_or_else(|| {
        format!(
            "env 锁路径 {} 不是普通文件（拒绝打开，防 FIFO/设备阻塞）",
            path.display()
        )
    })
}

/// 建/开锁文件（0600，仅属主可读写）。
fn rr3_lock_open(path: &Path) -> Result<std::fs::File, String> {
    rr3_lock_chk(path)?;
    let mut opt = std::fs::OpenOptions::new();
    opt.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600);
    }
    opt.open(path)
        .map_err(|e| format!("打开 env 锁 {} 失败：{e}", path.display()))
}

/// 取 env 写锁：非阻塞排他；被另一进程占用立即失败并点名锁文件。
pub fn rr3_env_lock(cfg: &Path) -> Result<Rr3EnvLock, String> {
    let path = rr3_lock_path(cfg);
    let file = rr3_lock_open(&path)?;
    rr3_lock_op(&file, RR3_LOCK_EX | RR3_LOCK_NB).map_err(|e| {
        format!(
            "env 写锁被占（另一进程正在写回滚链）：{}（{e}）",
            path.display()
        )
    })?;
    Ok(Rr3EnvLock { file })
}

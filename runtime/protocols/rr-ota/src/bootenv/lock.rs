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
    (rc == 0)
        .then_some(())
        .ok_or_else(std::io::Error::last_os_error)
}

#[cfg(not(unix))]
fn rr3_lock_op(_f: &std::fs::File, _op: i32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "env 写锁仅 unix 支持",
    ))
}

/// 建/开锁文件（0600，仅属主可读写）：unix 侧 `O_NOFOLLOW|O_NONBLOCK` 单次
/// open（符号链接 open 即 ELOOP、FIFO 不阻塞），随后用同一句柄 `fstat` 判普通
/// 文件——形制校验与取锁共用同一 fd，无「先 symlink_metadata 再按路径 open」的
/// TOCTOU 窗（条目1108 同族；锁被换链即对任意文件取锁）。
fn rr3_lock_open(path: &Path) -> Result<std::fs::File, String> {
    let mut opt = std::fs::OpenOptions::new();
    opt.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opt.open(path).map_err(|e| {
        format!(
            "打开 env 锁 {} 失败：{e}（不是普通文件或为符号链接均拒，防 FIFO/设备阻塞）",
            path.display()
        )
    })?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!(
            "env 锁路径 {} 不是普通文件（拒绝打开，防 FIFO/设备阻塞）",
            path.display()
        ));
    }
    Ok(file)
}

/// 取同目录 `.lock` 写锁（env / 引导配置共用机制；非阻塞排他，被占即点名）。
fn rr3_lock_of(cfg: &Path, what: &str) -> Result<Rr3EnvLock, String> {
    let mut s = cfg.as_os_str().to_os_string();
    s.push(".lock");
    let path = PathBuf::from(s);
    let file = rr3_lock_open(&path)?;
    rr3_lock_op(&file, RR3_LOCK_EX | RR3_LOCK_NB).map_err(|e| {
        format!(
            "{what}写锁被占（另一进程正在写回滚链）：{}（{e}）",
            path.display()
        )
    })?;
    Ok(Rr3EnvLock { file })
}

/// 取 env 写锁：非阻塞排他；被另一进程占用立即失败并点名锁文件。
pub fn rr3_env_lock(cfg: &Path) -> Result<Rr3EnvLock, String> {
    rr3_lock_of(cfg, "env ")
}

/// 取引导配置写锁（S49-453）：switch/factory 与升级切引导共用，串行化读-改-写。
pub fn rr3_conf_lock(cfg: &Path) -> Result<Rr3EnvLock, String> {
    rr3_lock_of(cfg, "引导配置")
}

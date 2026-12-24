// SPDX-License-Identifier: Apache-2.0
//! per-unit 日志目录：路径派生与权限/属组收紧（unix）。
//!
//! 自 `sink.rs` 按职责抽出（原段落在落盘核心之前）：本文件只算路径、建目录、
//! 收紧 0750 与运维属组；落盘句柄/字节预算/冷却重试住 [`super`]。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// per-unit 日志目录的派生单点：socket 全路径 + `.log` 后缀（批N4 件八定形，批N5
/// 件二笔2 迁本文件供两路共用——supervisor 的 per-unit 文件与 rrd 自身落盘同一
/// 目录）。同机多实例（测试 `/tmp/rr3-m2-*.sock`、产线 `/var/run/rock3-ipc.sock`）
/// 天然按实例隔离，不需要新 CLI 键；只算路径不建目录不打开，副作用留给调用方。
#[cfg(unix)]
pub fn rr3_unit_log_dir(bus_path: &Path) -> PathBuf {
    let mut dir = bus_path.as_os_str().to_os_string();
    dir.push(".log");
    PathBuf::from(dir)
}

/// 建 `<socket>.log` 目录并收紧到 0o750（属主 rwx / 属主组 r-x / other 无份）：
/// 日志面与 rrd socket 的 0o660 组访问模型对齐——同机无组身份的用户不得旁读
/// 运行日志（模块名/错误链/请求 id 都是运维内部面）。位元设置失败不阻断
/// （观测通道故障不放大成可用性故障），留痕后续沿用默认位。
#[cfg(unix)]
pub(crate) fn rr3_log_dir_ensure(bus_path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = rr3_unit_log_dir(bus_path);
    if let Ok(md) = std::fs::symlink_metadata(&dir) {
        if md.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "日志目录 {} 是符号链接（拒绝跟随，防 chmod/落盘越界）",
                    dir.display()
                ),
            ));
        }
        if !md.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("日志路径 {} 不是目录", dir.display()),
            ));
        }
    }
    std::fs::create_dir_all(&dir)?;
    if let Err(e) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)) {
        eprintln!("rrd 日志目录收紧 0750 失败（继续，{}）: {e}", dir.display());
    }
    rr3_log_dir_group(&dir);
    Ok(dir)
}

/// 运维组 gid：首解析一次后进程内复用。`getgrnam` 走静态存储、多线程并发不安全，
/// 故用 OnceLock 定格——首次调用在 daemon 起工作线程前（socket ACL 同段），每次
/// spawn 的 ensure 都吃缓存。组不在位 = `None`（目录保持 root:root，留痕一次）。
#[cfg(unix)]
fn rr3_log_gid() -> Option<libc::gid_t> {
    static GID: OnceLock<Option<libc::gid_t>> = OnceLock::new();
    *GID.get_or_init(|| {
        let c = std::ffi::CString::new(crate::RR3_OPS_GROUP).ok()?;
        // SAFETY：c 活到调用结束；getgrnam 返回值指向静态存储，本处只读 gr_gid，
        // 且 OnceLock 保证全程只执行一次（启动段无并发 getgrnam）。
        let gr = unsafe { libc::getgrnam(c.as_ptr()) };
        if gr.is_null() {
            eprintln!(
                "rrd 日志目录属组 {} 不在位（跳过 chgrp，保持 root:root；组内用户需 sudo 读日志）",
                crate::RR3_OPS_GROUP
            );
            return None;
        }
        // SAFETY：gr 已判非空，只读一个字段。
        Some(unsafe { (*gr).gr_gid })
    })
}

/// 日志文件统一打开口（per-unit 与 rrd 自身落盘共用）：`O_NOFOLLOW|O_NONBLOCK`
/// 单次 open（符号链接 open 即 ELOOP、FIFO 不阻塞），形制校验与写入共用同一
/// fd `fstat` 判普通文件——无「先 symlink_metadata 再按路径 open」的 TOCTOU
/// 窗（条目1105 同族；不跟链写穿、不碰 FIFO/设备），不存在则 create+append 新建。
pub(crate) fn rr3_log_open(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            std::io::Error::new(e.kind(), format!("开日志文件 {} 失败: {e}", path.display()))
        })?;
    let md = f.metadata()?;
    if !md.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("日志路径 {} 不是普通文件", path.display()),
        ));
    }
    Ok(f)
}

/// 日志目录属组对齐运维组（与 socket ACL 同款机制）：失败只留痕，不挡起跑。
#[cfg(unix)]
fn rr3_log_dir_group(dir: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let Some(gid) = rr3_log_gid() else { return };
    let Ok(cpath) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY：cpath 活到调用结束；uid=MAX 按 POSIX 表示"不改属主"，chown 只读路径串。
    let rc = unsafe { libc::chown(cpath.as_ptr(), libc::uid_t::MAX, gid) };
    if rc != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        eprintln!(
            "rrd 日志目录 chgrp 失败（errno {errno}，保持 0750 root:root）: {}",
            dir.display()
        );
    }
}

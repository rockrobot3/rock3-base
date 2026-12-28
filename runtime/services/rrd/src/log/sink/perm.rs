// SPDX-License-Identifier: Apache-2.0
//! per-unit 日志目录：路径派生与权限/属组收紧（unix）。
//!
//! 自 `sink.rs` 按职责抽出（原段落在落盘核心之前）：本文件只算路径、建目录、
//! 收紧 0750 与运维属组；落盘句柄/字节预算/冷却重试住 [`super`]。
//! 目录与文件一律按目录 fd 相对定位（`O_DIRECTORY|O_NOFOLLOW` + `openat`/`renameat`/
//! `File::set_permissions`/`fchown`）：形制检查、权限收紧、打开与轮转共用同一次
//! 路径解析，无「先 symlink_metadata 再按路径 chmod/chown/打开/改名」的 TOCTOU 窗。

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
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

/// 打开日志目录 fd：`O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC` 单次 open（符号链接/非目录
/// 即 ELOOP/ENOTDIR 点名），缺则建目录后重开；0750 与属组收紧作用在同一 fd
/// （fchmod/fchown 不按路径二次解析，目录被换链也不会 chmod/chown 到链接目标）。
#[cfg(unix)]
pub(crate) fn rr3_log_dir_open(bus_path: &Path) -> io::Result<File> {
    let dir = rr3_unit_log_dir(bus_path);
    let f = match rr3_log_dir_raw(&dir) {
        Ok(f) => f,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(rr3_log_dir_err(&dir, e));
            }
            std::fs::create_dir_all(&dir)?;
            rr3_log_dir_raw(&dir).map_err(|e| rr3_log_dir_err(&dir, e))?
        }
    };
    rr3_log_dir_tight(&f, &dir);
    Ok(f)
}

/// 建 `<socket>.log` 目录并收紧到 0o750（属主 rwx / 属主组 r-x / other 无份）：
/// 日志面与 rrd socket 的 0o660 组访问模型对齐——同机无组身份的用户不得旁读
/// 运行日志（模块名/错误链/请求 id 都是运维内部面）。位元设置失败不阻断
/// （观测通道故障不放大成可用性故障），留痕后续沿用默认位。
#[cfg(unix)]
pub(crate) fn rr3_log_dir_ensure(bus_path: &Path) -> io::Result<PathBuf> {
    rr3_log_dir_open(bus_path).map(|_| rr3_unit_log_dir(bus_path))
}

/// 目录 fd 裸开（只做形制门，不建不收紧）：O_DIRECTORY 拒非目录，O_NOFOLLOW
/// 拒符号链接（链接 open 即 ELOOP），O_CLOEXEC 防泄漏给子进程。
#[cfg(unix)]
fn rr3_log_dir_raw(dir: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)
}

/// 目录开错误点名：符号链接/非目录按既有文案，其余原样上抛。
#[cfg(unix)]
fn rr3_log_dir_err(dir: &Path, e: io::Error) -> io::Error {
    match e.raw_os_error() {
        Some(libc::ELOOP) => io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "日志目录 {} 是符号链接（拒绝跟随，防 chmod/落盘越界）",
                dir.display()
            ),
        ),
        Some(libc::ENOTDIR) => io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("日志路径 {} 不是目录", dir.display()),
        ),
        _ => e,
    }
}

/// 权限/属组收紧（同一目录 fd）：fchmod 0750 + fchown 运维组，失败只留痕不阻断。
#[cfg(unix)]
fn rr3_log_dir_tight(f: &File, dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = f.set_permissions(std::fs::Permissions::from_mode(0o750)) {
        eprintln!("rrd 日志目录收紧 0750 失败（继续，{}）: {e}", dir.display());
    }
    rr3_log_dir_group(f, dir);
}

/// 运维组 gid 查一次（postinst 建组；getgrnam 结果缓存进 OnceLock）——每次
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

/// 日志目录属组对齐运维组（与 socket ACL 同款机制）：fchown 走已开的目录 fd，
/// 失败只留痕，不挡起跑。
#[cfg(unix)]
fn rr3_log_dir_group(f: &File, dir: &Path) {
    let Some(gid) = rr3_log_gid() else { return };
    // SAFETY：f 的 fd 活到调用结束；uid=MAX 按 POSIX 表示"不改属主"。
    let rc = unsafe { libc::fchown(f.as_raw_fd(), libc::uid_t::MAX, gid) };
    if rc != 0 {
        let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        eprintln!(
            "rrd 日志目录 chgrp 失败（errno {errno}，保持 0750 root:root）: {}",
            dir.display()
        );
    }
}

/// 路径拆成（父目录 fd, 文件名）：父目录 `O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC` 单次
/// open 固定，后续 `openat`/`renameat` 都相对该 fd——父目录被换链即拒，不穿目标。
#[cfg(unix)]
fn rr3_log_parent(path: &Path) -> io::Result<(File, String)> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("日志路径无文件名: {}", path.display()),
        )
    })?;
    Ok((rr3_log_dir_raw(dir)?, name.to_string()))
}

/// 文件名转 C 串（含 NUL 即拒，不静默截断）。
#[cfg(unix)]
fn rr3_log_cstr(s: &str) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(s)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("日志名含 NUL: {s:?}")))
}

/// 日志文件统一打开口（per-unit 与 rrd 自身落盘共用）：父目录 fd 相对
/// `openat(O_CREAT|O_APPEND|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC)` 单次开（符号链接
/// 即 ELOOP、FIFO 不阻塞），形制校验与写入共用同一 fd `fstat` 判普通文件——无
/// 「先 symlink_metadata 再按路径 open」的 TOCTOU 窗（不跟链写穿、不碰 FIFO/设备）。
#[cfg(unix)]
pub(crate) fn rr3_log_open(path: &Path) -> io::Result<File> {
    let (dirf, name) = rr3_log_parent(path)?;
    let cname = rr3_log_cstr(&name)?;
    // SAFETY: 父目录 fd 与 NUL 串有效；O_NOFOLLOW/O_NONBLOCK 防读穿与阻塞。
    let fd = unsafe {
        libc::openat(
            dirf.as_raw_fd(),
            cname.as_ptr(),
            libc::O_WRONLY
                | libc::O_CREAT
                | libc::O_APPEND
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC,
            0o666,
        )
    };
    // SAFETY: fd>=0 时由 File 独占接管，失败分支不构造 File。
    let f = (fd >= 0)
        .then(|| unsafe { File::from_raw_fd(fd) })
        .ok_or_else(|| {
            let e = io::Error::last_os_error();
            io::Error::new(e.kind(), format!("开日志文件 {} 失败: {e}", path.display()))
        })?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("日志路径 {} 不是普通文件", path.display()),
        ));
    }
    Ok(f)
}

/// 日志文件只读打开口（回填/单元尾读共用）：父目录 fd 相对
/// `openat(O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC)`（符号链接即 ELOOP、FIFO
/// 不阻塞），父目录与文件两级同一路径解析，不读穿链接目标目录。
#[cfg(unix)]
pub(crate) fn rr3_log_open_ro(path: &Path) -> io::Result<File> {
    let (dirf, name) = rr3_log_parent(path)?;
    let cname = rr3_log_cstr(&name)?;
    // SAFETY: 只读 openat 参数合法，父目录 fd 与文件名 C 串均在本函数存活。
    let fd = unsafe {
        libc::openat(
            dirf.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    // SAFETY: 仅 fd>=0 时接管该只读 fd，所有权归返回的 File。
    (fd >= 0)
        .then(|| unsafe { File::from_raw_fd(fd) })
        .ok_or_else(|| {
            let e = io::Error::last_os_error();
            io::Error::new(e.kind(), format!("读日志文件 {} 失败: {e}", path.display()))
        })
}

/// 同目录改名（父目录 fd 相对 `renameat`）：不按路径二次解析父目录，父目录被
/// 换链即拒（不把旧代归档 rename 进链接目标目录）。
#[cfg(unix)]
pub(super) fn rr3_log_rename(path: &Path, new_name: &str) -> io::Result<()> {
    let (dirf, name) = rr3_log_parent(path)?;
    let cname = rr3_log_cstr(&name)?;
    let cnew = rr3_log_cstr(new_name)?;
    // SAFETY：两串活到调用结束；目录 fd 来自 rr3_log_parent 且存活。
    let rc = unsafe {
        libc::renameat(
            dirf.as_raw_fd(),
            cname.as_ptr(),
            dirf.as_raw_fd(),
            cnew.as_ptr(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 单代轮转（per-unit 文件面，supervisor 每次打开/关闭时调用）：文件超上界即
/// rename 到 `<名>.1`（旧 `.1` 被覆盖），下一段写新文件。父目录 fd 相对判定与
/// 改名（缺档/符号链接/非普通文件静默返回，不轮转链接目标）；**失败点名不阻断**
/// （批771）：观测通道绝不允许因磁盘抖动打断业务主路，但"rename 失败"必须显形
/// ——否则文件越过上限继续长，容量判据静默失效。本函数不持任何锁，可直接落日志。
#[cfg(unix)]
pub(crate) fn rr3_log_rotate(path: &Path) {
    let Ok((dirf, name)) = rr3_log_parent(path) else {
        return;
    };
    let Ok(cname) = rr3_log_cstr(&name) else {
        return;
    };
    // SAFETY: 轮转前只读 openat，参数与生命周期同 rr3_log_open_ro。
    let fd = unsafe {
        libc::openat(
            dirf.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    // SAFETY: 仅 fd>=0 时接管 fd 供 fstat 取元数据，File 随即释放。
    let md = (fd >= 0)
        .then(|| unsafe { File::from_raw_fd(fd) })
        .and_then(|f| f.metadata().ok());
    let Some(md) = md.filter(|m| m.is_file()) else {
        return;
    };
    if md.len() <= super::RR3_LOG_MAX_BYTES {
        return;
    }
    if let Err(e) = rr3_log_rename(path, &format!("{name}.1")) {
        crate::rr3_log(&format!(
            "日志轮转失败（{}）: {e} —— 文件将越过 2MiB 上限继续增长，下次打开/关闭时再试",
            path.display()
        ));
    }
}

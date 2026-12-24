// SPDX-License-Identifier: Apache-2.0
//! systemd 自身看门狗：把 `WATCHDOG=1` 发到 `$NOTIFY_SOCKET`（P2-2）。
//!
//! 模块 watchdog 只能发现"模块死了"；rrd 自己死锁时，模块监督线程也随之停摆。
//! 本模块让 systemd 的 `WatchdogSec=` 有判据：watchdog 线程每 5s 喂一次，
//! 30s 未喂即由 systemd 重启整个守护。`NOTIFY_SOCKET` 缺位（本地/容器直跑）
//! 时静默 no-op，不制造假失败。

use std::ffi::{CString, OsStr};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// 喂狗间隔（毫秒）：watchdog 线程按它限频。
pub(super) const NOTIFY_MS: u64 = 5_000;

static NOTIFY: OnceLock<Option<Vec<u8>>> = OnceLock::new();
static WARNED: AtomicBool = AtomicBool::new(false);

fn rr3_notify_addr_from(raw: &OsStr) -> Option<Vec<u8>> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() + 1);
    if bytes[0] == b'@' {
        out.push(0);
        out.extend_from_slice(&bytes[1..]);
    } else {
        out.extend_from_slice(bytes);
    }
    out.push(0);
    Some(out)
}

fn rr3_notify_addr() -> Option<&'static [u8]> {
    NOTIFY
        .get_or_init(|| {
            std::env::var_os("NOTIFY_SOCKET")
                .as_deref()
                .and_then(rr3_notify_addr_from)
        })
        .as_deref()
}

fn rr3_notify_warn(what: &str) {
    if !WARNED.swap(true, Ordering::Relaxed) {
        crate::rr3_log(&format!(
            "systemd notify 失败（{what}）——rrd 自身看门狗不会刷新"
        ));
    }
}

/// 一次成功把"已告警"清回（批754）：瞬时故障（systemd 忙 / 接收队列满）恢复后，
/// 只留一条永久"失败"行会让运维以为看门狗一直没刷新；恢复点名一次，下一次失败
/// 才会重新告警——与日志落盘冷却闸的"转入/恢复各一行"同一纪律。
fn rr3_notify_ok() {
    if WARNED.swap(false, Ordering::Relaxed) {
        crate::rr3_log("systemd notify 恢复——rrd 自身看门狗刷新恢复");
    }
}

fn rr3_notify_send(msg: &str) {
    let Some(addr) = rr3_notify_addr() else {
        return;
    };
    let Ok(payload) = CString::new(msg) else {
        return;
    };
    match rr3_notify_send_to(addr, &payload) {
        Ok(()) => rr3_notify_ok(),
        Err(e) => rr3_notify_warn(&e),
    }
}

/// 向 NOTIFY_SOCKET 发一包：抽象命名空间地址（sun_path[0]=0）的 sockaddr
/// 长度必须**不含**尾部 NUL（Linux 把 NUL 之后字节也算进名字，多带一个 NUL
/// 会变成另一个不存在的地址，sendto 直接 ECONNREFUSED）；文件系统路径则
/// 必须含结尾 NUL。返回错误文案（调用方决定告警/恢复）。
fn rr3_notify_send_to(addr: &[u8], payload: &CString) -> Result<(), String> {
    // SAFETY: socket 参数为常量；返回值在下一行检查，失败不继续使用。
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(format!("socket: {}", std::io::Error::last_os_error()));
    }
    let res = rr3_notify_dgram(fd, addr, payload);
    // SAFETY: fd 由本函数打开，仅关闭一次。
    let _ = unsafe { libc::close(fd) };
    res
}

/// 组装 sockaddr_un 并 sendto（`fd` 由调用方打开/关闭）。
fn rr3_notify_dgram(fd: libc::c_int, addr: &[u8], payload: &CString) -> Result<(), String> {
    let abstract_addr = addr.first() == Some(&0);
    let path_len = if abstract_addr {
        addr.len().saturating_sub(1)
    } else {
        addr.len()
    };
    // SAFETY: sockaddr_un 是 POD，全零是合法初始态；随后只写 family/path。
    let mut sa: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    sa.sun_family = libc::AF_UNIX as libc::sa_family_t;
    if path_len > sa.sun_path.len() {
        return Err("NOTIFY_SOCKET 过长".into());
    }
    for (i, b) in addr.iter().take(path_len).enumerate() {
        sa.sun_path[i] = *b as libc::c_char;
    }
    let len = (std::mem::size_of::<libc::sockaddr_un>() - sa.sun_path.len() + path_len)
        as libc::socklen_t;
    // SAFETY: fd 有效、sa 已初始化、payload 是 NUL 结尾字符串、len 与 path_len 一致。
    let rc = unsafe {
        libc::sendto(
            fd,
            payload.as_ptr() as *const libc::c_void,
            payload.as_bytes().len(),
            0,
            &sa as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        )
    };
    if rc < 0 {
        return Err(format!("sendto: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// 启动就绪通知（Type=notify 要求）：boot 队列已投递、即将进入 accept。
pub(super) fn rr3_notify_ready() {
    rr3_notify_send("READY=1");
}

/// 喂一次 systemd 看门狗（watchdog 线程每 [`NOTIFY_MS`] 调用）；同一节拍顺带
/// 落出厂轨心跳（见 [`rr3_hb_touch`]）——两个外部判活消费者共用一条
/// 节拍线，判活语义漂移只可能在这一个函数里发生。
pub(super) fn rr3_notify_watchdog() {
    rr3_notify_send("WATCHDOG=1");
    rr3_hb_touch();
}

/// 出厂轨心跳文件的解析规则：`RR3_HEARTBEAT_FILE` 在册且非空串才启用
/// （缺省 no-op——发行版轨判活是 systemd `WatchdogSec`，不写多余文件）。
fn rr3_hb_path_from(raw: Option<&OsStr>) -> Option<PathBuf> {
    let p = PathBuf::from(raw?);
    if p.as_os_str().is_empty() {
        return None;
    }
    Some(p)
}

static HEARTBEAT: OnceLock<Option<PathBuf>> = OnceLock::new();

fn rr3_hb_path() -> Option<&'static Path> {
    HEARTBEAT
        .get_or_init(|| rr3_hb_path_from(std::env::var_os("RR3_HEARTBEAT_FILE").as_deref()))
        .as_deref()
}

/// 出厂轨心跳写面（status 敞口 #33，批920）：BusyBox init 无 systemd，守护壳
/// 只判退出码，rrd 主循环卡死（活锁 / STOP）时壳无动作、整机永久僵死。喂狗
/// 线程每 [`NOTIFY_MS`] 把 epoch 秒落进注入的心跳文件，壳判龄（超龄连续 2 次
/// KILL 重启）。时钟早于 2001-09（epoch < 1e9，无 RTC 板首启）或读不到单调
/// 时钟时跳过——壳把无效 / 陈旧读数视作"不判"，与只判退出码的原语义等价
/// 降级，不因无时钟误杀。写失败静默（tmpfs 满 / 路径不可写时判活退回退出码，
/// 不因观测面失败打死主流程）。
pub(super) fn rr3_hb_touch() {
    let Some(path) = rr3_hb_path() else {
        return;
    };
    rr3_hb_write(path, SystemTime::now());
}

static HB_WARNED: AtomicBool = AtomicBool::new(false);

fn rr3_hb_warn(e: &str) {
    if !HB_WARNED.swap(true, Ordering::Relaxed) {
        crate::rr3_log(&format!("出厂轨心跳写面拒绝：{e}——判活退回退出码"));
    }
}

/// 心跳落盘本体（测试友好版）：epoch 越界即跳过，返回是否真的写了。
/// 形制门与写入共用同一 fd：`open(O_NOFOLLOW|O_NONBLOCK)` 后 `fstat` 判普通文件
/// 再写——符号链接在 open 即 ELOOP、FIFO/设备不阻塞且 fstat 拒，校验后路径被换
/// 也不会写穿到别的目标（原「先 symlink_metadata 再按路径 fs::write」留了 TOCTOU 窗）。
fn rr3_hb_write(path: &Path, now: SystemTime) -> bool {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(d) = now.duration_since(UNIX_EPOCH) else {
        return false;
    };
    let secs = d.as_secs();
    if secs < 1_000_000_000 {
        return false;
    }
    let mut opt = fs::OpenOptions::new();
    opt.create(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let Ok(mut f) = opt.open(path) else {
        if let Ok(md) = fs::symlink_metadata(path) {
            rr3_hb_warn(&rr3_hb_kind(&md, path));
        }
        return false;
    };
    let Ok(md) = f.metadata() else {
        return false;
    };
    if !md.is_file() {
        rr3_hb_warn(&format!(
            "心跳路径 {} 不是普通文件（拒绝写）",
            path.display()
        ));
        return false;
    }
    if f.set_len(0).is_err() {
        return false;
    }
    f.write_all(format!("{secs}\n").as_bytes()).is_ok()
}

/// open 失败后的形制归因：符号链接与其它非普通文件各自点名。
fn rr3_hb_kind(md: &fs::Metadata, path: &Path) -> String {
    if md.file_type().is_symlink() {
        format!("心跳文件 {} 是符号链接（拒绝跟随）", path.display())
    } else {
        format!("心跳路径 {} 不是普通文件（拒绝写）", path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn notify_addr_socket() {
        assert_eq!(
            rr3_notify_addr_from(OsStr::new("@rr3")),
            Some(b"\0rr3\0".to_vec())
        );
        assert_eq!(
            rr3_notify_addr_from(OsStr::new("/run/systemd/notify")),
            Some(b"/run/systemd/notify\0".to_vec())
        );
        assert_eq!(rr3_notify_addr_from(OsStr::new("")), None);
    }

    /// 抽象命名空间 NOTIFY_SOCKET 实发验证：绑一个抽象地址收包，确认
    /// sockaddr 长度不含尾部 NUL（多带 NUL 会 ECONNREFUSED）。
    #[cfg(target_os = "linux")]
    #[test]
    fn notify_abstract_socket_sends() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        let name = format!("rr3-notify-{}", std::process::id());
        let sa = SocketAddr::from_abstract_name(name.as_bytes()).expect("抽象地址");
        let sock = UnixDatagram::bind_addr(&sa).expect("绑定抽象收端");
        sock.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("设超时");
        let raw = format!("@{name}");
        let addr = rr3_notify_addr_from(OsStr::new(&raw)).expect("NOTIFY 地址");
        let payload = CString::new("WATCHDOG=1").expect("payload");
        rr3_notify_send_to(&addr, &payload).expect("抽象地址应可投递");
        let mut buf = [0u8; 64];
        let (n, _) = sock.recv_from(&mut buf).expect("收到 notify");
        assert_eq!(&buf[..n], b"WATCHDOG=1");
    }

    /// 恢复（批754）：成功后清告警位，下一次失败重新点名；健康时成功不重复点名。
    #[test]
    fn notify_warn_recovers() {
        WARNED.store(true, Ordering::Relaxed);
        rr3_notify_ok();
        assert!(!WARNED.load(Ordering::Relaxed), "成功后必须清告警位");
        rr3_notify_ok();
        assert!(!WARNED.load(Ordering::Relaxed), "健康时成功不重复点名");
    }

    /// 心跳写面（批920）：epoch 落盘内容是秒数文本；早于 2001-09（无 RTC 板
    /// 首启）跳过不写——壳把无效读数视作"不判"，不因无时钟误杀。
    #[test]
    fn heartbeat_write_skips_pre_epoch() {
        let dir = std::env::temp_dir().join(format!("rr3-hb-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("建临时目录");
        let p = dir.join("hb");
        assert!(
            !rr3_hb_write(&p, UNIX_EPOCH),
            "epoch=0 必须跳过（无 RTC 板首启）"
        );
        assert!(!p.exists(), "跳过时不得落盘");
        let valid = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(rr3_hb_write(&p, valid), "合法 epoch 必须落盘");
        let text = fs::read_to_string(&p).expect("读心跳");
        assert_eq!(text.trim(), "1700000000", "心跳内容 = epoch 秒文本");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 心跳写面拒符号链接/非普通文件：不跟链写穿、不碰目录/FIFO。
    #[cfg(unix)]
    #[test]
    fn heartbeat_rejects_symlink() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("rr3-hb-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        fs::write(&victim, "untouched").unwrap();
        let link = dir.join("hb");
        symlink(&victim, &link).unwrap();
        let valid = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(!rr3_hb_write(&link, valid), "符号链接心跳必须拒写");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        assert!(!rr3_hb_write(&sub, valid), "目录路径必须拒写");
        let fifo = dir.join("hb.fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if made {
            assert!(!rr3_hb_write(&fifo, valid), "FIFO 路径必须拒写（且不阻塞）");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 心跳路径解析：env 缺席 / 空串都不启用（发行版轨 no-op），有值才写。
    #[test]
    fn heartbeat_path_needs_value() {
        assert_eq!(rr3_hb_path_from(None), None, "env 缺席 = 不启用");
        assert_eq!(
            rr3_hb_path_from(Some(OsStr::new(""))),
            None,
            "空串 = 不启用"
        );
        assert_eq!(
            rr3_hb_path_from(Some(OsStr::new("/var/run/rrd.heartbeat"))),
            Some(PathBuf::from("/var/run/rrd.heartbeat")),
            "有值 = 注入生效"
        );
    }
}

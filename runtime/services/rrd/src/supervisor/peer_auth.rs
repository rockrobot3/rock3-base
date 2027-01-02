// SPDX-License-Identifier: Apache-2.0
//! 对端身份与允许 UID 集（S03-1/S03-3）：握手首帧前取 SO_PEERCRED，与装配声明的
//! 允许 UID 集比对。声明来源是部署环境 `RR3_ALLOWED_UIDS`（逗号/空白分隔）；
//! 未声明时缺省只信 rrd 自身有效 UID（其 spawn 的子模块继承同一 UID）。
//! `RR3_CTL_WRITE_UIDS` 可进一步收窄写操作（ctl.ota/ctl.reboot/ctl.domain.set）；
//! 未声明时写操作沿用允许 UID 集。

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

/// 对端凭证：uid 来自内核 SO_PEERCRED/getpeereid；pid 仅 Linux SO_PEERCRED 提供
/// （非 Linux 置 0，此时只做 UID 核对，pid 同名抢注核对在 Linux 面执行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3PeerCred {
    pub uid: u32,
    pub pid: u32,
}

/// 解析 UID 集（逗号/空白分隔，非数字项忽略；全无效返回空集）。
pub fn rr3_parse_uids(raw: &str) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        if let Ok(uid) = part.parse::<u32>() {
            set.insert(uid);
        }
    }
    set
}

/// 取对端凭证（握手首帧前调用；失败即 fail-closed 由调用方拒绝）。
#[cfg(target_os = "linux")]
pub fn rr3_peer_cred(stream: &UnixStream) -> Result<Rr3PeerCred, String> {
    use std::os::unix::io::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY：fd 来自存活的 UnixStream 参数；cred/len 是本函数栈上有效可写内存，
    // getsockopt 只按 len 写入 SO_PEERCRED 的 struct ucred，不引入别名或生命周期问题。
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(format!(
            "getsockopt(SO_PEERCRED) 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Err(format!("SO_PEERCRED 返回长度异常: {len}"));
    }
    Ok(Rr3PeerCred {
        uid: cred.uid,
        pid: u32::try_from(cred.pid).unwrap_or(0),
    })
}

/// 取对端凭证（非 Linux：getpeereid 只给 uid/gid，pid 置 0）。
#[cfg(not(target_os = "linux"))]
pub fn rr3_peer_cred(stream: &UnixStream) -> Result<Rr3PeerCred, String> {
    use std::os::unix::io::AsRawFd;
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY：fd 来自存活的 UnixStream；uid/gid 是本函数栈上有效可写内存，
    // getpeereid 只写入这两个值，无别名与生命周期问题。
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if rc != 0 {
        return Err(format!(
            "getpeereid 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Rr3PeerCred { uid, pid: 0 })
}

/// 本进程有效 UID（缺省允许集的锚点）。
fn rr3_self_uid() -> u32 {
    // SAFETY：geteuid 无参数、无副作用、不触碰内存，返回调用进程有效 UID。
    unsafe { libc::geteuid() as u32 }
}

/// UID 集 env 裁决（单一读点）：未设 → 空集；合法文本按 [`rr3_parse_uids`] 解析
/// （全无效同空集）；非 UTF-8 → 点名后 Err（不静默当未设：写授权坏值当未设会
/// 回落允许集，是 fail-open）。
fn rr3_uids_of(name: &str, raw: Option<OsString>) -> Result<BTreeSet<u32>, String> {
    let Some(os) = raw else {
        return Ok(BTreeSet::new());
    };
    let Some(s) = os.to_str() else {
        let e = format!("环境变量 {name} 已设置但非 UTF-8（拒绝当未设）");
        crate::rr3_log_warn(&e);
        return Err(e);
    };
    Ok(rr3_parse_uids(s))
}

/// 允许 UID 集（进程级缓存）：装配声明 `RR3_ALLOWED_UIDS` 非空时以其为准；
/// 未声明/全无效/坏值（已点名）时回退 `{rrd euid}`（spawn 子模块继承同一 UID，
/// 默认路径可用；坏值不静默放宽到别家 UID）。
pub fn rr3_allowed_uids() -> &'static BTreeSet<u32> {
    static SET: OnceLock<BTreeSet<u32>> = OnceLock::new();
    SET.get_or_init(|| {
        let declared = rr3_uids_of("RR3_ALLOWED_UIDS", std::env::var_os("RR3_ALLOWED_UIDS"))
            .unwrap_or_default();
        if declared.is_empty() {
            let mut set = BTreeSet::new();
            set.insert(rr3_self_uid());
            set
        } else {
            declared
        }
    })
}

/// 对端 UID 是否在允许集内（握手与 ctl 共用同一判据）。
pub fn rr3_uid_allowed(uid: u32) -> bool {
    rr3_allowed_uids().contains(&uid)
}

/// 写授权集裁决（可单测）：声明非空 → 声明集；未声明/全无效 → 沿用允许集；
/// 非 UTF-8 → 空集（拒绝全部写操作，fail-closed；点名由 `rr3_uids_of` 打）。
fn rr3_write_uids_of(name: &str, raw: Option<OsString>, allowed: &BTreeSet<u32>) -> BTreeSet<u32> {
    let Ok(declared) = rr3_uids_of(name, raw) else {
        return BTreeSet::new();
    };
    if declared.is_empty() {
        allowed.clone()
    } else {
        declared
    }
}

/// 写操作授权 UID 集：`RR3_CTL_WRITE_UIDS` 非空时以其为准，否则沿用允许 UID 集；
/// 坏值点名后拒绝全部写操作（不回落允许集）。
pub fn rr3_ctl_write_uids() -> BTreeSet<u32> {
    rr3_write_uids_of(
        "RR3_CTL_WRITE_UIDS",
        std::env::var_os("RR3_CTL_WRITE_UIDS"),
        rr3_allowed_uids(),
    )
}

/// ctl 写操作（ota/reboot/domain.set）是否放行该 UID。
pub fn rr3_ctl_write_ok(uid: u32) -> bool {
    rr3_ctl_write_uids().contains(&uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uids_shapes() {
        let s = rr3_parse_uids("1000, 2000  bad -1 0");
        assert!(s.contains(&1000) && s.contains(&2000) && s.contains(&0));
        assert_eq!(s.len(), 3, "非法项不得入集: {s:?}");
        assert!(rr3_parse_uids(" , ").is_empty());
    }

    #[test]
    fn uids_env_bad_named() {
        assert!(rr3_uids_of("RR3_ALLOWED_UIDS", None).unwrap().is_empty());
        let got = rr3_uids_of("RR3_ALLOWED_UIDS", Some("1000, 2000".into())).unwrap();
        assert!(got.contains(&1000) && got.contains(&2000) && got.len() == 2);
        let allowed = rr3_parse_uids("1000");
        assert_eq!(
            rr3_write_uids_of("RR3_CTL_WRITE_UIDS", None, &allowed),
            allowed,
            "未声明沿用允许集"
        );
        let narrowed = rr3_write_uids_of("RR3_CTL_WRITE_UIDS", Some("2000".into()), &allowed);
        assert!(narrowed.contains(&2000) && narrowed.len() == 1, "声明收窄");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff]);
            let e = rr3_uids_of("RR3_CTL_WRITE_UIDS", Some(bad)).unwrap_err();
            assert!(
                e.contains("RR3_CTL_WRITE_UIDS") && e.contains("非 UTF-8"),
                "{e}"
            );
            let bad = OsString::from_vec(vec![0xff]);
            let denied = rr3_write_uids_of("RR3_CTL_WRITE_UIDS", Some(bad), &allowed);
            assert!(denied.is_empty(), "坏值按拒绝全部写操作（fail-closed）");
        }
    }

    #[test]
    fn peer_cred_matches_self() {
        let (a, _b) = UnixStream::pair().expect("pair");
        let cred = rr3_peer_cred(&a).expect("取对端凭证");
        assert_eq!(cred.uid, rr3_self_uid(), "socketpair 对端即本进程");
        #[cfg(target_os = "linux")]
        assert_eq!(cred.pid, std::process::id(), "Linux SO_PEERCRED 须给出 pid");
    }
}

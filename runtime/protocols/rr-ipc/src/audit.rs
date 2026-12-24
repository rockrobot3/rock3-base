// SPDX-License-Identifier: Apache-2.0
//! 审计尾公共写面（S37）：控制面与模块写动作统一落 `<bus>.log/audit.jsonl`。
//!
//! 一行一条 JSON（ts/method/uid/pid/ok/code/detail），detail 脱敏并截 160 字符；
//! 文件到 64 KiB 轮转为 `.1` 一代——审计是取证面，不能无限写穿磁盘，也不能
//! 丢最近现场。rrd 控制面与模块（配网等）共用本文件，避免两份格式漂移。

use alloc::format;
use alloc::string::{String, ToString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const RR3_AUDIT_MAX: u64 = 64 * 1024;
pub const RR3_AUDIT_DETAIL: usize = 160;

/// 当前总线实例的审计目录（`<RR3_BUS_PATH>.log`）；模块未注入总线路径时返回 None。
pub fn rr3_audit_dir_env() -> Option<PathBuf> {
    let bus = std::env::var(crate::RR3_BUS_PATH_ENV).ok()?;
    Some(PathBuf::from(format!("{bus}.log")))
}

const RR3_AUDIT_ESC: [(char, &str); 4] =
    [('"', "\\\""), ('\\', "\\\\"), ('\n', "\\n"), ('\r', "\\r")];

fn rr3_audit_escape(s: &str) -> String {
    let mut out = alloc::string::String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c == '\t' {
            out.push_str("\\t");
        } else if let Some((_, rep)) = RR3_AUDIT_ESC.iter().find(|(k, _)| *k == c) {
            out.push_str(rep);
        } else if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

/// 组装一行审计 JSON（含换行）：uid=None 表示模块侧无对端凭据。
pub fn rr3_audit_line(
    method: &str,
    uid: Option<u32>,
    pid: u32,
    ok: bool,
    code: i32,
    detail: &str,
) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let clean = crate::rr3_redact_secrets(detail);
    let short: String = clean.chars().take(RR3_AUDIT_DETAIL).collect();
    let uid = uid.map_or_else(|| "null".to_string(), |u| u.to_string());
    format!(
        "{{\"ts\":{now},\"method\":\"{}\",\"uid\":{uid},\"pid\":{pid},\"ok\":{ok},\"code\":{code},\"detail\":\"{}\"}}\n",
        rr3_audit_escape(method),
        rr3_audit_escape(&short)
    )
}

/// 审计档打开（单 fd 形制门）：Linux 侧 `O_NOFOLLOW|O_NONBLOCK` 单次 open（符号
/// 链接 open 即 ELOOP、FIFO 写开无读者即 ENXIO），随后同句柄 `fstat` 判普通
/// 文件——形制校验与追加共用一个 fd，无「先 symlink_metadata 再按路径 open」的
/// TOCTOU 窗（条目1115 同族）；非 Linux 仅留同句柄 `fstat` 形制门。
fn rr3_audit_open(path: &Path) -> Option<std::fs::File> {
    let mut opt = std::fs::OpenOptions::new();
    opt.create(true).append(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(crate::read::fl::NOFOLLOW | crate::read::fl::NONBLOCK);
    }
    let f = opt.open(path).ok()?;
    f.metadata().is_ok_and(|m| m.is_file()).then_some(f)
}

/// 追加一行审计到 `dir/audit.jsonl`；满 64 KiB 先轮转到 `.1`。失败静默不阻断业务。
/// 形制门与打开同 fd（[`rr3_audit_open`]）：符号链接/FIFO 均弃写，防写穿链接目标
/// 或阻塞追加。
pub fn rr3_audit_append(dir: &Path, line: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = dir.join("audit.jsonl");
    let Some(mut f) = rr3_audit_open(&path) else {
        return;
    };
    let full = f.metadata().is_ok_and(|m| m.len() >= RR3_AUDIT_MAX);
    if full {
        let rot = dir.join(".audit.jsonl.rot");
        let old = dir.join("audit.jsonl.1");
        // 先原子认领（rename 源唯一成功）再归档：多进程同见"已满"时只有一个轮转者，
        // 旧序"先删 .1 再改名"在认领失败时会先删掉上代归档，且并发删彼此的 .1。
        if std::fs::rename(&path, &rot).is_ok() {
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&rot, &old);
            let Some(nf) = rr3_audit_open(&path) else {
                return;
            };
            f = nf;
        }
    }
    let _ = f.write_all(line.as_bytes());
}

/// 模块侧一条龙：按 `RR3_BUS_PATH` 推导目录并落一行；未注入总线路径时不写。
pub fn rr3_audit_note(method: &str, ok: bool, code: i32, detail: &str) {
    let Some(dir) = rr3_audit_dir_env() else {
        return;
    };
    let line = rr3_audit_line(method, None, std::process::id(), ok, code, detail);
    rr3_audit_append(&dir, &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_keeps_json() {
        let line = rr3_audit_line("m", None, 8, true, 0, "a\"b\\c\nd\te\u{1}");
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["detail"], "a\"b\\c\nd\te ");
    }

    #[test]
    fn line_is_valid_json_and_redacted() {
        let line = rr3_audit_line(
            "rr3-connect/wifi/connect",
            Some(0),
            7,
            false,
            1,
            "token=abc",
        );
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["method"], "rr3-connect/wifi/connect");
        assert_eq!(v["uid"], 0);
        assert_eq!(v["ok"], false);
        assert_eq!(v["detail"], "token=***");
        let module = rr3_audit_line("m", None, 8, true, 0, "");
        let mv: serde_json::Value = serde_json::from_str(module.trim()).unwrap();
        assert!(mv["uid"].is_null());
        assert_eq!(mv["ok"], true);
    }

    /// 满档轮转：旧代归档到 .1，新行落新档（先认领后归档，不删有效归档）。
    #[test]
    fn rotate_archives_generation() {
        let dir = std::env::temp_dir().join(format!("rr3-audit-rot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = "a".repeat(RR3_AUDIT_MAX as usize);
        std::fs::write(dir.join("audit.jsonl"), &body).unwrap();
        rr3_audit_append(&dir, "fresh\n");
        assert_eq!(
            std::fs::read_to_string(dir.join("audit.jsonl.1"))
                .unwrap()
                .len(),
            RR3_AUDIT_MAX as usize,
            "旧代完整归档"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("audit.jsonl")).unwrap(),
            "fresh\n",
            "新行落新档"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 认领失败（rot 路径被占）时不得动上代归档——旧序先删 .1 会直接丢一代审计。
    #[test]
    fn rotate_keeps_archive_on_claim_fail() {
        let dir = std::env::temp_dir().join(format!("rr3-audit-rotc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("audit.jsonl.1"), "keep\n").unwrap();
        std::fs::write(dir.join("audit.jsonl"), "x".repeat(RR3_AUDIT_MAX as usize)).unwrap();
        std::fs::create_dir_all(dir.join(".audit.jsonl.rot")).unwrap();
        rr3_audit_append(&dir, "new\n");
        assert_eq!(
            std::fs::read_to_string(dir.join("audit.jsonl.1")).unwrap(),
            "keep\n",
            "认领失败不得删上代归档"
        );
        assert!(std::fs::read_to_string(dir.join("audit.jsonl"))
            .unwrap()
            .ends_with("new\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// audit.jsonl 被占为 FIFO 时追加不得阻塞（append open 无读者会永久挂死）。
    #[cfg(unix)]
    #[test]
    fn append_fifo_not_blocking() {
        let dir = std::env::temp_dir().join(format!("rr3-audit-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("audit.jsonl");
        let ok = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let d = dir.clone();
        std::thread::spawn(move || {
            rr3_audit_append(&d, "line\n");
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("FIFO 审计档不得阻塞追加");
        assert!(fifo.exists(), "非普通文件不得被打开改写");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// audit.jsonl 是符号链接时不得写穿到链接目标（形制门按非普通文件弃写）。
    #[cfg(unix)]
    #[test]
    fn append_symlink_rejected() {
        let dir = std::env::temp_dir().join(format!("rr3-audit-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("victim.txt");
        std::fs::write(&target, "keep\n").unwrap();
        let link = dir.join("audit.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        rr3_audit_append(&dir, "line\n");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "keep\n",
            "链接目标不得被追加"
        );
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

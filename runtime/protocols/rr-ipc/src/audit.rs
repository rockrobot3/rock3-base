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

/// 追加一行审计到 `dir/audit.jsonl`；满 64 KiB 先轮转到 `.1`。失败静默不阻断业务。
pub fn rr3_audit_append(dir: &Path, line: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = dir.join("audit.jsonl");
    let full = std::fs::metadata(&path)
        .map(|m| m.len() >= RR3_AUDIT_MAX)
        .unwrap_or(false);
    if full {
        let old = dir.join("audit.jsonl.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&path, &old);
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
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
}

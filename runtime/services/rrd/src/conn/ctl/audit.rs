// SPDX-License-Identifier: Apache-2.0
//! 控制面审计尾（S37/S41-2）：写操作与授权拒绝落 `<socket>.log/audit.jsonl`。
//!
//! 一行一条 JSON（时间/方法/对端 uid·pid/结果码/脱敏短因），文件到 64 KiB
//! 轮转为 `.1` 一代——审计是取证面，不能无限写穿磁盘，也不能丢最近现场。

use std::path::Path;

use serde_json::Value;

use rr_ipc::Rr3StatusCode;

fn rr3_audit_detail(result: &Result<Value, (Rr3StatusCode, String)>) -> (i32, String) {
    match result {
        Ok(_) => (0, String::new()),
        Err((code, msg)) => (*code as i32, msg.clone()),
    }
}

/// 记一条审计：写操作成功/失败与授权拒绝均留痕，失败不阻断控制应答。
pub(super) fn rr3_audit_write(
    dir: &Path,
    method: &str,
    uid: u32,
    pid: u32,
    result: &Result<Value, (Rr3StatusCode, String)>,
) {
    let (code, detail) = rr3_audit_detail(result);
    let line = rr_ipc::audit::rr3_audit_line(method, Some(uid), pid, code == 0, code, &detail);
    rr_ipc::audit::rr3_audit_append(dir, &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rr3-audit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn audit_records_ok_and_deny() {
        let dir = tmp("ok");
        let ok: Result<Value, (Rr3StatusCode, String)> = Ok(serde_json::json!({}));
        rr3_audit_write(&dir, "rr3.ctl.reboot", 0, 11, &ok);
        let bad = Err((Rr3StatusCode::Permission, "token=abc denied".to_string()));
        rr3_audit_write(&dir, "rr3.ctl.ota", 1000, 12, &bad);
        let text = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["method"], "rr3.ctl.reboot");
        assert_eq!(lines[0]["ok"], true);
        assert_eq!(lines[0]["uid"], 0);
        assert_eq!(lines[1]["ok"], false);
        assert_eq!(lines[1]["code"], Rr3StatusCode::Permission as i32);
        assert_eq!(lines[1]["detail"], "token=*** denied");
        assert!(!text.contains("token=abc"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_rotates_at_cap() {
        let dir = tmp("rot");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("audit.jsonl"),
            vec![b'x'; rr_ipc::audit::RR3_AUDIT_MAX as usize],
        )
        .unwrap();
        let ok: Result<Value, (Rr3StatusCode, String)> = Ok(serde_json::json!({}));
        rr3_audit_write(&dir, "rr3.ctl.domain.set", 0, 1, &ok);
        assert!(dir.join("audit.jsonl.1").exists(), "满额轮转保留上一代");
        let text = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

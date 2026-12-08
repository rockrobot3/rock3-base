// SPDX-License-Identifier: Apache-2.0
//! S6/S7：重生未注册仍记账、重生起不来也吃预算（批527），附脚本型夹具。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::support::*;

/// 脚本型夹具（批527）：entry 是测试生成的 shell 脚本（不走 sim_peer 的固定角色），
/// 让"每一世行为不同"成为可控形状。`body` 里 `@PEER@` / `@MARKER@` 由本函数替换。
struct Rr3Script {
    manifest: PathBuf,
    script: PathBuf,
    marker: Option<PathBuf>,
}

impl Drop for Rr3Script {
    fn drop(&mut self) {
        for p in [
            Some(&self.manifest),
            Some(&self.script),
            self.marker.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn rr3_script_fixture(tag: &str, body: &str, with_marker: bool) -> Rr3Script {
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let script = dir.join(format!("rr3-script-{pid}-{tag}.sh"));
    let marker = with_marker.then(|| dir.join(format!("rr3-script-{pid}-{tag}.marker")));
    let body = body
        .replace("@PEER@", env!("CARGO_BIN_EXE_sim_peer"))
        .replace(
            "@MARKER@",
            &marker
                .as_ref()
                .map(|m| m.display().to_string())
                .unwrap_or_default(),
        );
    std::fs::write(&script, body).expect("写脚本夹具");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("脚本执行位");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sima/module.toml");
    let text = std::fs::read_to_string(&src)
        .unwrap_or_else(|e| panic!("读夹具 {} 失败: {e}", src.display()));
    let rendered = text
        .replace(RR3_ENTRY_PLACEHOLDER, &script.display().to_string())
        .replace("watchdog_timeout_ms = 500", "watchdog_timeout_ms = 60000");
    let manifest = dir.join(format!("rr3-script-{pid}-{tag}.toml"));
    std::fs::write(&manifest, rendered).expect("写脚本 manifest");
    Rr3Script {
        manifest,
        script,
        marker,
    }
}

/// S6 — 重生未注册仍记账（批527）：第一世注册后崩溃，第二世起都在连总线前退出。
/// 旧实现把第二世的收尸当成"终态已有人记过"（相位仍是上一世的 Failed）→ 不记账、
/// 不再重启，模块就此静默消失；正确行为是每一世各记一次，直到连击上限。
#[test]
fn rebirth_before_register_keeps_budget() {
    let body =
        "#!/bin/sh\nm='@MARKER@'\nif [ -f \"$m\" ]; then exit 1; fi\n: > \"$m\"\nexec '@PEER@'\n";
    let f = rr3_script_fixture("sr-s6", body, true);
    let mut rrd = RrdTest::rr3_start_boot("sr-s6", &[&f.manifest], "abort", E2E_TICK_MS);
    rrd.rr3_wait_log("注册 rr3-sima task=");
    rrd.rr3_wait_log("子进程退出 status=signal: 6 (SIGABRT)");
    let line = rrd.rr3_wait_log("未注册即退出 status=exit status: 1");
    assert!(
        line.contains("计划第 2 次重启"),
        "第二世未注册即退，必须继续记账（旧实现会打\"终态已有人记过\"且停在这里）: {line}"
    );
    let cap = rrd.rr3_wait_log("停止重启 rr3-sima");
    assert!(cap.contains("连续崩溃 5 次达上限"), "{cap}");
}

/// S7 — 重生起不来也吃预算（批527）：第一世注册后崩溃，重启时 entry 已被自己删掉。
/// E-3 明文要求"起进程失败吃预算、有上限"；旧实现第二世起就停在"终态已有人记过"。
#[test]
fn spawn_fail_after_crash_keeps_budget() {
    let f = rr3_script_fixture("sr-s7", "#!/bin/sh\nrm -f \"$0\"\nexec '@PEER@'\n", false);
    let mut rrd = RrdTest::rr3_start_boot("sr-s7", &[&f.manifest], "abort", E2E_TICK_MS);
    rrd.rr3_wait_log("注册 rr3-sima task=");
    rrd.rr3_wait_log("子进程退出 status=signal: 6 (SIGABRT)");
    let line = rrd.rr3_wait_log("起进程失败");
    assert!(
        line.contains("计划第 2 次重启"),
        "spawn 失败必须继续记账（旧实现会打\"终态已有人记过\"且停在这里）: {line}"
    );
    let cap = rrd.rr3_wait_log("停止重启 rr3-sima");
    assert!(cap.contains("连续崩溃 5 次达上限"), "{cap}");
}

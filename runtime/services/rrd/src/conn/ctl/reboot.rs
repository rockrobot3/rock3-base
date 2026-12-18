// SPDX-License-Identifier: Apache-2.0
//! `ctl.reboot` 执行面（批1212 自 `conn/ctl.rs` 按职责拆出，守 ⑯ 的 400 行管理档）。
//!
//! 边界：本文件只回答"这一次 reboot 该不该真跑、真跑时怎么跑"——解锁判定（双重门）、
//! 拒绝留痕、三条命令回退依次尝试。分派表与应答信封仍住 `conn/ctl.rs`：那是"接线"，
//! 这里是"执行"，改一边不会顺手改坏另一边。
//!
//! 纪律（不许被"缺省恒拒"盖过）：解锁口径只认 cfg(linux) 且 env `RR3_REBOOT_OK=1`；
//! 被拒同样是**事件**，必须进日志环留痕（真板出问题时，那一行是"谁在什么时候敲过
//! reboot"的唯一现场）；重启命令三条依次试、失败逐条点名，不猜"哪条才该在"。

use super::super::*;

/// ctl.reboot 执行面：双重门（cfg(linux) 且 env `RR3_REBOOT_OK=1`）解锁才真跑
/// 重启命令，其余一律 Permission 拒；e2e 缺省路径恒拒。
pub(super) fn rr3_ctl_reboot() -> Result<Value, (Rr3StatusCode, String)> {
    match rr3_reboot_unlocked() {
        Some(how) => {
            rr3_log(&format!("ctl.reboot 执行面已解锁（{how}），发起系统重启"));
            rr3_reboot_run()
                .map(|()| json!({"reboot": true}))
                .map_err(|e| (Rr3StatusCode::Permission, format!("重启命令执行失败: {e}")))
        }
        None => {
            // 拒绝留痕（批1201）：本条臂的契约是"Permission 拒 + 日志点名"（见分派表
            // 注释），而实现只回了应答——"有人试图重启但被拒"在日志里完全不可见。
            // 重启是最高危动作，尝试本身就该留痕：真板出问题时，这一行是"谁在什么时候
            // 敲过 reboot"的唯一现场。文案带解锁开关名，读日志的人不用再翻代码。
            rr3_log(
                "ctl.reboot 被拒：执行面未解锁（需 cfg(linux) 且 env RR3_REBOOT_OK=1），未发起任何重启",
            );
            Err((
                Rr3StatusCode::Permission,
                "reboot 执行面未解锁（需 cfg(linux) 且 env RR3_REBOOT_OK=1，缺省恒拒）".to_string(),
            ))
        }
    }
}

/// reboot 执行面的解锁判定（0.0.4 批C）：`Some(解锁口径)` = cfg(linux) 且 env
/// `RR3_REBOOT_OK=1`；`None` = 缺省恒拒。口径文案只进日志——运维在 rrd 日志环
/// 里能看到"是谁解锁的"。为什么是双重门而不是单 cfg：ubuntu CI 的 e2e 也编译
/// linux 面，单 cfg 门会让测试进程拿到真重启能力；解锁旋钮留给装机环境
/// （rrd.service 注入 RR3_REBOOT_OK=1）。
fn rr3_reboot_unlocked() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    (std::env::var("RR3_REBOOT_OK").as_deref() == Ok("1")).then_some("cfg(linux) + RR3_REBOOT_OK=1")
}

/// 发起重启：systemd 轨走 `systemctl reboot`，Buildroot/BusyBox 轨回退
/// `/sbin/reboot`、`/bin/reboot`——同一内核动作，两条装机轨都可达。
/// 三条依次尝试，成功即返回；全失败点名每一条（不猜"哪条才该在"）。
fn rr3_reboot_run() -> Result<(), String> {
    const TRIES: [(&str, &[&str]); 3] = [
        ("systemctl", &["reboot"]),
        ("/sbin/reboot", &[]),
        ("/bin/reboot", &[]),
    ];
    let mut errs = Vec::new();
    for (cmd, args) in TRIES {
        match rr3_cmd_err(cmd, std::process::Command::new(cmd).args(args).status()) {
            Some(e) => errs.push(e),
            None => return Ok(()),
        }
    }
    Err(errs.join("; "))
}

/// 单条重启命令的结果 → 失败描述（成功返回 None）。
fn rr3_cmd_err(cmd: &str, st: std::io::Result<std::process::ExitStatus>) -> Option<String> {
    match st {
        Ok(st) if st.success() => None,
        Ok(st) => Some(format!("{cmd}: {st}")),
        Err(e) => Some(format!("{cmd}: {e}")),
    }
}

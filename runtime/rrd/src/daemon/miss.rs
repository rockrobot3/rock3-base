// SPDX-License-Identifier: Apache-2.0
//! boot 核对（批508 起点名，批520 改三分账）：spawn 成功 ≠ 模块已连上总线。
//!
//! 为什么需要：boot 队列的每一行只说明"进程起来了"（`spawn <名> pid=…`），模块
//! 是否真注册成另一行（`注册 <名> … boot_ms=…`）。两者之间没有任何判据——某个模块
//! 在 HAL/设备初始化里卡住（不连 socket）时，rrd 照常进入 accept 等待，日志里只有
//! 一条孤零零的 spawn 行，运维要逐行比对才发现少了谁。本模块在 boot 后一个宽限点
//! 做**一次**核对，以投递名单为分母点名三类缺口：从未入册（连不上/握手失败）、
//! 注册后失效（在册但已无活连接）、注册后显式退场（unregister，核对点不在册），
//! 并给 per-unit 日志目录。
//!
//! 为什么以投递名单为分母（批520）：旧读数用 `owned` 与 `modules` 做差，"注册成功
//! 后又死掉"的模块在收尸时被撤出 `owned`、条目留在 `modules`（Failed），于是差集
//! 为空、在册数变小，**没有任何一行点名它**，分母也随之丢失。名单是 boot 那一刻的
//! 定格，三分账的合计恒等于名单长度，读日志的人不必回溯 spawn 行去对账。
//!
//! 为什么一次而不是每拍：常驻重启（崩溃后被 supervisor 拉起）也会短暂出现"未注册"
//! 或"无活连接"，逐拍点名会把正常重启刷成告警；boot 卡住是**一次性**形态，宽限后
//! 点名一次即可定位。已注册模块后续失联属 watchdog 判死那一路的账。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::registry::{Rr3BootReadout, RrdRegistry};
use crate::{rr3_lock, rr3_log};

/// 宽限：`--pre-register-timeout-ms` ＋ 本值。连接注册的既有上界是前者（conn 层读超时），
/// 点名必须晚于它，否则会把"还在合法窗口内"报成卡住；再加 2s 留握手与首帧抖动。
/// 不另立魔法数：调前者，核对窗口跟着动（同一事实只有一个旋钮）。
pub(super) const RR3_BOOT_MISS_EXTRA_MS: u64 = 2_000;

/// 起一次性核对线程：宽限到点后读三分账并落日志（不常驻、不参与看门狗节拍）。
pub(crate) fn rr3_boot_miss_watch(
    shared: Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    bus_path: PathBuf,
    pre_register_timeout_ms: u64,
) {
    let grace = pre_register_timeout_ms.saturating_add(RR3_BOOT_MISS_EXTRA_MS);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(grace));
        // 目录取不到时点名行不得把它拼进路径位（批757）：旧实现把错误串塞进
        // `{dir}/<模块>.log`，渲染成"（日志目录取不到: …）/<模块>.log"的坏形。
        // 现在目录缺席单独一行，点名行只说"目录不可用"。
        let dir = match crate::rr3_log_dir_ensure(&bus_path) {
            Ok(d) => Some(d.display().to_string()),
            Err(e) => {
                rr3_log(&format!(
                    "boot 核对：per-unit 日志目录不可用（{e}）——点名行不含日志路径，崩溃现场查启动横幅与装配单"
                ));
                None
            }
        };
        rr3_boot_check(&shared, t0, dir.as_deref());
    });
}

/// 核对体：读三分账 → 渲染 → 逐行落盘。返回是否产出日志（单测直接调这个，不起线程）。
fn rr3_boot_check(shared: &Arc<Mutex<RrdRegistry>>, t0: Instant, dir: Option<&str>) -> bool {
    let Some(readout) = rr3_lock(shared).rr3_reg_boot_view() else {
        return false;
    };
    for line in rr3_boot_lines(&readout, dir, t0.elapsed().as_millis()) {
        rr3_log(&line);
    }
    true
}

/// 三类点名行各自成函数（批757）：行文案与"目录可用/不可用"的处置提示同源，
/// 主渲染只负责组装；把三段 match 留在 rr3_boot_lines 会把 CC 推过 8 的门。
fn rr3_boot_absent_line(names: &[String], log_at: Option<&str>, t_ms: u128) -> String {
    let tail = match log_at {
        Some(p) => format!("——先看 {p} 的 stderr，再查该模块的 HAL/设备初始化"),
        None => "——per-unit 日志目录不可用：先查启动横幅与装配单，再查该模块的 HAL/设备初始化"
            .to_string(),
    };
    format!(
        "boot 未注册点名: {} 已 spawn 但 {t_ms}ms 内未完成注册（连不上总线或握手失败）{tail}",
        names.join(", ")
    )
}

fn rr3_boot_dead_line(names: &[String], log_at: Option<&str>) -> String {
    let tail = match log_at {
        Some(p) => format!("——看同期的「判死/重启」行与 {p}"),
        None => "——看同期的「判死/重启」行".to_string(),
    };
    format!(
        "boot 注册后失效: {} 在核对点已无活连接（注册成功后崩溃或退场）{tail}",
        names.join(", ")
    )
}

fn rr3_boot_left_line(names: &[String], log_at: Option<&str>) -> String {
    let tail = match log_at {
        Some(p) => format!("——若属预期，检查该模块的退出判据；否则看 {p}"),
        None => "——若属预期，检查该模块的退出判据".to_string(),
    };
    format!(
        "boot 注册后已退场: {} 完成注册后显式退场（unregister），核对点不在册{tail}",
        names.join(", ")
    )
}

/// 渲染（纯函数）：缺口各一行，末尾恒有一行带分母的摘要——"没有点名行"由摘要
/// 闭合，而不是靠读者推断线程跑没跑。`t_ms` 是核对点相对 daemon 起点的毫秒；
/// `dir` 为 None（目录不可用）时点名行不拼路径，处置入口改指启动横幅与装配单。
fn rr3_boot_lines(r: &Rr3BootReadout, dir: Option<&str>, t_ms: u128) -> Vec<String> {
    let total = r.up + r.dead.len() + r.left.len() + r.absent.len();
    let log_at = dir.map(|d| format!("{d}/<模块>.log"));
    let mut out = Vec::new();
    if !r.absent.is_empty() {
        out.push(rr3_boot_absent_line(&r.absent, log_at.as_deref(), t_ms));
    }
    if !r.dead.is_empty() {
        out.push(rr3_boot_dead_line(&r.dead, log_at.as_deref()));
    }
    if !r.left.is_empty() {
        out.push(rr3_boot_left_line(&r.left, log_at.as_deref()));
    }
    let slow = if r.up > 0 {
        format!("最晚 boot_ms={}", r.max_ms)
    } else {
        "无模块在册".to_string()
    };
    out.push(format!(
        "boot 核对: {}/{total} 个模块在册（{slow}，核对点 t={t_ms}ms）——逐模块时刻看各自的「注册 … boot_ms=」行",
        r.up
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从未入册：点名列出名字，摘要给分母（读日志的人不必回溯 spawn 行）。
    #[test]
    fn lines_absent_named() {
        let r = Rr3BootReadout {
            up: 1,
            max_ms: 120,
            dead: Vec::new(),
            left: Vec::new(),
            absent: vec!["rr3-silent".into()],
        };
        let lines = rr3_boot_lines(&r, Some("/tmp/rr3-test.log"), 2_300);
        let joined = lines.join("\n");
        assert!(joined.contains("boot 未注册点名"), "{joined}");
        assert!(joined.contains("rr3-silent"), "{joined}");
        assert!(joined.contains("未完成注册"), "{joined}");
        assert!(joined.contains("1/2 个模块在册"), "{joined}");
    }

    /// 注册后失效：与"从未入册"分属两行——形态不同，处置入口也不同。
    #[test]
    fn lines_dead_named() {
        let r = Rr3BootReadout {
            up: 2,
            max_ms: 120,
            dead: vec!["rr3-gone".into()],
            left: Vec::new(),
            absent: Vec::new(),
        };
        let lines = rr3_boot_lines(&r, Some("/tmp/rr3-test.log"), 2_300);
        let joined = lines.join("\n");
        assert!(joined.contains("boot 注册后失效"), "{joined}");
        assert!(joined.contains("rr3-gone"), "{joined}");
        assert!(!joined.contains("未注册点名"), "两类别混行: {joined}");
        assert!(joined.contains("2/3 个模块在册"), "{joined}");
    }

    /// 注册后显式退场（批522）：单列一行，不得复用"未完成注册"——它完成过注册，
    /// 那句会把正常退场误报成启动故障。
    #[test]
    fn lines_left_named() {
        let r = Rr3BootReadout {
            up: 0,
            max_ms: 0,
            dead: Vec::new(),
            left: vec!["rr3-bye".into()],
            absent: Vec::new(),
        };
        let lines = rr3_boot_lines(&r, Some("/tmp/rr3-test.log"), 2_300);
        let joined = lines.join("\n");
        assert!(joined.contains("boot 注册后已退场"), "{joined}");
        assert!(joined.contains("rr3-bye"), "{joined}");
        assert!(!joined.contains("未注册点名"), "两类别混行: {joined}");
        assert!(joined.contains("0/1 个模块在册"), "{joined}");
    }

    /// 全齐：只出摘要一行，含在册数与最晚 boot_ms。
    #[test]
    fn lines_clean_summary() {
        let r = Rr3BootReadout {
            up: 2,
            max_ms: 120,
            dead: Vec::new(),
            left: Vec::new(),
            absent: Vec::new(),
        };
        let lines = rr3_boot_lines(&r, Some("/tmp/rr3-test.log"), 2_300);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("2/2 个模块在册"), "{}", lines[0]);
        assert!(lines[0].contains("最晚 boot_ms=120"), "{}", lines[0]);
    }

    /// 目录不可用（批757）：点名行不得把错误串拼进路径位；只说目录不可用，
    /// 处置入口指启动横幅与装配单（旧渲染是"（日志目录取不到: …）/<模块>.log"）。
    #[test]
    fn lines_no_dir_named() {
        let r = Rr3BootReadout {
            up: 0,
            max_ms: 0,
            dead: vec!["rr3-dead".into()],
            left: vec!["rr3-bye".into()],
            absent: vec!["rr3-silent".into()],
        };
        let lines = rr3_boot_lines(&r, None, 2_300);
        let joined = lines.join("\n");
        assert!(
            !joined.contains("/<模块>.log"),
            "目录缺席不得拼路径: {joined}"
        );
        assert!(joined.contains("日志目录不可用"), "{joined}");
        assert!(
            joined.contains("rr3-silent") && joined.contains("rr3-dead"),
            "{joined}"
        );
    }

    /// 无投递名单（空装配/后门路径）：不产出日志，避免噪声。
    #[test]
    fn check_none_without_cohort() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(100)));
        assert!(!rr3_boot_check(&shared, Instant::now(), None));
    }
}

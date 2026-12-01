// SPDX-License-Identifier: Apache-2.0
//! boot 未注册点名（批508）：spawn 成功 ≠ 模块已连上总线。
//!
//! 为什么需要：boot 队列的每一行只说明"进程起来了"（`spawn <名> pid=…`），模块
//! 是否真注册成另一行（`注册 <名> … boot_ms=…`）。两者之间没有任何判据——某个模块
//! 在 HAL/设备初始化里卡住（不连 socket）时，rrd 照常进入 accept 等待，日志里只有
//! 一条孤零零的 spawn 行，运维要逐行比对才发现少了谁。本模块在 boot 后一个宽限点
//! 做**一次**差集点名：owned（我起的）但不在册（没连上）的模块名一次列全，并给出
//! per-unit 日志目录——那是卡住模块自己的 stderr 落点。
//!
//! 为什么一次而不是每拍：常驻重启（崩溃后被 supervisor 拉起）也会短暂出现
//! "owned 但未注册"，逐拍点名会把正常重启刷成告警；boot 卡住是**一次性**形态，
//! 宽限后点名一次即可定位。已注册模块后续失联属 watchdog 判死那一路的账。
//!
//! 与点名成对的是**就绪摘要**（批513）：差集为空时打一行"在册数 ＋ 最晚 boot_ms"，
//! 否则"没有点名行"既可能是全齐、也可能是线程没跑——两点成对，读日志才闭合。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::registry::RrdRegistry;
use crate::{rr3_lock, rr3_log};

/// 宽限：`--pre-register-timeout-ms` ＋ 本值。连接注册的既有上界是前者（conn 层读超时），
/// 点名必须晚于它，否则会把"还在合法窗口内"报成卡住；再加 2s 留握手与首帧抖动。
/// 不另立魔法数：调前者，点名窗口跟着动（同一事实只有一个旋钮）。
pub(super) const RR3_BOOT_MISS_EXTRA_MS: u64 = 2_000;

/// 起一次性点名线程：宽限到点后查差集并点名（不常驻、不参与看门狗节拍）。
pub(crate) fn rr3_boot_miss_watch(
    shared: Arc<Mutex<RrdRegistry>>,
    t0: Instant,
    bus_path: PathBuf,
    pre_register_timeout_ms: u64,
) {
    let grace = pre_register_timeout_ms.saturating_add(RR3_BOOT_MISS_EXTRA_MS);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(grace));
        let dir = match crate::rr3_log_dir_ensure(&bus_path) {
            Ok(d) => d.display().to_string(),
            Err(e) => format!("（日志目录取不到: {e}）"),
        };
        if !rr3_boot_miss_note(&shared, t0, &dir) {
            rr3_boot_ready_note(&shared, t0);
        }
    });
}

/// 点名体：有差集就列全并给取证入口，返回是否点名（单测直接调这个，不起线程）。
fn rr3_boot_miss_note(shared: &Arc<Mutex<RrdRegistry>>, t0: Instant, dir: &str) -> bool {
    let missing = rr3_lock(shared).rr3_reg_missing();
    if missing.is_empty() {
        return false;
    }
    rr3_log(&format!(
        "boot 未注册点名: {} 已 spawn 但 {}ms 内未完成注册（连不上总线或握手失败）——先看 {dir}/<模块>.log 的 stderr，再查该模块的 HAL/设备初始化",
        missing.join(", "),
        t0.elapsed().as_millis()
    ));
    true
}

/// 就绪摘要（批513/515）：差集为空时打一行"在册数 + 最晚 boot_ms"。
///
/// 在册数只算 **owned**（rrd 起的模块）——外部自注册的观察者/探针不是 boot 的一部分，
/// 混进来会把数字读大（批515 收窄）。本行在**宽限点**打，不是就绪时刻——真正的
/// 逐模块时刻看各自的 `注册 <名> … boot_ms=` 行；本行只回答"我起的都上来了没有、
/// 最慢那个花了多久"。
fn rr3_boot_ready_note(shared: &Arc<Mutex<RrdRegistry>>, t0: Instant) -> bool {
    let Some((up, max_ms)) = rr3_lock(shared).rr3_reg_ready() else {
        return false;
    };
    rr3_log(&format!(
        "boot 核对: {up} 个模块在册（最晚 boot_ms={max_ms}，核对点 t={}ms）——逐模块时刻看各自的「注册 … boot_ms=」行",
        t0.elapsed().as_millis()
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 差集点名：owned 未注册才点名；注册或撤所有权后不点名。
    #[test]
    fn miss_note_once() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(100)));
        let t0 = Instant::now();
        rr3_lock(&shared).rr3_reg_own("rr3-missed");
        assert!(rr3_boot_miss_note(&shared, t0, "/tmp/rr3-test.log"));
        rr3_lock(&shared).rr3_reg_unown("rr3-missed");
        assert!(!rr3_boot_miss_note(&shared, t0, "/tmp/rr3-test.log"));
    }

    /// 点名不改变状态：调用前后差集一致（只读查询的判据）。
    #[test]
    fn miss_note_readonly() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(100)));
        rr3_lock(&shared).rr3_reg_own("rr3-a");
        let before = rr3_lock(&shared).rr3_reg_missing();
        rr3_boot_miss_note(&shared, Instant::now(), "/tmp/rr3-test.log");
        assert_eq!(before, rr3_lock(&shared).rr3_reg_missing());
    }

    /// 就绪摘要：空表不打（否则每次空装配都多一行噪声）。
    #[test]
    fn ready_note_empty() {
        let shared = Arc::new(Mutex::new(RrdRegistry::new(100)));
        assert!(!rr3_boot_ready_note(&shared, Instant::now()));
    }
}

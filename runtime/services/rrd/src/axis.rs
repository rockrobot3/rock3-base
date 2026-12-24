// SPDX-License-Identifier: Apache-2.0
//! 执行件档案装载器（`rock3-hardware/machines/axis/<machine>-<axis>.toml`）：行程的真值点。
//!
//! 本模块只做装载机制——白名单、全键必填、类型派发、外键对账、错误全收集；键级域界与
//! 自洽判据是策略，逐键写在 [`rr3_act_prof_parse`] 一处。角域 0..=180 这类器件事实不
//! 硬编码进装载器（文档示例值不进代码）。
//!
//! 读面走 `crate::read` 的带帽入口（批816）：档案体量不得决定装载内存峰值。
//!
//! 键真值源 = [`rr_hal_api::RR3_ACT_PROFILE_FIELDS`] 十四键词表（键名/值类型/读者三态
//! 一张表）：白名单、缺键点名、序列化键序都从本表走，不存在第二份键名。加键 = 词表
//! append + 装载侧同批，走契约级评审。
//! 载体语义：host 档写入复用 [`crate::counters::rr3_atomic_store`]（tmp → fsync →
//! rename），不出现第二条写路径；读侧 `NotFound` → `Ok(None)`（"无档案"是调用方裁决
//! 输入，机制不代言缺省），形状错 → `Err` 且不许覆盖（防"坏件被自愈覆盖"）。
//! 消费接线：boot 链扫 `axis/`，按 `RR3_HAL_PERIPH_AXIS` 消歧，恰一份与轴读数相等的
//! 档案才投影 `RR3_ACT_AXIS_STATE`（文本含 lo/hi/center，空 = 模块侧保守缺省）。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rr_hal_api::Rr3ActProfile;

use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

// 落盘序共享件随写盘面 unix 门（counters.rs re-export 同径，批N9 件一补钉）
#[cfg(unix)]
use crate::counters::rr3_atomic_store;

/// 一个轴的档案装载产物：装载域键 `pin`（F-4 外键，件五 boot 链拿它对
/// `[[pins]]` 的 pin_id）＋档案值面（`schema` 对账后不留存——只认 1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3AxisFile {
    pub pin: String,
    pub profile: Rr3ActProfile,
}

mod parse;

pub use parse::rr3_act_prof_parse;

/// 序列化：键序 = 十四键词表序（与 [`rr_hal_api::RR3_ACT_PROFILE_FIELDS`] 同序发射，测试
/// 钉死）。平表、无注释——档案是机器读写的数据（面板 / 标定写入面），词表
/// 注释归 rr-hal-api，这里不复制第二份。
pub fn rr3_act_prof_toml(file: &Rr3AxisFile) -> String {
    let p = &file.profile;
    let lines = [
        "schema = 1".to_string(),
        format!("pin = \"{}\"", file.pin),
        format!("center_deg = {}", p.center_deg),
        format!("lo_deg = {}", p.lo_deg),
        format!("hi_deg = {}", p.hi_deg),
        format!("dir_sign = {}", p.dir_sign),
        format!("slew_deg_s = {}", p.slew_deg_s),
        format!("settle_ms = {}", p.settle_ms),
        format!("hold = \"{}\"", p.hold.rr3_act_hold_name()),
        format!("current_ceil_ma = {}", p.current_ceil_ma),
        format!("warmup_ms = {}", p.warmup_ms),
        format!("hard_stop = \"{}\"", p.hard_stop.rr3_hard_stop_name()),
        format!("calibrated = {}", p.calibrated),
        format!("source = \"{}\"", p.source.rr3_act_source_name()),
    ];
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// 落盘：走 [`rr3_atomic_store`]（tmp 写全量 → fsync → rename）——§4.4 载体
/// 语义①"必须复用仓内那一份原子序，不许出现第二条写路径"。tmp 同名加
/// `.tmp` 后缀（counters 的 `counters.json.tmp` 同形）。消费面（产线写入
/// axis_write / 测试）随写盘面 unix 门（批N9 件一补钉，counters.rs 同径）。
#[cfg(unix)]
pub fn rr3_act_prof_store(path: &Path, file: &Rr3AxisFile) -> Result<(), String> {
    if !parse::rr3_pin_shape_ok(&file.pin) {
        return Err(format!(
            "pin = \"{}\" 含非法字符（只允许可打印 ASCII 且不含 '\"'/'\\\\'），拒绝落盘",
            file.pin
        ));
    }
    let body = rr3_act_prof_toml(file);
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    rr3_atomic_store(path, &PathBuf::from(os), body.as_bytes())
}

/// 启动/按需装载：`NotFound` → `Ok(None)`（"无档案"是调用方的裁决输入——机制
/// 不代言缺省）；其余读错 / 形状错 → `Err`（**不许覆盖**——坏档案上重写等于
/// 把病灶誊进下一轮，§4.4 载体语义①）。
pub fn rr3_act_profile_load(
    path: &Path,
    pin_ids: &BTreeSet<String>,
) -> Result<Option<Rr3AxisFile>, Vec<String>> {
    let Some(text) = rr3_axis_text_read(path)? else {
        return Ok(None);
    };
    rr3_act_prof_parse(&text, &path.display().to_string(), pin_ids).map(Some)
}

/// 读档案文本：`NotFound` 折 `None`（无档案），其余读错/超界/非 UTF-8 带因点名。
/// 超界不得折成"无档案"——那会把一个可查的坏档静默降级成保守缺省（批816）。
fn rr3_axis_text_read(path: &Path) -> Result<Option<String>, Vec<String>> {
    match rr3_text_read(path, RR3_TEXT_FILE_MAX) {
        Ok(t) => Ok(Some(t)),
        Err(e) => rr3_axis_read_miss(path, e),
    }
}

/// 读失败分流：`NotFound` 折"无档案"（None），其余带因点名。
fn rr3_axis_read_miss(path: &Path, e: std::io::Error) -> Result<Option<String>, Vec<String>> {
    if e.kind() == std::io::ErrorKind::NotFound {
        return Ok(None);
    }
    Err(vec![format!("读 {} 失败: {e}", path.display())])
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! 执行轴档案的装载解析（自 `axis.rs` 抽出，判据不变）：白名单、全键必填、类型
//! 派发、外键对账、错误全收集；键级域界与自洽判据逐键写在 [`super::rr3_act_prof_parse`]
//! 一处。键真值源 = [`rr_hal_api::RR3_ACT_PROFILE_FIELDS`] 十五键词表。

use std::collections::BTreeSet;

use rr_hal_api::{Rr3ActHardStop, Rr3ActHold, Rr3ActProfile, Rr3ActSource, RR3_ACT_PROFILE_FIELDS};

use super::Rr3AxisFile;

/// int 键取值＋域判一体（词表 kind = Int 的键走这里）：缺键静默置 `None`
/// （病灶已由 F-6 扫描点名，不重复报）；非整数形状与越域当场点名。键级域界
/// 是策略、由调用点显式给定——机制只有"在场才判、越域即红"这一条。
fn rr3_int_field(
    v: &toml::Value,
    errs: &mut Vec<String>,
    path: &str,
    key: &str,
    lo: i64,
    hi: i64,
) -> Option<i64> {
    let raw = v.get(key)?;
    let Some(n) = raw.as_integer() else {
        errs.push(format!("{path}: {key} 应为整数"));
        return None;
    };
    rr3_field_range(n, lo, hi, path, key, errs)
}

/// 键级域判：越域当场点名并弃值（域界由调用点给定）。
fn rr3_field_range(
    n: i64,
    lo: i64,
    hi: i64,
    path: &str,
    key: &str,
    errs: &mut Vec<String>,
) -> Option<i64> {
    if (lo..=hi).contains(&n) {
        return Some(n);
    }
    errs.push(format!("{path}: {key} = {n} 越域（合法域 {lo}..={hi}）"));
    None
}

/// text 键取值（词表 kind = Text 的键走这里）：非字符串形状当场点名置 `None`。
/// 词表内合法性（枚举词）由词键各自的 parse 面管，本函数不认词。
fn rr3_text_field<'a>(
    v: &'a toml::Value,
    errs: &mut Vec<String>,
    path: &str,
    key: &str,
) -> Option<&'a str> {
    let raw = v.get(key)?;
    let Some(s) = raw.as_str() else {
        errs.push(format!("{path}: {key} 应为字符串"));
        return None;
    };
    Some(s)
}

/// bool 键取值（词表 kind = Bool 的键走这里）：非布尔形状当场点名置 `None`。
fn rr3_bool_field(v: &toml::Value, errs: &mut Vec<String>, path: &str, key: &str) -> Option<bool> {
    let raw = v.get(key)?;
    let Some(b) = raw.as_bool() else {
        errs.push(format!("{path}: {key} 应为布尔"));
        return None;
    };
    Some(b)
}

/// 从档案文本装载一个轴（**机制面**：白名单 + F-6 全键必填 + 类型派发 + 外键
/// 对账 + 错误全收集）。`path` 只进错误点名文案。红 = 返回全量错误清单
/// （一次装载点名所有病灶，不挤牙膏）。
pub fn rr3_act_prof_parse(
    text: &str,
    path: &str,
    pin_ids: &BTreeSet<String>,
) -> Result<Rr3AxisFile, Vec<String>> {
    let mut errs: Vec<String> = Vec::new();
    let v: toml::Value = match text.parse() {
        Ok(v) => v,
        Err(e) => return Err(vec![format!("{path}: 不是合法 TOML: {e}")]),
    };
    let Some(table) = v.as_table() else {
        return Err(vec![format!(
            "{path}: 应为键值平表（十五键平铺，无嵌套小节）"
        )]);
    };
    rr3_axis_keys(path, table, &mut errs);
    let nums = rr3_axis_nums(&v, path, &mut errs);
    let words = rr3_axis_words(&v, path, &mut errs);
    let pin = rr3_axis_pin(&v, path, pin_ids, &mut errs);
    rr3_axis_window(path, &nums, &mut errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    // 判据全绿后十四键必在场：上面每个 None 分支都已同步点名——errs 空 ⟺ 全 Some。
    // B10：残留缺键按"内部不一致"折 Err 点名，不再 expect 崩溃（库不杀宿主）。
    rr3_axis_finish(&nums, &words, pin, path)
}

/// 判据全绿后的构造段：残留 None 按"内部不一致"折 Err 点名。
fn rr3_axis_finish(
    nums: &Rr3AxisNums,
    words: &Rr3AxisWords,
    pin: Option<String>,
    path: &str,
) -> Result<Rr3AxisFile, Vec<String>> {
    let Some(profile) = rr3_axis_build(nums, words) else {
        return Err(vec![format!(
            "{path}: 逐键判据全绿但十二键不全（判据与构造面不一致，内部缺陷）"
        )]);
    };
    let Some(pin) = pin else {
        return Err(vec![format!(
            "{path}: 逐键判据全绿但 pin 缺失（判据与构造面不一致，内部缺陷）"
        )]);
    };
    Ok(Rr3AxisFile { pin, profile })
}

/// 十二键构造（B10 自 act_prof_parse 抽出）：只做 Option 拼接，判据已在
/// 调用方逐键点名；返回 None 即判据面与构造面不一致（调用方折 Err 点名）。
fn rr3_axis_build(nums: &Rr3AxisNums, words: &Rr3AxisWords) -> Option<Rr3ActProfile> {
    let (center_deg, lo_deg, hi_deg, ui_at_rlo, ui_at_rhi) = rr3_axis_motion(nums)?;
    let (slew_deg_s, settle_ms, current_ceil_ma, warmup_ms) = rr3_axis_drive(nums)?;
    let (hold, hard_stop, calibrated, source) = rr3_axis_vocab(words)?;
    Some(Rr3ActProfile {
        center_deg,
        lo_deg,
        hi_deg,
        ui_at_rlo,
        ui_at_rhi,
        slew_deg_s,
        settle_ms,
        hold,
        current_ceil_ma,
        warmup_ms,
        hard_stop,
        calibrated,
        source,
    })
}

/// 行程五键（center/lo/hi/ui_at_rlo/ui_at_rhi）：只做 Option 拼接，域判据在调用方。
fn rr3_axis_motion(nums: &Rr3AxisNums) -> Option<(u16, u16, u16, i16, i16)> {
    Some((
        nums.center? as u16,
        nums.lo? as u16,
        nums.hi? as u16,
        nums.ui_rlo? as i16,
        nums.ui_rhi? as i16,
    ))
}

/// 驱动四键（slew/settle/ceil/warmup）：只做 Option 拼接，域判据在调用方。
fn rr3_axis_drive(nums: &Rr3AxisNums) -> Option<(u16, u32, u16, u32)> {
    Some((
        nums.slew? as u16,
        nums.settle? as u32,
        nums.ceil_ma? as u16,
        nums.warmup? as u32,
    ))
}

/// 词键四键（hold/hard_stop/calibrated/source）：只做 Option 拼接，词表判据在调用方。
fn rr3_axis_vocab(
    words: &Rr3AxisWords,
) -> Option<(Rr3ActHold, Rr3ActHardStop, bool, Rr3ActSource)> {
    Some((
        words.hold?,
        words.hard_stop?,
        words.calibrated?,
        words.source?,
    ))
}

/// 白名单 + F-6 全键必填：词表外键点名、词表内键登记、随后反向扫缺键
fn rr3_axis_keys(path: &str, table: &toml::value::Table, errs: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    for k in table.keys() {
        if RR3_ACT_PROFILE_FIELDS.iter().any(|f| f.key == k) {
            seen.insert(k.as_str());
        } else {
            errs.push(format!(
                "{path}: 未知键 {k}（十五键词表见 rr-hal-api RR3_ACT_PROFILE_FIELDS，加键走契约级评审）"
            ));
        }
    }
    rr3_axis_missing(path, &seen, errs);
}

fn rr3_axis_missing(path: &str, seen: &BTreeSet<&str>, errs: &mut Vec<String>) {
    for f in RR3_ACT_PROFILE_FIELDS {
        if !seen.contains(f.key) {
            errs.push(format!(
                "{path}: 缺键 {}（F-6：全键必填，\"合法不适用\"必须显式写，留空即红）",
                f.key
            ));
        }
    }
}

/// 数值键解析产物（None = 缺键/形状错/越域，病灶已进 errs）
struct Rr3AxisNums {
    center: Option<i64>,
    lo: Option<i64>,
    hi: Option<i64>,
    ui_rlo: Option<i64>,
    ui_rhi: Option<i64>,
    slew: Option<i64>,
    settle: Option<i64>,
    warmup: Option<i64>,
    ceil_ma: Option<i64>,
}

/// 键级域判据（策略逐键显式）：schema 只认 1；行程键进 u16；规范角端点进 i16
/// 且两端不得相等（退化映射单独点名）；slew/电流上限须正；ms 键进 u32。
fn rr3_axis_nums(v: &toml::Value, path: &str, errs: &mut Vec<String>) -> Rr3AxisNums {
    let _ = rr3_int_field(v, errs, path, "schema", 1, 1);
    let center = rr3_int_field(v, errs, path, "center_deg", 0, i64::from(u16::MAX));
    let lo = rr3_int_field(v, errs, path, "lo_deg", 0, i64::from(u16::MAX));
    let hi = rr3_int_field(v, errs, path, "hi_deg", 0, i64::from(u16::MAX));
    let ui_rlo = rr3_int_field(
        v,
        errs,
        path,
        "ui_at_rlo",
        i64::from(i16::MIN),
        i64::from(i16::MAX),
    );
    let ui_rhi = rr3_int_field(
        v,
        errs,
        path,
        "ui_at_rhi",
        i64::from(i16::MIN),
        i64::from(i16::MAX),
    );
    rr3_axis_ui_check(path, ui_rlo, ui_rhi, errs);
    let slew = rr3_int_field(v, errs, path, "slew_deg_s", 1, i64::from(u16::MAX));
    let settle = rr3_int_field(v, errs, path, "settle_ms", 0, i64::from(u32::MAX));
    let warmup = rr3_int_field(v, errs, path, "warmup_ms", 0, i64::from(u32::MAX));
    let ceil_ma = rr3_int_field(v, errs, path, "current_ceil_ma", 1, i64::from(u16::MAX));
    Rr3AxisNums {
        center,
        lo,
        hi,
        ui_rlo,
        ui_rhi,
        slew,
        settle,
        warmup,
        ceil_ma,
    }
}

/// 规范角映射自洽：raw 两端对应的逻辑角不得相等（退化映射 = 物理矛盾）。
fn rr3_axis_ui_check(path: &str, ui_rlo: Option<i64>, ui_rhi: Option<i64>, errs: &mut Vec<String>) {
    if let (Some(a), Some(b)) = (ui_rlo, ui_rhi) {
        if a == b {
            errs.push(format!(
                "{path}: ui_at_rlo = ui_at_rhi = {a}（退化规范角映射，物理矛盾）"
            ));
        }
    }
}

/// 文本/布尔词键解析产物（None = 缺键/形状错/词表外，病灶已进 errs）
struct Rr3AxisWords {
    hold: Option<Rr3ActHold>,
    hard_stop: Option<Rr3ActHardStop>,
    source: Option<Rr3ActSource>,
    calibrated: Option<bool>,
}

/// 词键走在册词表解析：词形真值在 rr-hal-api 各 enum 的 impl，此处不认第二份
fn rr3_axis_words(v: &toml::Value, path: &str, errs: &mut Vec<String>) -> Rr3AxisWords {
    Rr3AxisWords {
        hold: rr3_axis_hold(v, path, errs),
        hard_stop: rr3_axis_stop(v, path, errs),
        source: rr3_axis_src(v, path, errs),
        calibrated: rr3_bool_field(v, errs, path, "calibrated"),
    }
}

/// hold 词族：只认 hold | release。
fn rr3_axis_hold(v: &toml::Value, path: &str, errs: &mut Vec<String>) -> Option<Rr3ActHold> {
    let s = rr3_text_field(v, errs, path, "hold")?;
    let Some(h) = Rr3ActHold::rr3_act_hold_parse(s) else {
        errs.push(format!(
            "{path}: hold = \"{s}\" 不在册（只认 hold | release）"
        ));
        return None;
    };
    Some(h)
}

/// hard_stop 词族：只认 unknown | yes | no。
fn rr3_axis_stop(v: &toml::Value, path: &str, errs: &mut Vec<String>) -> Option<Rr3ActHardStop> {
    let s = rr3_text_field(v, errs, path, "hard_stop")?;
    let Some(h) = Rr3ActHardStop::rr3_hard_stop_parse(s) else {
        errs.push(format!(
            "{path}: hard_stop = \"{s}\" 不在册（只认 unknown | yes | no）"
        ));
        return None;
    };
    Some(h)
}

/// source 词族：只认 manual | fixture | openloop-recover | stall-search。
fn rr3_axis_src(v: &toml::Value, path: &str, errs: &mut Vec<String>) -> Option<Rr3ActSource> {
    let s = rr3_text_field(v, errs, path, "source")?;
    let Some(src) = Rr3ActSource::rr3_act_source_parse(s) else {
        errs.push(format!(
            "{path}: source = \"{s}\" 不在册（只认 manual | fixture | openloop-recover | stall-search）"
        ));
        return None;
    };
    Some(src)
}

/// pin 标识形制字节：可打印 ASCII 且不含 `"`/`\`（档案按 TOML 基本串直写）。
fn rr3_pin_byte(b: u8) -> bool {
    b.is_ascii_graphic() && !matches!(b, b'"' | b'\\')
}

/// pin 标识形制：非空、≤128、可打印 ASCII 且不含 `"`/`\`——序列化面按 TOML
/// 基本串直写，形制先门防引号/反斜杠/换行破档或注入键行。
pub(super) fn rr3_pin_shape_ok(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(rr3_pin_byte)
}

/// pin 外键对账（F-4）：档案外键与 [pins] 的 pin_id 集必须对账
fn rr3_axis_pin(
    v: &toml::Value,
    path: &str,
    pin_ids: &BTreeSet<String>,
    errs: &mut Vec<String>,
) -> Option<String> {
    let s = rr3_text_field(v, errs, path, "pin")?;
    if !rr3_pin_shape_ok(s) {
        errs.push(format!(
            "{path}: pin = \"{s}\" 含非法字符（只允许可打印 ASCII 且不含 '\"'/'\\\\'）"
        ));
        return None;
    }
    if pin_ids.contains(s) {
        return Some(s.to_string());
    }
    errs.push(format!(
        "{path}: pin = \"{s}\" 未命中 [pins] 的 pin_id 集（F-4：档案外键与绑定必须对账）"
    ));
    None
}

/// 自洽判据（§4.4）：行程窗口必须包住中位锚——lo < center < hi（三键在场才判）
fn rr3_axis_window(path: &str, nums: &Rr3AxisNums, errs: &mut Vec<String>) {
    if let (Some(lo), Some(center), Some(hi)) = (nums.lo, nums.center, nums.hi) {
        rr3_window_check(path, lo, center, hi, errs);
    }
}

fn rr3_window_check(path: &str, lo: i64, center: i64, hi: i64, errs: &mut Vec<String>) {
    if !(lo < center && center < hi) {
        errs.push(format!(
            "{path}: 行程窗口自洽破：lo_deg = {lo}, center_deg = {center}, hi_deg = {hi}（须 lo < center < hi）"
        ));
    }
}

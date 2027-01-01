// SPDX-License-Identifier: Apache-2.0
//! axis 单测（文件头：本文件只放测试，生产面在 `axis.rs`）。
//!
//! 拆分动因：`axis.rs` 591 行、距 600 行门只剩个位数余量，先把测试面搬出。

use std::path::PathBuf;

use rr_hal_api::{Rr3ActHardStop, Rr3ActHold, Rr3ActSource, RR3_ACT_PROFILE_FIELDS};

use super::*;

fn tmpdir(tag: &str) -> PathBuf {
    crate::test_fixtures::tmpdir_ns("rrd-axis-t-", tag)
}

/// §4.4 示例档（pan 轴）：全部判据走绿的正例基底
fn sample_text() -> String {
    crate::test_fixtures::axis_sample_text(90, "unknown", false) + "\n"
}

fn sample_pin_ids() -> BTreeSet<String> {
    ["act.axis.pwm.pan", "act.axis.pwm.tilt"]
        .into_iter()
        .map(String::from)
        .collect()
}

/// 解析 → 逐键值面断言；序列化键序 = 词表序；再装载 round-trip 逐键相等
#[test]
fn parse_trip_order() {
    let f =
        rr3_act_prof_parse(&sample_text(), "axis.toml", &sample_pin_ids()).expect("示例档应全绿");
    assert_eq!(f.pin, "act.axis.pwm.pan");
    let p = &f.profile;
    assert_eq!((p.center_deg, p.lo_deg, p.hi_deg), (90, 60, 120));
    assert_eq!((p.ui_at_rlo, p.ui_at_rhi), (60, 120));
    assert_eq!(p.slew_deg_s, 100);
    assert_eq!(p.settle_ms, 200);
    assert_eq!(p.hold, Rr3ActHold::Release);
    assert_eq!(p.current_ceil_ma, 750);
    assert_eq!(p.warmup_ms, 0);
    assert_eq!(p.hard_stop, Rr3ActHardStop::Unknown);
    assert!(!p.calibrated);
    assert_eq!(p.source, Rr3ActSource::Manual);

    let text = rr3_act_prof_toml(&f);
    let keys: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split('=').next())
        .map(|k| k.trim())
        .collect();
    let vocab: Vec<&str> = RR3_ACT_PROFILE_FIELDS.iter().map(|f| f.key).collect();
    assert_eq!(keys, vocab, "发射键序必须与十五键词表同序");
    let f2 = rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect("回读应全绿");
    assert_eq!(f2, f, "round-trip 逐键一致");
}

/// 未知键 + 缺键同批全数点名（错误全收集，不挤牙膏；F-6 留空即红）
#[test]
fn unknown_collected() {
    let mut lines: Vec<String> = sample_text().lines().map(String::from).collect();
    lines.push("extra_key = 1".to_string());
    let idx = lines
        .iter()
        .position(|l| l.starts_with("calibrated"))
        .unwrap();
    lines.remove(idx);
    let errs = rr3_act_prof_parse(&lines.join("\n"), "axis.toml", &sample_pin_ids())
        .expect_err("未知键 + 缺键应全数点名");
    assert_eq!(errs.len(), 2, "错误全收集：{errs:?}");
    assert!(errs.iter().any(|e| e.contains("未知键 extra_key")));
    assert!(errs.iter().any(|e| e.contains("缺键 calibrated")));
}

/// pin 外键未命中 [pins] 的 pin_id 集（F-4：档案与绑定之间必须有外键）
#[test]
fn pin_key_miss_red() {
    let text = sample_text().replace("act.axis.pwm.pan", "act.axis.pwm.unknown");
    let errs =
        rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("外键未命中应红");
    assert_eq!(errs.len(), 1);
    assert!(
        errs[0].contains("pin = \"act.axis.pwm.unknown\"") && errs[0].contains("F-4"),
        "{errs:?}"
    );
}

/// pin 形制门：序列化按 TOML 基本串直写，含引号/反斜杠/换行/空白的 pin 在装载
/// 与落盘两处都拒（防破档或注入键行）。
#[test]
fn pin_shape_rej() {
    for bad in [
        "act.axis.\"x",
        "act.axis.\\x",
        "act.axis.\nx",
        "act axis",
        "",
    ] {
        assert!(!super::parse::rr3_pin_shape_ok(bad), "{bad:?} 应拒");
    }
    assert!(super::parse::rr3_pin_shape_ok("act.axis.pwm.pan"));
    assert!(super::parse::rr3_pin_shape_ok("act.led.gpio"));
    let ids: BTreeSet<String> = ["act.axis.\"x".to_string()].into_iter().collect();
    let text = sample_text().replace("pin = \"act.axis.pwm.pan\"", "pin = \"act.axis.\\\"x\"");
    let errs = rr3_act_prof_parse(&text, "axis.toml", &ids).expect_err("含引号 pin 应拒");
    assert!(errs.iter().any(|e| e.contains("非法字符")), "{errs:?}");
}

/// 落盘面同门：程序构造的坏 pin 不经装载也不得写出半截坏档。
#[cfg(unix)]
#[test]
fn pin_shape_store_rej() {
    let mut f = rr3_act_prof_parse(&sample_text(), "axis.toml", &sample_pin_ids()).expect("示例档");
    f.pin = "act.\"x".to_string();
    let path = tmpdir("pin-store").join("bad.toml");
    let e = rr3_act_prof_store(&path, &f).expect_err("坏 pin 落盘应拒");
    assert!(e.contains("非法字符") && e.contains("拒绝落盘"), "{e}");
    assert!(!path.exists(), "坏 pin 不得产生档案文件");
}

/// schema 版本对账：只认 1，升版走契约级评审
#[test]
fn schema_mismatch_red() {
    let text = sample_text().replace("schema = 1", "schema = 2");
    let errs =
        rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("schema 版本不对应红");
    assert_eq!(errs.len(), 1);
    assert!(errs[0].contains("schema"), "{errs:?}");
}

/// 行程窗口自洽判据：须严格 lo < center < hi（lo == center 也破）
#[test]
fn window_self_red() {
    let text = sample_text().replace("lo_deg = 60", "lo_deg = 90");
    let errs =
        rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("行程窗口自洽破应红");
    assert!(errs[0].contains("行程窗口自洽破"), "{errs:?}");
}

/// 规范角两端相等是退化映射（单独点名）；ui_at_rlo 越 i16 域点名
#[test]
fn ui_map_out_red() {
    let text = sample_text().replace("ui_at_rhi = 120", "ui_at_rhi = 60");
    let errs =
        rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("退化规范角应红");
    assert!(errs[0].contains("退化规范角映射"), "{errs:?}");
    let text = sample_text().replace("ui_at_rlo = 60", "ui_at_rlo = 40000");
    let errs = rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("越域应红");
    assert!(
        errs[0].contains("ui_at_rlo") && errs[0].contains("越域"),
        "{errs:?}"
    );
}

/// 词键词表外即红（hold 词形真值在 rr-hal-api，装载侧不认第二份）
#[test]
fn hold_word_out_red() {
    let text = sample_text().replace("hold = \"release\"", "hold = \"auto\"");
    let errs = rr3_act_prof_parse(&text, "axis.toml", &sample_pin_ids()).expect_err("词表外应红");
    assert!(errs[0].contains("hold = \"auto\" 不在册"), "{errs:?}");
}

/// 落盘 → 读回 round-trip；原子写序走完不得留 tmp 残留
#[cfg(unix)]
#[test]
fn store_tmp_leftover() {
    let dir = tmpdir("round");
    let path = dir.join("pan.toml");
    let f = rr3_act_prof_parse(&sample_text(), "axis.toml", &sample_pin_ids()).unwrap();
    rr3_act_prof_store(&path, &f).expect("落盘应成功");
    assert!(
        !dir.join("pan.toml.tmp").exists(),
        "原子写序走完不得留 tmp 残留"
    );
    let loaded = rr3_act_profile_load(&path, &sample_pin_ids())
        .expect("读回应全绿")
        .expect("刚写完的档案必在场");
    assert_eq!(loaded, f);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 固定 `.tmp` 残留目录不得卡死档案落盘（S49-457）
#[cfg(unix)]
#[test]
fn store_stale_tmp_dir() {
    let dir = tmpdir("stale");
    let path = dir.join("pan.toml");
    std::fs::create_dir(dir.join("pan.toml.tmp")).unwrap();
    let f = rr3_act_prof_parse(&sample_text(), "axis.toml", &sample_pin_ids()).unwrap();
    rr3_act_prof_store(&path, &f).expect("残留目录不得卡死落盘");
    let loaded = rr3_act_profile_load(&path, &sample_pin_ids())
        .unwrap()
        .unwrap();
    assert_eq!(loaded, f);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超界档案按坏档拒，不得折成"无档案"（批816：装载内存不由文件体量决定，
/// 也不许把可查的坏档静默降级成保守缺省）
#[test]
fn load_oversize_rej() {
    let dir = tmpdir("oversize");
    let path = dir.join("pan.toml");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(&path, big).unwrap();
    let errs = rr3_act_profile_load(&path, &sample_pin_ids()).expect_err("超界档案必须拒");
    assert!(errs.iter().any(|e| e.contains("过大")), "{errs:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 无档案 = None（机制不代言缺省）；坏件 = Err 且字节不动（不许覆盖）
#[test]
fn load_miss_overwrite() {
    let dir = tmpdir("broken");
    let path = dir.join("pan.toml");
    assert_eq!(
        rr3_act_profile_load(&path, &sample_pin_ids()).unwrap(),
        None,
        "无档案 = None"
    );
    std::fs::write(&path, "schema = 1\npin = \"x\"\n").unwrap();
    let before = std::fs::read(&path).unwrap();
    let errs = rr3_act_profile_load(&path, &sample_pin_ids()).expect_err("坏件应红");
    assert!(errs.iter().any(|e| e.contains("缺键")), "{errs:?}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "装载失败不得动文件");
    let _ = std::fs::remove_dir_all(&dir);
}

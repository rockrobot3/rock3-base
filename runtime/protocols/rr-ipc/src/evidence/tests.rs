// SPDX-License-Identifier: Apache-2.0
//! 证据引用校验单测：形制/存在/frontmatter/头块截断与 UTF-8 边界（自 `evidence.rs` 拆出）。

use super::*;
use std::fs;

/// 测试容器根：temp_dir 下按进程 id + 用例名隔离，尾夹具手清（与 uds.rs
/// 测试同范式，本 crate dev-dependencies 保持为零）。
fn ut_root(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rr3_evidence_ut_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("对拍")).expect("造形态目录");
    dir
}

fn ut_write(root: &Path, reference: &str, body: &str) {
    let path = root.join(format!("{reference}.md"));
    fs::write(path, body).expect("写证据文件");
}

const GOOD_FM: &str = "+++\nform = \"对拍\"\nslot_or_role = \"power.rail\"\nmethod = \"万用表实测与面板读数对拍\"\nconclusion = \"severe_mv=3300 与实测一致\"\ndate = \"2026-10-19\"\nrecorder = \"lei_huang\"\n+++\n\n正文。\n";

#[test]
fn ref_ok_four_digits() {
    assert!(rr3_evidence_ref_ok("对拍/0001"));
    assert!(rr3_evidence_ref_ok("实测/9999"));
    assert!(!rr3_evidence_ref_ok("对拍/0001/x"), "编号段含斜杠红");
    assert!(!rr3_evidence_ref_ok("对拍/001"), "三位编号红");
    assert!(!rr3_evidence_ref_ok("对拍/00001"), "五位编号红");
    assert!(!rr3_evidence_ref_ok("对拍/00a1"), "编号含字母红");
    assert!(!rr3_evidence_ref_ok("对拍/0000"), "0000 不占号红");
    assert!(!rr3_evidence_ref_ok("对拍0001"), "缺斜杠红");
    assert!(!rr3_evidence_ref_ok("/0001"), "形态段空红");
    assert!(!rr3_evidence_ref_ok("对 拍/0001"), "形态段含空白红");
    assert!(
        !rr3_evidence_ref_ok("../0001"),
        "形态段 .. 红（越出证据容器）"
    );
    assert!(!rr3_evidence_ref_ok("./0001"), "形态段 . 红");
    assert!(!rr3_evidence_ref_ok("a\\b/0001"), "形态段含反斜杠红");
    assert!(!rr3_evidence_ref_ok("C:/0001"), "形态段含盘符冒号红");
    assert!(!rr3_evidence_ref_ok("对拍/"), "编号段空红");
    assert!(!rr3_evidence_ref_ok("对拍"), "整体缺编号红");
    assert!(
        !rr3_evidence_ref_ok("a\"b/0001"),
        "形态段含双引号红（装配单双引号串不可往返）"
    );
    assert!(!rr3_evidence_ref_ok("a\u{1}b/0001"), "形态段含控制字符红");
}

#[test]
fn verify_passes_file() {
    let root = ut_root("pass");
    ut_write(&root, "对拍/0001", GOOD_FM);
    assert_eq!(rr3_evidence_verify(&root, "对拍/0001"), Ok(()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verify_rej_miss_name() {
    let root = ut_root("missing");
    let e = rr3_evidence_verify(&root, "对拍/0001").expect_err("文件不存在必须红");
    assert!(e.contains("读不到"), "文案点名读不到: {e}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verify_rej_mismatch() {
    let root = ut_root("form_mismatch");
    // 文件在 实测/ 下但 form 写"对拍"——搬家不改 form 即红
    fs::create_dir_all(root.join("实测")).expect("造第二形态目录");
    ut_write(&root, "实测/0001", GOOD_FM);
    let e = rr3_evidence_verify(&root, "实测/0001").expect_err("form 与目录不一致必须红");
    assert!(e.contains("不一致"), "文案点名不一致: {e}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verify_bad_variants() {
    let root = ut_root("bad_fm");
    // 缺必填键
    ut_write(
        &root,
        "对拍/0001",
        &GOOD_FM.replace("recorder = \"lei_huang\"\n", ""),
    );
    assert!(rr3_evidence_verify(&root, "对拍/0001")
        .expect_err("缺键必须红")
        .contains("缺必填键"),);
    // 未知键
    ut_write(
        &root,
        "对拍/0002",
        &GOOD_FM.replace("+++\n", "+++\nextra = \"x\"\n"),
    );
    assert!(rr3_evidence_verify(&root, "对拍/0002")
        .expect_err("未知键必须红")
        .contains("未知键"),);
    // 无 frontmatter 定界
    ut_write(&root, "对拍/0003", "纯正文，没有 frontmatter。\n");
    assert!(rr3_evidence_verify(&root, "对拍/0003")
        .expect_err("缺定界必须红")
        .contains("+++"),);
    // 缺收界
    ut_write(&root, "对拍/0004", &GOOD_FM.replace("+++\n\n正文。\n", ""));
    assert!(rr3_evidence_verify(&root, "对拍/0004")
        .expect_err("缺收界必须红")
        .contains("收界"),);
    // 值不含引号
    ut_write(
        &root,
        "对拍/0005",
        &GOOD_FM.replace("form = \"对拍\"", "form = 对拍"),
    );
    assert!(rr3_evidence_verify(&root, "对拍/0005")
        .expect_err("值缺引号必须红")
        .contains("双引号"),);
    // 重复键（同键只许声明一次，首值不得遮蔽重复声明）
    ut_write(
        &root,
        "对拍/0006",
        &GOOD_FM.replace("date =", "form = \"对拍\"\ndate ="),
    );
    assert!(rr3_evidence_verify(&root, "对拍/0006")
        .expect_err("重复键必须红")
        .contains("重复键"),);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verify_rej_fs() {
    let root = ut_root("bad_ref");
    ut_write(&root, "对拍/0001", GOOD_FM);
    // 形制不合的引用直接拒，文案不提文件——形制这道门在查文件之前
    let e = rr3_evidence_verify(&root, "对拍/1").expect_err("三位编号必须红");
    assert!(e.contains("形制"), "文案点名形制: {e}");
    let _ = fs::remove_dir_all(&root);
}

/// 正文不参与校验（批820）：frontmatter 之后的超长正文不整读、不拒。
#[test]
fn head_read_body_free() {
    let root = ut_root("long_body");
    let body = "正文。".repeat(8000);
    ut_write(&root, "对拍/0001", &format!("{GOOD_FM}{body}"));
    assert_eq!(rr3_evidence_verify(&root, "对拍/0001"), Ok(()));
    let _ = fs::remove_dir_all(&root);
}

/// frontmatter 未在头块内收界即红（批820）：超长头块按"缺收界"点名，
/// 读取不随文件体量增长。
#[test]
fn head_over_max_rej() {
    let root = ut_root("long_head");
    let text = format!("+++\n{}form = \"对拍\"\n+++\n", "\n".repeat(9000));
    ut_write(&root, "对拍/0001", &text);
    let e = rr3_evidence_verify(&root, "对拍/0001").expect_err("超长 frontmatter 必须红");
    assert!(e.contains("收界"), "文案点名缺收界: {e}");
    let _ = fs::remove_dir_all(&root);
}

/// 截断点落在多字节字符中间（无换行）：须回退到 UTF-8 字符边界后按
/// "缺收界"点名，不得误报"非 UTF-8"。
#[test]
fn head_cut_utf8_bound() {
    let root = ut_root("cut_utf8");
    let text = format!("+++\n{}", "中".repeat(3000));
    ut_write(&root, "对拍/0001", &text);
    let e = rr3_evidence_verify(&root, "对拍/0001").expect_err("超长无换行头块必须红");
    assert!(e.contains("收界"), "应点名缺收界而非编码错: {e}");
    assert!(!e.contains("非 UTF-8"), "不得把字符切半误报非 UTF-8: {e}");
    let _ = fs::remove_dir_all(&root);
}

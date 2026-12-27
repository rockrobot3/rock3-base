// SPDX-License-Identifier: Apache-2.0
//! domain 写口 execute 层：拒面与边界用例（零字节落盘、判据点名、超界、型不配）。
//!
//! 夹具与放行/应用组共用 `execute_tests.rs` 的单份（`use super::*`）；拆分只挪位置，
//! 每条用例的判据与断言逐字不变。

use super::*;

/// 红一：无确认拒——confirm 缺/false 一律 Permission，零字节落盘
#[cfg(unix)]
#[test]
fn rej_writes_nothing() {
    let fx = fixture();
    let before = std::fs::read_to_string(&fx.paths.profile).unwrap();
    let mut p = rr3_write_parse(&params_armed_true()).unwrap();
    p.confirm = None;
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("无确认必须拒");
    assert_eq!(code, Rr3StatusCode::Permission);
    assert!(msg.contains("二次确认"), "{msg}");
    let after = std::fs::read_to_string(&fx.paths.profile).unwrap();
    assert_eq!(before, after, "拒写零字节落盘");
}

/// 边界：固定临时名残留（目录）不得卡死写口（S49-456）——候选档与备份
/// 临时件均须唯一名，旧实现 stage_excl 删不掉目录即 create_new 失败。
#[cfg(unix)]
#[test]
fn stale_tmp_dir_ignored() {
    let fx = fixture();
    write_evidence(&fx.dir, "实测", 1);
    std::fs::create_dir_all(fx.paths.profile.with_file_name("test.tmp-write.toml")).unwrap();
    std::fs::create_dir_all(fx.dir.join("rock3-profiles/test.toml.tmp-bak")).unwrap();
    let mut p = rr3_write_parse(&json!({
        "target": "domain", "name": "rail5v", "key": "severe_mv",
        "value": 4300, "evidence": "实测/0001"
    }))
    .unwrap();
    p.confirm = Some(true);
    let v = rr3_write_execute(&fx.paths, &p).expect("残留目录不得卡死写口");
    assert_eq!(v["new"], 4300);
    let after = std::fs::read_to_string(&fx.paths.profile).unwrap();
    assert!(after.contains("severe_mv = 4300"), "{after}");
}

/// 红二：证据引用非法拒写——形制坏/文件缺都拒，零字节落盘
#[cfg(unix)]
#[test]
fn rej_bad_nothing() {
    let fx = fixture();
    let before = std::fs::read_to_string(&fx.paths.profile).unwrap();
    // 文件缺（形制合法但四道核第二道红）
    let mut p = rr3_write_parse(&params_armed_true()).unwrap();
    p.confirm = Some(true);
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("证据缺必须拒");
    assert_eq!(code, Rr3StatusCode::Permission);
    assert!(msg.contains("证据引用核验不过"), "{msg}");
    // 形制坏
    let mut p = rr3_write_parse(&json!({
        "target": "domain", "name": "rail5v", "key": "armed",
        "value": true, "evidence": "not-a-ref"
    }))
    .unwrap();
    p.confirm = Some(true);
    let (code, _) = rr3_write_execute(&fx.paths, &p).expect_err("形制坏必须拒");
    assert_eq!(code, Rr3StatusCode::Permission);
    assert_eq!(
        before,
        std::fs::read_to_string(&fx.paths.profile).unwrap(),
        "两次拒写零字节落盘"
    );
}

/// axis 写口键不变式（与 domain 同口径）：key 与 target 不配必须 Invalid 拒，
/// 不得静默把别的键写成 current_ceil_ma。
#[cfg(unix)]
#[test]
fn plan_rej_axis_key() {
    let fx = fixture();
    let p = Rr3DomainWriteParams {
        target: Rr3WriteTarget::Axis,
        name: "pan".to_string(),
        key: "severe_mv".to_string(),
        value: Rr3WriteValue::Num(1),
        evidence: Some("对拍/0001".to_string()),
        confirm: Some(true),
        expected: None,
    };
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("axis 键不配必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("current_ceil_ma"), "{msg}");
}

/// 键/值型不配（B39 审计）：参数结构破损落成 Invalid 拒，不再 panic——
/// 正常路径由 parse 层白名单拦在前面，本用例钉的是拒面表达方式：写面住在
/// 守护线程里，panic = 断连接、丢应答。
#[cfg(unix)]
#[test]
fn plan_rej_key_panic() {
    let fx = fixture();
    let dom = crate::profile::Rr3Domain {
        armed: false,
        severe_mv: 4400,
        ..Default::default()
    };
    let p = Rr3DomainWriteParams {
        target: Rr3WriteTarget::Domain,
        name: "rail5v".to_string(),
        key: "nominal_mv".to_string(),
        value: Rr3WriteValue::Num(1),
        evidence: None,
        confirm: Some(true),
        expected: None,
    };
    let (code, msg) = rr3_domain_plan(&fx.paths, &p, &dom).expect_err("白名单外组合必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("不配"), "{msg}");
}

/// 红三：手术后装载预核不过拒落盘——未标定域（sense=none、max_age_ms=0）
/// 武装即撞装载链 ⑥-c：写口证据门过 ≠ 预核免（双门串联），tmp 产物零字节
/// 进正档、旧档原封。mild>severe 次序判据归批N2 门 c（消费者侧，未落装载
/// 链）——预核红例必须用装载链真判，不许造"判据还不在"的假红例。
#[cfg(unix)]
#[test]
fn rej_check_fail() {
    let fx = fixture();
    write_evidence(&fx.dir, "实测", 1);
    let before = std::fs::read_to_string(&fx.paths.profile).unwrap();
    let mut p = rr3_write_parse(&params_armed_true()).unwrap();
    p.confirm = Some(true);
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("预核红必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("预核不过"), "{msg}");
    assert!(msg.contains("⑥-c"), "预核红须点名装载链判据: {msg}");
    assert_eq!(
        before,
        std::fs::read_to_string(&fx.paths.profile).unwrap(),
        "预核拒零字节落盘"
    );
    // tmp 不残留
    let stem = fx.paths.profile.file_stem().unwrap().to_str().unwrap();
    assert!(
        !fx.paths
            .profile
            .with_file_name(format!("{stem}.tmp-write.toml"))
            .exists(),
        "拒写须清 tmp"
    );
}

/// axis 落点红面：轴档不在场拒（立档走产线写入面，写口不立新档）
#[cfg(unix)]
#[test]
fn axis_rej_miss_file() {
    let fx = fixture();
    write_evidence(&fx.dir, "对拍", 1);
    let mut p = rr3_write_parse(&json!({
        "target": "axis", "name": "pan", "key": "current_ceil_ma",
        "value": 700, "evidence": "对拍/0001"
    }))
    .unwrap();
    p.confirm = Some(true);
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("档缺必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("不在场"), "{msg}");
}

/// domain 写口：装配单超界按坏档拒（批818），原档逐字不动
#[cfg(unix)]
#[test]
fn domain_profile_oversize_rej() {
    let fx = fixture();
    write_evidence(&fx.dir, "对拍", 1);
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(&fx.paths.profile, &big).unwrap();
    let mut p = rr3_write_parse(&json!({
        "target": "domain", "name": "rail5v", "key": "armed",
        "value": true, "evidence": "对拍/0001"
    }))
    .unwrap();
    p.confirm = Some(true);
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("超界装配单必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(
        msg.contains("读不到装配单") && msg.contains("过大"),
        "{msg}"
    );
    assert_eq!(
        std::fs::read(&fx.paths.profile).unwrap(),
        big,
        "拒写不得动原档"
    );
}

/// axis 写口：轴档超界按坏档拒（批818），原档逐字不动
#[cfg(unix)]
#[test]
fn axis_file_oversize_rej() {
    let fx = fixture();
    write_evidence(&fx.dir, "对拍", 1);
    let axis_path = fx.dir.join("rock3-hardware/machines/axis/test-pan.toml");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(&axis_path, &big).unwrap();
    let mut p = rr3_write_parse(&json!({
        "target": "axis", "name": "pan", "key": "current_ceil_ma",
        "value": 700, "evidence": "对拍/0001"
    }))
    .unwrap();
    p.confirm = Some(true);
    let (code, msg) = rr3_write_execute(&fx.paths, &p).expect_err("超界轴档必须拒");
    assert_eq!(code, Rr3StatusCode::Invalid);
    assert!(msg.contains("过大"), "{msg}");
    assert_eq!(std::fs::read(&axis_path).unwrap(), big, "拒写不得动原档");
}

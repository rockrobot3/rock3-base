// SPDX-License-Identifier: Apache-2.0
//! `profile` 面的单测（批B14 自 `profile.rs` 尾部内联块原样迁出）。
//!
//! 共享夹具（真档文本、装配单装载、平台表夹具、预算夹具）在 `fixtures`
//! （批429 自本文件迁出）；判据用例按被试面分居 `tests/` 子模块：`boot`
//! （装载输入面）、`budget`（预算与档位）、`parse`（装配单解析面）、`surgery`
//! （键行手术）、`surgery_gates`（结构门与真档钻取）、`surgery_pins`（格位与引脚）。

use super::*;

mod boot;
mod budget;
mod drills;
mod fixtures;
mod k3;
mod parse;
mod surgery;
mod surgery_gates;
mod surgery_pins;

use std::path::Path;

use rr_registry::Rr3AssembleDemand;

use fixtures::*;

/// 装载消费真值集清单逐成员钉死（基-25／实-12：清单真值点的成员判据反例面）。
/// 以真仓两份装配单为源（chip 选册成员随装配单变——distro→rk3566、
/// esp32-mini→esp32），轴档案目录成员恒在清单（在则随装、缺目录合法由消费方裁）。
/// 成员名单有变必须改 [`rr3_truth_set`] 本体并同步三处消费方，本用例红即拦截。
#[test]
fn runtime_set_pinned() {
    let distro = rr3_profile_parse(include_str!(
        "../../../../../../rock3-profiles/variants/distro.toml"
    ))
    .expect("真仓 distro 装配单必须合法");
    let t = rr3_truth_set(&distro, "rock3-profiles/variants/distro.toml", "distro");
    assert_eq!(
        t.files,
        vec![
            "rock3-profiles/variants/distro.toml",
            "rock3-contracts/messaging/topics.toml",
            "rock3-contracts/capability/slots.toml",
            "rock3-contracts/capability/roles.toml",
            "rock3-contracts/capability/devices.toml",
            "rock3-hardware/soc/rk3566.toml",
            "rock3-hardware/machines/distro.toml",
        ]
    );
    assert_eq!(
        t.dirs,
        vec!["rock3-hardware/machines/axis", "rock3-contracts/deploy"]
    );
    let rtos = rr3_profile_parse(include_str!(
        "../../../../../../rock3-profiles/variants/esp32-mini.toml"
    ))
    .expect("真仓 esp32-mini 装配单必须合法");
    let t2 = rr3_truth_set(
        &rtos,
        "rock3-profiles/variants/esp32-mini.toml",
        "esp32-mini",
    );
    assert!(
        t2.files
            .contains(&"rock3-hardware/soc/esp32.toml".to_string()),
        "chip 选册成员随装配单 [platform].chip 变（esp32-mini → esp32）"
    );
    assert_eq!(
        t2.dirs,
        vec!["rock3-hardware/machines/axis", "rock3-contracts/deploy"]
    );
}

/// 缺顶层 `machine` 键必须明确报错（不得静默回落装配单文件名 stem）。
#[test]
fn machine_key_required() {
    let root = Root::new("machine-missing");
    let p = root.dir.join("profiles/no-machine.toml");
    std::fs::write(&p, GOOD).expect("写无 machine 的装配单");
    let e = rr3_profile_machine(&p).unwrap_err();
    assert!(e.contains("machine"), "缺键须点名 machine: {e}");
    assert!(e.contains("no-machine.toml"), "报错须带装配单路径: {e}");
}

/// `machine` 覆盖生效：给定覆盖名时接线档取 `rock3-hardware/machines/<覆盖名>.toml`，
/// 缺省仍读装配单顶层 machine。
#[test]
fn machine_override_wins() {
    let root = Root::new("machine-override");
    let p = root.write_profile("default.toml", GOOD);
    assert_eq!(
        crate::wiring::rr3_wiring_path(&p).unwrap(),
        root.dir.join("hardware/machines/default.toml"),
        "缺省用装配单 machine"
    );
    let alt = crate::wiring::rr3_wiring_path_for(&p, "pi4b-host").unwrap();
    assert_eq!(
        alt,
        root.dir.join("hardware/machines/pi4b-host.toml"),
        "--machine 覆盖须改接线档选择"
    );
    assert!(
        crate::wiring::rr3_wiring_path_for(&p, "../escape").is_err(),
        "覆盖名不得含路径分隔符"
    );
}

/// 真值集三方成员判等（基-40／⑨-z 判据实体）：装载面清单
/// （[`rr3_truth_set`]）与 boot 记账定位（[`rr3_truth_locations`]
/// 的成员名）逐条相等——成员名单点生成（[`rr3_truth_names`]），两
/// 消费方手抄即漂移温床，本用例红即拦截。定位形状一并钉死：装配单本体 =
/// `--profile` canonicalize 产物、契约四册 = `--contracts` join、平台事实表 =
/// platform/ join 选册、接线档 = 接线布局推导原样记账。
#[test]
fn truth_set_same_set() {
    let distro = rr3_profile_parse(include_str!(
        "../../../../../../rock3-profiles/variants/distro.toml"
    ))
    .expect("真仓 distro 装配单必须合法");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let profile_path = repo.join("rock3-profiles/variants/distro.toml");
    let contracts_dir = repo.join("rock3-contracts");
    let wiring_path = repo.join("rock3-hardware/machines/distro.toml");
    let t = rr3_truth_set(&distro, "rock3-profiles/variants/distro.toml", "distro");
    let locs = rr3_truth_locations(
        &profile_path,
        &contracts_dir,
        &wiring_path,
        &distro.platform_chip,
        "distro",
    )
    .expect("真仓七成员应全部定位成功");
    let members: Vec<String> = locs.iter().map(|l| l.member.clone()).collect();
    assert_eq!(
        t.files, members,
        "装载面清单与 boot 记账定位成员名逐条相等（⑨-z 判据实体——非空差即红）"
    );
    // 定位形状抽三处钉死（装配单/平台选册/接线档——四册 join 形状由
    // contracts.rs 单测覆盖）
    assert_eq!(locs[0].path, profile_path.canonicalize().unwrap());
    assert_eq!(
        locs[5].path,
        rr3_platform_dir(&contracts_dir).join(format!("{}.toml", distro.platform_chip))
    );
    assert_eq!(locs[6].path, wiring_path);
}

/// G4 装配段扫描直测（ADR-0019 修订 1 ③）：缺文件/坏形/注入缺逐条点名，
/// 无 atoms 目录与合法空数组不产生缺口
#[test]
fn injection_miss_scan() {
    let root = Root::new("assemble-scan");
    // 无 atoms/ 目录 → 空（夹具树/两件式形态）
    assert!(rr3_assemble_scan(&root.dir.join("no-atoms")).1.is_empty());

    // 合法空声明（v2，明写不需注入面）→ 空
    let ok = root.dir.join("ok");
    std::fs::create_dir_all(ok.join("atoms/led")).unwrap();
    std::fs::write(
        ok.join("atoms/led/assemble.toml"),
        "schema_version = 2\n\n[assemble]\nhandles = []\nops = []\nno_injection = true\n",
    )
    .unwrap();
    assert!(rr3_assemble_scan(&ok).1.is_empty(), "合法空声明不得报缺");

    // 缺文件 / 坏形 / 注入缺 三路点名，互不遮蔽
    let bad = root.dir.join("bad");
    std::fs::create_dir_all(bad.join("atoms/nofile")).unwrap();
    std::fs::create_dir_all(bad.join("atoms/broken")).unwrap();
    // 只缺 ops 一键 → 恰一条点名（schema=1 那种坏法会连出两条，不便数总数）
    std::fs::write(
        bad.join("atoms/broken/assemble.toml"),
        "schema_version = 2\n\n[assemble]\nhandles = []\n",
    )
    .unwrap();
    std::fs::create_dir_all(bad.join("atoms/gap")).unwrap();
    std::fs::write(
        bad.join("atoms/gap/assemble.toml"),
        "schema_version = 2\n\n[assemble]\nhandles = []\nops = [ { slot = \"s\", src_key = \"x.y.z\" } ]\n",
    )
    .unwrap();
    std::fs::write(bad.join("config.toml"), "[x.y]\nw = 1\n").unwrap();
    let out = rr3_assemble_scan(&bad).1;
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(
        out.iter()
            .any(|m| m.contains("nofile") && m.contains("缺 assemble.toml")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|m| m.contains("broken") && m.contains("坏形")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|m| m.contains("gap") && m.contains("注入缺") && m.contains("x.y.z")),
        "{out:?}"
    );
}

/// 装配扫描读面带上界（批819）：超界清单/配置按坏档点名，不整读，也不许
/// 把坏档说成"缺件"。
#[test]
fn assemble_scan_oversize() {
    let root = Root::new("assemble-cap");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];

    let scan = root.dir.join("scan");
    std::fs::create_dir_all(scan.join("atoms/big")).unwrap();
    std::fs::write(scan.join("atoms/big/assemble.toml"), &big).unwrap();
    let out = rr3_assemble_scan(&scan).1;
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(
        out[0].contains("big") && out[0].contains("不可读") && out[0].contains("过大"),
        "{out:?}"
    );
    assert!(
        !out[0].contains("缺 assemble.toml"),
        "坏档不许被说成缺件: {out:?}"
    );

    let scan2 = root.dir.join("scan2");
    std::fs::create_dir_all(scan2.join("atoms/gap")).unwrap();
    std::fs::write(
        scan2.join("atoms/gap/assemble.toml"),
        "schema_version = 2\n\n[assemble]\nhandles = []\nops = [ { slot = \"s\", src_key = \"x.y.z\" } ]\n",
    )
    .unwrap();
    std::fs::write(scan2.join("config.toml"), &big).unwrap();
    let out = rr3_assemble_scan(&scan2).1;
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(
        out[0].contains("config.toml 不可用") && out[0].contains("过大"),
        "{out:?}"
    );
}

/// atoms 目录不可读不得安静当"无件"：点名读目录失败，不冒称缺 assemble.toml。
#[cfg(unix)]
#[test]
fn atoms_dir_err_noted() {
    use std::os::unix::fs::PermissionsExt;
    let root = Root::new("atoms-dir-err");
    let m = root.dir.join("m");
    std::fs::create_dir_all(m.join("atoms/led")).unwrap();
    let atoms = m.join("atoms");
    std::fs::set_permissions(&atoms, std::fs::Permissions::from_mode(0o300)).unwrap();
    let out = rr3_assemble_scan(&m).1;
    std::fs::set_permissions(&atoms, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(
        out[0].contains("读装配件目录") && out[0].contains("失败"),
        "读目录失败必须点名: {out:?}"
    );
    assert!(
        !out[0].contains("缺 assemble.toml"),
        "不得误报缺件: {out:?}"
    );
}

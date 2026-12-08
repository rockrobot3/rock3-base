// SPDX-License-Identifier: Apache-2.0
//! 装配链文本读取上界（批817）：装配单 / 接线档 / 平台事实表超界按坏档拒，
//! 读取内存不由文件体量决定。

use super::super::*;

/// 超界装配单按坏档拒（`rr3_load_profile` 带帽）
#[test]
fn profile_oversize_rej() {
    let root = Root::new("cap-profile");
    let p = root.dir.join("profiles/big.toml");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(&p, big).expect("写超界装配单");
    root.write_wiring(&p, GOOD_WIRING);
    let e = boot_inputs(&p).expect_err("超界装配单必须拒");
    assert!(e.contains("装配单") && e.contains("过大"), "{e}");
}

/// 超界接线档按坏档拒（`rr3_boot_text` 带帽，四册共用）
#[test]
fn wiring_oversize_rej() {
    let root = Root::new("cap-wiring");
    let p = root.write_profile("wired.toml", GOOD);
    let big = "a".repeat((crate::read::RR3_TEXT_FILE_MAX + 1) as usize);
    root.write_wiring(&p, &big);
    let e = boot_inputs(&p).expect_err("超界接线档必须拒");
    assert!(e.contains("接线档") && e.contains("过大"), "{e}");
}

/// 超界平台事实表按坏档拒（`rr3_load_platform` 带帽）
#[test]
fn platform_oversize_rej() {
    let root = Root::new("cap-platform");
    let p = root.write_profile("rtos.toml", ESP32_GOOD);
    let dir = root.dir.join("platform");
    std::fs::create_dir_all(&dir).expect("建 platform 目录");
    let big = vec![b'a'; (crate::read::RR3_TEXT_FILE_MAX + 1) as usize];
    std::fs::write(dir.join("esp32.toml"), big).expect("写超界平台表");
    let e = boot_inputs_in(&root, &p, &dir).expect_err("超界平台表必须拒");
    assert!(e.contains("平台事实表") && e.contains("过大"), "{e}");
}

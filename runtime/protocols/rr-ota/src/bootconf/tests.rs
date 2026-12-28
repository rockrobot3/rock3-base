// SPDX-License-Identifier: Apache-2.0
//! bootconf 单测（文件头：本文件只放测试，生产面在 `../bootconf.rs`）。
//!
//! 拆分动因（批885）：生产面已 240 行、内联测试自 241 行起，按仓内同形
//! （`bootenv.rs` + `bootenv/tests.rs`）搬出；include_str 相对路径随之多一级。

use super::*;
use std::fs;
use std::path::PathBuf;

/// 真工件逐字对拍基准（buildroot 板级目录的那份；文件挪动即编译失败）
const REAL: &str =
    include_str!("../../../../../../rock3-base/os/buildroot/board/radxa-zero3/extlinux.conf");

/// 临时目录守卫：断言 panic 后 /tmp 不留残迹（rrd e2e 的 Root 同款纪律）
struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> TmpDir {
        let dir =
            std::env::temp_dir().join(format!("rr3-ota-bootconf-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("建临时目录");
        TmpDir(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 真工件的当前槽就是 rr_a（extlinux.conf 的 append 行默认从 A 槽起）
#[test]
fn cur_real_artifact() {
    assert_eq!(
        rr3_bootconf_slot(REAL).unwrap(),
        Rr3Slot::SlotA,
        "真工件当前槽判定漂移"
    );
}

/// switch rr_a→rr_b：生效行的根标签被换、注释一字不动、可逆性逐字还原
#[test]
fn switch_real_artifact() {
    let got = rr3_bootconf_switch(REAL, Rr3Slot::SlotB).unwrap();
    assert!(
        got.contains("\n    append root=LABEL=rr_b rootwait rw console=ttyS2,1500000"),
        "生效行必须逐字换成 B 槽根: {got}"
    );
    assert!(
        got.contains("# root=LABEL=rr_a：默认从 A 槽起。"),
        "注释是解说文字，工具不得触碰: {got}"
    );
    // 可逆律：把新标签换回去必须逐字还原原文（除生效标签外零字节变动）
    assert_eq!(
        got.replace("root=LABEL=rr_b", "root=LABEL=rr_a"),
        REAL,
        "改写必须只动生效行那一个标签"
    );
    // 对合律：B 上再切回 A，逐字回到原文（peer(peer(s)) == s 的文件面）
    let back = rr3_bootconf_switch(&got, Rr3Slot::SlotA).unwrap();
    assert_eq!(back, REAL, "两次对侧切换必须逐字还原");
}

#[test]
fn switch_rej_target() {
    let e = rr3_bootconf_switch(REAL, Rr3Slot::SlotA).unwrap_err();
    assert!(e.contains("同槽幂等拒"), "同槽拒因要点名: {e}");
    let e = rr3_bootconf_switch(REAL, Rr3Slot::Factory).unwrap_err();
    assert!(
        e.contains("factory 子命令"),
        "factory 目标要点名正确入口: {e}"
    );
}

#[test]
fn factory_idempotent() {
    let got = rr3_bootconf_factory(REAL).unwrap();
    assert!(got.contains("root=LABEL=rr_factory"), "{got}");
    assert!(
        !got.contains("append root=LABEL=rr_a"),
        "生效行的原根标签必须被换掉: {got}"
    );
    // 其余字节一字不动：长度差恰好是 rr_a→rr_factory 的标签差
    assert_eq!(
        got.len(),
        REAL.len() - "rr_a".len() + "rr_factory".len(),
        "只许动根标签"
    );
    let e = rr3_bootconf_factory(&got).unwrap_err();
    assert!(e.contains("已是 rr_factory"), "factory 同槽也要幂等拒: {e}");
}

#[test]
fn miss_root_errors() {
    for bad in ["", "\n\n", "label rockrobot3\n    kernel /Image\n"] {
        let e = rr3_bootconf_switch(bad, Rr3Slot::SlotB).unwrap_err();
        assert!(e.contains("root=LABEL"), "缺 token 要点名: {e}");
    }
    let two = format!("{REAL}\nlabel other\n    append root=LABEL=rr_a rootwait\n");
    let e = rr3_bootconf_switch(&two, Rr3Slot::SlotB).unwrap_err();
    assert!(e.contains("歧义"), "多 token 要报歧义: {e}");
    let foreign = REAL.replace("root=LABEL=rr_a", "root=LABEL=rr_x");
    let e = rr3_bootconf_slot(&foreign).unwrap_err();
    assert!(e.contains("不在 rr-ota 在册标签"), "杂牌标签要拒: {e}");
}

/// 原子写落位后内容正确、临时文件零残留（rename 已把它消耗掉）
#[test]
fn atomic_tmp_leftover() {
    let tmp = TmpDir::new("atomic");
    let path = tmp.0.join("extlinux.conf");
    fs::write(&path, "root=LABEL=rr_a").expect("写初版");
    let text =
        rr3_bootconf_switch(&fs::read_to_string(&path).unwrap(), Rr3Slot::SlotB).expect("改写");
    rr3_bootconf_store(&path, &text).expect("原子落盘");
    assert_eq!(fs::read_to_string(&path).unwrap(), "root=LABEL=rr_b");
    let leftovers: Vec<_> = fs::read_dir(&tmp.0)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains("rr3-ota-tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "临时文件必须被 rename 消耗: {leftovers:?}"
    );
}

/// 写后回读（批726）：内容一致放行；被篡改即点名首个差异偏移——rename 成功
/// 不等于设备上就是这笔字节（vfat 部分落盘/缓存丢失会让"已切换"假绿）。
#[test]
fn verify_readback() {
    let tmp = TmpDir::new("verify");
    let path = tmp.0.join("extlinux.conf");
    fs::write(&path, "root=LABEL=rr_a").expect("写初版");
    assert!(rr3_bootconf_verify(&path, b"root=LABEL=rr_a").is_ok());
    let e = rr3_bootconf_verify(&path, b"root=LABEL=rr_b").unwrap_err();
    assert!(
        e.contains("回读不一致") && e.contains("+14B"),
        "差异偏移要点名: {e}"
    );
}

/// 回读带上界（批824）：盘上文件远长于期望时只读 `期望+1` 字节，按
/// 不一致点名——读取量由期望文本决定，不由盘上体量决定。
#[test]
fn verify_read_capped() {
    let tmp = TmpDir::new("verifycap");
    let path = tmp.0.join("extlinux.conf");
    fs::write(&path, vec![b'x'; 1 << 20]).expect("写超长档");
    let e = rr3_bootconf_verify(&path, b"root=LABEL=rr_a").unwrap_err();
    assert!(e.contains("回读不一致"), "超长档必须判不一致: {e}");
}

/// 回读形制门（S49-434）：rename 与回读之间路径被换成符号链接，不得读穿目标冒充落盘结果。
#[cfg(unix)]
#[test]
fn verify_symlink_rej() {
    let tmp = TmpDir::new("verifylink");
    let real = tmp.0.join("real.conf");
    let link = tmp.0.join("extlinux.conf");
    fs::write(&real, b"root=LABEL=rr_a\n").expect("写目标文件");
    std::os::unix::fs::symlink(&real, &link).expect("建符号链接");
    let e = rr3_bootconf_verify(&link, b"root=LABEL=rr_a\n").unwrap_err();
    assert!(e.contains("回读"), "符号链接须拒并点名回读: {e}");
}

/// 并发落盘（B46）：两个写方各自持一份完整文本同时落盘，最终文件只许是
/// **其中一份完整文本**——固定 tmp 名时后建者会截断前者、前者的 rename 把
/// 后者半截文本提成正式引导配置（设备起不来）。
#[test]
fn concurrent_part_file() {
    let tmp = TmpDir::new("race");
    let path = tmp.0.join("extlinux.conf");
    fs::write(&path, "root=LABEL=rr_a").expect("写初版");
    let a = rr3_bootconf_switch(&fs::read_to_string(&path).unwrap(), Rr3Slot::SlotB).unwrap();
    let b = rr3_bootconf_factory(&fs::read_to_string(&path).unwrap()).unwrap();
    let (p1, a2) = (path.clone(), a.clone());
    let h = std::thread::spawn(move || {
        let mut ok = 0;
        for _ in 0..64 {
            match rr3_bootconf_store(&p1, &a2) {
                Ok(()) => ok += 1,
                // 批726：写后回读把"被对方抢先后自己这笔没落地"暴露成回读不一致，
                // 而不是假成功；并发失败只许是这一种（撕裂/IO 错仍要炸）。
                Err(e) => assert!(e.contains("回读不一致"), "并发写 A 失败形态: {e}"),
            }
        }
        ok
    });
    let mut ok_b = 0;
    for _ in 0..64 {
        match rr3_bootconf_store(&path, &b) {
            Ok(()) => ok_b += 1,
            Err(e) => assert!(e.contains("回读不一致"), "并发写 B 失败形态: {e}"),
        }
    }
    let ok_a = h.join().expect("并发写线程");
    assert!(ok_a + ok_b > 0, "并发落盘双方全失败（回读判据过严）");
    let got = fs::read_to_string(&path).unwrap();
    assert!(
        got == a || got == b,
        "并发落盘只许得到两份完整文本之一: {got:?}"
    );
}

#[test]
fn cmdline_form_gap() {
    let slot =
        rr3_cmdline_slot("console=ttyS2,1500000 root=LABEL=rr_b rootwait rw quiet\n").unwrap();
    assert_eq!(slot, Rr3Slot::SlotB);
    let e = rr3_cmdline_slot("root=/dev/mmcblk0p3 rootwait\n").unwrap_err();
    assert!(e.contains("板上核对项"), "裸设备形态要点名不覆盖: {e}");
    let e = rr3_cmdline_slot("quiet\n").unwrap_err();
    assert!(e.contains("板上核对项"), "无 token 同样不覆盖: {e}");
}

/// 词元锚定：非词元子串（`xroot=LABEL=…`）不得被当根定位，也不得被改写。
#[test]
fn token_anchor() {
    let text = "label rockrobot3\n    append xroot=LABEL=rr_a root=LABEL=rr_b rootwait\n";
    assert_eq!(rr3_bootconf_slot(text).unwrap(), Rr3Slot::SlotB);
    let got = rr3_bootconf_factory(text).unwrap();
    assert!(
        got.contains("xroot=LABEL=rr_a root=LABEL=rr_factory"),
        "只改词元根定位: {got}"
    );
    let e = rr3_bootconf_switch("append xroot=LABEL=rr_a\n", Rr3Slot::SlotB).unwrap_err();
    assert!(e.contains("没有 root=LABEL"), "子串不算根 token: {e}");
}

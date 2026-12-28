// SPDX-License-Identifier: Apache-2.0
//! slot 单测（文件头：本文件只放测试，生产面在 `../slot.rs`）。

use super::*;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const IMG: &[u8] = b"rr3-rootfs-slot-test-image";

/// 槽位归属门：按 ext4 超块卷标核对 --slot，防占位分区号填错覆盖运行槽。
#[test]
fn slot_label_chk_ext4() {
    let d = TmpDir::new("label");
    let p = d.0.join("slot.img");
    let mut buf = vec![0u8; 4096];
    buf[1024 + 0x38] = 0x53;
    buf[1024 + 0x39] = 0xEF;
    buf[1024 + 0x78..1024 + 0x7C].copy_from_slice(b"rr_b");
    fs::write(&p, &buf).unwrap();
    let f = File::open(&p).unwrap();
    assert_eq!(rr3_ext4_label(&p, &f).unwrap(), "rr_b");
    assert!(rr3_label_chk(&p, &f, Rr3Slot::SlotB).is_ok());
    let e = rr3_label_chk(&p, &f, Rr3Slot::SlotA).unwrap_err();
    assert!(e.contains("不符") && e.contains("rr_b"), "{e}");
    let mut f = fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.seek(SeekFrom::Start(1024 + 0x38)).unwrap();
    f.write_all(&[0, 0]).unwrap();
    let f = File::open(&p).unwrap();
    assert!(rr3_ext4_label(&p, &f).unwrap_err().contains("非 ext4"));
}

/// 临时目录守卫：断言 panic 后 /tmp 不留残迹。
struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> TmpDir {
        let dir = std::env::temp_dir().join(format!("rr3-ota-slot-{}-{tag}", std::process::id()));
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

/// 生成 manifest 视图（sha/bytes 与 IMG 一致；其余字段不参与写入门）。
fn img_manifest(bytes: &[u8]) -> Rr3OtaManifest<'_> {
    let mut h = Sha256::new();
    h.update(bytes);
    Rr3OtaManifest {
        kind: sign::RR3_OTA_KIND_ROOTFS,
        platform: "rk3566",
        board: "radxa-zero3",
        version: "0.0.8",
        image: "rr3-rootfs.img",
        bytes: bytes.len() as u64,
        sha256: h.finalize().into(),
        key_id: [0u8; 8],
    }
}

/// 造镜像文件与容量充足的槽位文件（预填 0xAA 便于看越界改动）。
fn fixture(dir: &Path, tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let image = dir.join(format!("{tag}.img"));
    fs::write(&image, IMG).unwrap();
    let slot = dir.join(format!("{tag}.slot"));
    fs::write(&slot, vec![0xAAu8; 4096]).unwrap();
    let dev_dir = dir.join(format!("{tag}.by-label"));
    fs::create_dir_all(&dev_dir).unwrap();
    (image, slot, dev_dir)
}

#[test]
fn resolve_by_label() {
    let tmp = TmpDir::new("resolve");
    let (_, slot_b, dev_dir) = fixture(&tmp.0, "b");
    let link = dev_dir.join("rr_b");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&slot_b, &link).unwrap();
    #[cfg(not(unix))]
    fs::copy(&slot_b, &link).unwrap();
    let dev = rr3_slot_res_test(Rr3Slot::SlotB, &dev_dir, true).expect("按标签解析 rr_b");
    assert_eq!(dev.rr3_dev_slot(), Rr3Slot::SlotB);
    assert_eq!(dev.rr3_dev_path(), dev_dir.join("rr_b"));
    let err = rr3_slot_dev_resolve(Rr3Slot::SlotA, &dev_dir).unwrap_err();
    assert!(err.contains("不可读"), "缺标签须点名: {err}");
    let err = rr3_slot_dev_resolve(Rr3Slot::Factory, &dev_dir).unwrap_err();
    assert!(err.contains("rr_factory") && err.contains("只读"), "{err}");
}

#[test]
fn test_allow_regular_env() {
    use std::ffi::OsString;
    assert!(!rr3_slot_test_env(None).unwrap());
    assert!(rr3_slot_test_env(Some(OsString::from("1"))).unwrap());
    assert!(!rr3_slot_test_env(Some(OsString::from("true"))).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let e = rr3_slot_test_env(Some(OsString::from_vec(vec![0xff]))).unwrap_err();
        assert!(
            e.contains("RR3_OTA_TEST_ALLOW_REGULAR") && e.contains("非 UTF-8"),
            "{e}"
        );
    }
}

#[cfg(unix)]
#[test]
fn reject_bad_kind() {
    let tmp = TmpDir::new("kind");
    let dir = tmp.0.join("sub");
    fs::create_dir_all(&dir).unwrap();
    let err = rr3_slot_dev_at(Rr3Slot::SlotB, &dir).unwrap_err();
    assert!(err.contains("不是块设备"), "{err}");
}

/// 任意普通文件槽位：生产入口拒，显式测试旗标关掉也拒，目标零字节改动。
#[test]
fn reject_regular_file_prod() {
    let tmp = TmpDir::new("regular");
    let (_, slot_b, _) = fixture(&tmp.0, "b");
    let before = fs::read(&slot_b).unwrap();
    let err = rr3_slot_dev_at(Rr3Slot::SlotB, &slot_b).unwrap_err();
    assert!(err.contains("普通文件") && err.contains("块设备"), "{err}");
    let err = rr3_slot_dev_at_test(Rr3Slot::SlotB, &slot_b, false).unwrap_err();
    assert!(err.contains("普通文件"), "{err}");
    assert_eq!(fs::read(&slot_b).unwrap(), before, "被拒请求不得碰目标");
}

#[test]
fn write_peer_ok() {
    let tmp = TmpDir::new("write");
    let (image, slot_b, _) = fixture(&tmp.0, "b");
    let dev = rr3_slot_dev_at_test(Rr3Slot::SlotB, &slot_b, true).expect("显式槽位");
    let m = img_manifest(IMG);
    let n = rr3_slot_write(&dev, Rr3Slot::SlotA, &image, &m).expect("写对侧槽");
    assert_eq!(n, IMG.len() as u64);
    let got = fs::read(&slot_b).unwrap();
    assert_eq!(&got[..IMG.len()], IMG, "槽头必须逐字节等于镜像");
    assert!(
        got[IMG.len()..].iter().all(|b| *b == 0xAA),
        "镜像之外的尾部不得被改写"
    );
}

#[test]
fn reject_same_slot() {
    let tmp = TmpDir::new("active");
    let (image, slot_a, _) = fixture(&tmp.0, "a");
    let dev = rr3_slot_dev_at_test(Rr3Slot::SlotA, &slot_a, true).unwrap();
    let m = img_manifest(IMG);
    let err = rr3_slot_write(&dev, Rr3Slot::SlotA, &image, &m).unwrap_err();
    assert!(err.contains("拒绝写入当前运行槽"), "{err}");
    let err = rr3_slot_write(&dev, Rr3Slot::Factory, &image, &m).unwrap_err();
    assert!(err.contains("rr_factory"), "{err}");
    assert_eq!(
        fs::read(&slot_a).unwrap(),
        vec![0xAAu8; 4096],
        "被拒请求不得碰目标"
    );
}

#[test]
fn reject_src_cap() {
    let tmp = TmpDir::new("gate");
    let (image, slot_b, _) = fixture(&tmp.0, "b");
    let dev = rr3_slot_dev_at_test(Rr3Slot::SlotB, &slot_b, true).unwrap();
    let mut m = img_manifest(IMG);
    m.sha256[0] ^= 0x01;
    let err = rr3_slot_write(&dev, Rr3Slot::SlotA, &image, &m).unwrap_err();
    assert!(err.contains("镜像 SHA-256 不符"), "{err}");
    assert_eq!(fs::read(&slot_b).unwrap(), vec![0xAAu8; 4096], "坏包不落槽");

    let small = tmp.0.join("small.slot");
    fs::write(&small, vec![0xAAu8; 4]).unwrap();
    let dev = rr3_slot_dev_at_test(Rr3Slot::SlotB, &small, true).unwrap();
    let err = rr3_slot_write(&dev, Rr3Slot::SlotA, &image, &img_manifest(IMG)).unwrap_err();
    assert!(err.contains("容量不足"), "{err}");
    assert_eq!(fs::read(&small).unwrap(), vec![0xAAu8; 4], "容量不足不落槽");
}

/// 源镜像同流摘要（S49-435）：校验后源被替换（字节数同、摘要异）须在写流内拦住，
/// 不得把不可信字节写满槽后反诬「目标未落盘」。
#[test]
fn copy_hash_rej() {
    let tmp = TmpDir::new("srchash");
    let (image, slot_b, _) = fixture(&tmp.0, "b");
    let dev = rr3_slot_dev_at_test(Rr3Slot::SlotB, &slot_b, true).unwrap();
    let mut m = img_manifest(IMG);
    m.sha256[0] ^= 0x01;
    let mut dst = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&slot_b)
        .unwrap();
    let err = rr3_copy_img(&image, &mut dst, &m, &dev).unwrap_err();
    assert!(err.contains("在摘要校验后被替换"), "{err}");
}

/// 单 fd 句柄纪律（S49-436）：解析后 by-label 链接被重指向另一文件，写入仍落解析时
/// 对象，不得按路径重开写到被重指向的文件。
#[cfg(unix)]
#[test]
fn write_stays_on_opened_dev() {
    let tmp = TmpDir::new("retarget");
    let (image, slot_b, dev_dir) = fixture(&tmp.0, "b");
    let other = tmp.0.join("other.slot");
    fs::write(&other, vec![0xAAu8; 4096]).unwrap();
    let link = dev_dir.join("rr_b");
    std::os::unix::fs::symlink(&slot_b, &link).unwrap();
    let dev = rr3_slot_res_test(Rr3Slot::SlotB, &dev_dir, true).expect("解析 rr_b");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let m = img_manifest(IMG);
    rr3_slot_write(&dev, Rr3Slot::SlotA, &image, &m).expect("写对侧槽");
    assert_eq!(
        &fs::read(&slot_b).unwrap()[..IMG.len()],
        IMG,
        "写入须落解析时对象"
    );
    assert_eq!(
        fs::read(&other).unwrap(),
        vec![0xAAu8; 4096],
        "重指向目标不得被碰"
    );
}

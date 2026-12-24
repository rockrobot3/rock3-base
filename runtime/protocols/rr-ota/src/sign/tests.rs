// SPDX-License-Identifier: Apache-2.0
// sign 的单元测试：签名/验签往返、公钥派生、镜像篡改拒绝（判据与实现同口径）。
use std::cmp::Ordering;

use sha2::{Digest, Sha256};

use super::*;

const SEED: [u8; 32] = [7u8; 32];
const IMAGE_BYTES: &[u8] = b"rr3-rootfs-test-image";

fn pubkey() -> [u8; 32] {
    rr3_pubkey(&SEED)
}

fn key_id() -> [u8; 8] {
    rr3_key_id(&pubkey())
}

fn manifest_text() -> String {
    let m = Rr3OtaManifest {
        kind: "rootfs",
        platform: "rk3566",
        board: "radxa-zero3",
        version: "0.0.8",
        image: "rr3-rootfs-rk3566-0.0.8.img",
        bytes: IMAGE_BYTES.len() as u64,
        sha256: Sha256::digest(IMAGE_BYTES).into(),
        key_id: key_id(),
    };
    rr3_manifest_render(&m)
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rr3-sign-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

#[test]
fn mft_byte_stable() {
    let text = manifest_text();
    let m = rr3_manifest_parse(text.as_bytes()).expect("合法 manifest");
    assert_eq!(rr3_manifest_render(&m), text);
    assert_eq!(m.key_id, key_id());
    assert_eq!(m.sha256, <[u8; 32]>::from(Sha256::digest(IMAGE_BYTES)));
}

#[test]
fn sign_then_roundtrip() {
    let text = manifest_text();
    let sig = rr3_sign(text.as_bytes(), &SEED);
    let sig_hex = rr3_hex_encode(&sig);
    let pub_hex = rr3_hex_encode(&pubkey());
    let m = rr3_verify_signed(text.as_bytes(), &sig_hex, &pub_hex).expect("验签应通过");
    assert_eq!(m.version, "0.0.8");
    assert_eq!(rr3_signature_parse(&sig_hex).unwrap(), sig);
    assert_eq!(rr3_pubkey_parse(&pub_hex).unwrap(), pubkey());
    assert_eq!(rr3_seed_parse(&rr3_hex_encode(&SEED)).unwrap(), SEED);
}

#[test]
fn tampered_mft_rej() {
    let text = manifest_text();
    let sig = rr3_hex_encode(&rr3_sign(text.as_bytes(), &SEED));
    let tampered = text.replace("version=0.0.8", "version=0.0.9");
    let e = rr3_verify_signed(tampered.as_bytes(), &sig, &rr3_hex_encode(&pubkey()))
        .expect_err("篡改 manifest 必须拒");
    assert!(e.contains("验签失败"), "{e}");
}

#[test]
fn wrong_key_key_id_rej() {
    let text = manifest_text();
    let sig = rr3_hex_encode(&rr3_sign(text.as_bytes(), &SEED));
    let other = rr3_pubkey(&[9u8; 32]);
    let e = rr3_verify_signed(text.as_bytes(), &sig, &rr3_hex_encode(&other))
        .expect_err("错误公钥必须拒");
    assert!(e.contains("key_id 不匹配"), "{e}");

    let mut m = rr3_manifest_parse(text.as_bytes()).unwrap();
    m.key_id = [0u8; 8];
    let text2 = rr3_manifest_render(&m);
    let sig2 = rr3_hex_encode(&rr3_sign(text2.as_bytes(), &SEED));
    let e = rr3_verify_signed(text2.as_bytes(), &sig2, &rr3_hex_encode(&pubkey()))
        .expect_err("manifest key_id 与公钥不符必须拒");
    assert!(e.contains("key_id 不匹配"), "{e}");
}

#[test]
fn bad_hex_rej() {
    let text = manifest_text();
    let pub_hex = rr3_hex_encode(&pubkey());
    for bad in ["", "00", &"0".repeat(126), &"G".repeat(128)] {
        let e = rr3_verify_signed(text.as_bytes(), bad, &pub_hex).expect_err("坏签名串必须拒");
        assert!(e.contains("signature"), "{e}");
    }
    let upper = "A".repeat(128);
    let e = rr3_verify_signed(text.as_bytes(), &upper, &pub_hex).expect_err("大写必须拒");
    assert!(e.contains("小写十六进制"), "{e}");
}

#[test]
fn strict_deformation() {
    let good = manifest_text();
    let cases = [
        good.replacen(RR3_OTA_MANIFEST_HEADER, "rr3-ota-manifest 2", 1),
        good.replace("kind=rootfs", "kind=module"),
        good.replace("platform=rk3566", "platform=RK3566"),
        good.replace("board=radxa-zero3", "board=radxa_zero3/x"),
        good.replace("version=0.0.8", "version=0.0"),
        good.replace("version=0.0.8", "version=00.0.8"),
        good.replace("image=rr3-rootfs-rk3566-0.0.8.img", "image=../evil.img"),
        good.replace("image=rr3-rootfs-rk3566-0.0.8.img", "image=a/b.img"),
        good.replace(
            &format!("bytes={}", IMAGE_BYTES.len()),
            &format!("bytes=0{}", IMAGE_BYTES.len()),
        ),
        good.replace("sha256=", "sha256=00"),
        good.replace("key_id=", "unknown="),
        good.replace("\nkey_id=", "\nkey_id=zz"),
        good.replace('\n', "\r\n"),
        format!("{good}\n"),
        good.replacen("board=", "boardx=", 1),
        good.replacen("kind=rootfs\n", "", 1),
        good.replacen("kind=rootfs", "kind=rootfs\nkind=rootfs", 1),
    ];
    for (i, text) in cases.iter().enumerate() {
        assert!(
            rr3_manifest_parse(text.as_bytes()).is_err(),
            "第 {i} 个变形必须拒: {text:?}"
        );
    }
    assert!(rr3_manifest_parse(&vec![b'a'; RR3_OTA_MANIFEST_MAX + 1]).is_err());
    assert!(rr3_manifest_parse(b"rr3-ota-manifest 1\n\xff\n").is_err());
}

#[test]
fn version_order_strict() {
    assert_eq!(
        rr3_version_parse("1.2.3").unwrap(),
        Rr3Version {
            major: 1,
            minor: 2,
            patch: 3
        }
    );
    assert_eq!(rr3_version_cmp("1.2.3", "1.2.3").unwrap(), Ordering::Equal);
    assert_eq!(rr3_version_cmp("1.2.3", "1.10.0").unwrap(), Ordering::Less);
    assert_eq!(
        rr3_version_cmp("2.0.0", "1.99.99").unwrap(),
        Ordering::Greater
    );
    for bad in [
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "1.2.x",
        "01.2.3",
        "1.2.3-rc1",
    ] {
        assert!(rr3_version_parse(bad).is_err(), "{bad} 必须拒");
    }
}

fn expect_upgrade_ok(m: &Rr3OtaManifest) {
    rr3_manifest_expect(
        m,
        &Rr3OtaExpect {
            platform: Some("rk3566"),
            board: Some("radxa-zero3"),
            current_version: Some("0.0.7"),
            allow_downgrade: false,
        },
    )
    .expect("目标一致且升级");
}

fn expect_target_rejects(m: &Rr3OtaManifest) {
    let e = rr3_manifest_expect(
        m,
        &Rr3OtaExpect {
            platform: Some("raspberry-pi-4"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(e.contains("platform 不匹配"), "{e}");

    let e = rr3_manifest_expect(
        m,
        &Rr3OtaExpect {
            board: Some("pi4b-board"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(e.contains("board 不匹配"), "{e}");
}

fn expect_downgrade(m: &Rr3OtaManifest) {
    let e = rr3_manifest_expect(
        m,
        &Rr3OtaExpect {
            current_version: Some("0.0.8"),
            allow_downgrade: false,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(e.contains("拒绝降级"), "{e}");

    rr3_manifest_expect(
        m,
        &Rr3OtaExpect {
            current_version: Some("0.0.8"),
            allow_downgrade: true,
            ..Default::default()
        },
    )
    .expect("显式允许降级");
}

#[test]
fn expect_target_policy() {
    let text = manifest_text();
    let m = rr3_manifest_parse(text.as_bytes()).unwrap();
    expect_upgrade_ok(&m);
    expect_target_rejects(&m);
    expect_downgrade(&m);
}

#[test]
fn image_bound_mft() {
    let dir = tmp("image");
    let img = dir.join("rr3-rootfs-rk3566-0.0.8.img");
    std::fs::write(&img, IMAGE_BYTES).unwrap();
    let (sha, bytes) = rr3_image_digest(&img).unwrap();
    assert_eq!(bytes, IMAGE_BYTES.len() as u64);
    let m = Rr3OtaManifest {
        kind: "rootfs",
        platform: "rk3566",
        board: "radxa-zero3",
        version: "0.0.8",
        image: "rr3-rootfs-rk3566-0.0.8.img",
        bytes,
        sha256: sha,
        key_id: key_id(),
    };
    rr3_image_check(&img, &m).expect("摘要与字节数一致");

    let bad_size = Rr3OtaManifest {
        bytes: bytes + 1,
        ..m
    };
    let e = rr3_image_check(&img, &bad_size).unwrap_err();
    assert!(e.contains("字节数不符"), "{e}");

    let bad_sha = Rr3OtaManifest {
        sha256: [0u8; 32],
        ..m
    };
    let e = rr3_image_check(&img, &bad_sha).unwrap_err();
    assert!(e.contains("SHA-256 不符"), "{e}");

    let e = rr3_image_check(&dir.join("absent.img"), &m).unwrap_err();
    assert!(e.contains("打开镜像"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 镜像路径为非普通文件（FIFO）时须立即拒，不得阻塞验签/升级链。
#[cfg(unix)]
#[test]
fn image_fifo_rejected() {
    let dir = tmp("fifo");
    let img = dir.join("rr3-rootfs-rk3566-0.0.8.img");
    let ok = std::process::Command::new("mkfifo")
        .arg(&img)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let p = img.clone();
    std::thread::spawn(move || {
        let _ = tx.send(rr3_image_digest(&p));
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("FIFO 镜像不得阻塞摘要扫描");
    let e = got.expect_err("FIFO 必须拒读");
    assert!(e.contains("不是普通文件"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 符号链接镜像不得读穿：形制门按非普通文件拒并点名。
#[cfg(unix)]
#[test]
fn image_link_rejected() {
    let dir = tmp("link");
    let target = dir.join("real.img");
    let link = dir.join("link.img");
    std::fs::write(&target, IMAGE_BYTES).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let e = rr3_image_digest(&link).expect_err("符号链接必须拒读");
    assert!(e.contains("不是普通文件"), "{e}");
    assert!(e.contains("符号链接"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_id_stable() {
    assert_eq!(rr3_key_id(&pubkey()), key_id());
    assert_ne!(rr3_key_id(&pubkey()), rr3_key_id(&[9u8; 32]));
    assert_eq!(rr3_hex_encode(&key_id()).len(), 16);
}

/// RFC 8032 §7.1 标准向量（TEST 1 空消息 / TEST 3 两字节）：签名实现替换
/// （`ed25519-dalek` 2.2 → 3.0，RUSTSEC-2026-0620 修复）后的**标准符合性**判据——
/// 自签自验只证内部自洽，跨实现互通与既有制品验签靠标准向量钉住。
#[test]
fn rfc8032_vectors_hold() {
    let cases: [(&str, &[u8], &str, &str); 2] = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            b"",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            &[0xaf, 0x82],
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
    ];
    for (sk_hex, msg, pk_hex, sig_hex) in cases {
        let seed = rr3_seed_parse(sk_hex).unwrap();
        let want_pk = rr3_pubkey_parse(pk_hex).unwrap();
        let want_sig = rr3_signature_parse(sig_hex).unwrap();
        assert_eq!(rr3_pubkey(&seed), want_pk, "公钥须与 RFC 8032 向量一致");
        assert_eq!(rr3_sign(msg, &seed), want_sig, "签名须与 RFC 8032 向量一致");
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&want_pk).unwrap();
        let sig = ed25519_dalek::Signature::from_bytes(&want_sig);
        assert!(
            vk.verify_strict(msg, &sig).is_ok(),
            "标准向量须通过严格验签"
        );
    }
}

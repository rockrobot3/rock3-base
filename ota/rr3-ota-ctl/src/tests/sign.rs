// SPDX-License-Identifier: Apache-2.0
//! 签名 / 安装 / 校验面单测（自 tests.rs 按职责拆出，判据不变）。

use crate::sign_cmd::*;
use crate::*;
use rr_ota::sign;
use std::path::{Path, PathBuf};

const IMAGE: &[u8] = b"rr3-rootfs-test-image";
const SEED: [u8; 32] = [7u8; 32];
struct OtaFixture {
    dir: PathBuf,
    image: PathBuf,
    key: PathBuf,
    pubkey: PathBuf,
    manifest: PathBuf,
    sig: PathBuf,
}
impl OtaFixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rr3-ota-sign-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("rr3-rootfs-rk3566-0.0.8.img");
        std::fs::write(&image, IMAGE).unwrap();
        let key = write_key(&dir.join("sign.key"), &SEED);
        Self {
            pubkey: dir.join("sign.pub"),
            manifest: dir.join("rr3-ota.manifest"),
            sig: dir.join("rr3-ota.sig"),
            dir,
            image,
            key,
        }
    }
    fn prepare(&self) {
        let key = self.key.to_string_lossy().into_owned();
        rr3_cmd_keypub(&[
            "--key-file".into(),
            key.clone(),
            "--out-pub".into(),
            self.pubkey.to_string_lossy().into_owned(),
        ])
        .expect("keypub");
        rr3_cmd_manifest(&[
            "--image".into(),
            self.image.to_string_lossy().into_owned(),
            "--platform".into(),
            "rk3566".into(),
            "--board".into(),
            "radxa-zero3".into(),
            "--version".into(),
            "0.0.8".into(),
            "--key-file".into(),
            key.clone(),
            "--out".into(),
            self.manifest.to_string_lossy().into_owned(),
        ])
        .expect("manifest");
        rr3_cmd_sign(&[
            "--manifest".into(),
            self.manifest.to_string_lossy().into_owned(),
            "--key-file".into(),
            key,
            "--sig-out".into(),
            self.sig.to_string_lossy().into_owned(),
        ])
        .expect("sign");
    }
    fn install_args(&self, target: &Path) -> Vec<String> {
        let mut args = self.verify_args();
        args.extend([
            "--target".into(),
            target.to_string_lossy().into_owned(),
            "--confirm".into(),
        ]);
        args
    }
    fn verify_args_pub_dir(&self, dir: &Path) -> Vec<String> {
        vec![
            "--manifest".into(),
            self.manifest.to_string_lossy().into_owned(),
            "--sig".into(),
            self.sig.to_string_lossy().into_owned(),
            "--pub-dir".into(),
            dir.to_string_lossy().into_owned(),
            "--platform".into(),
            "rk3566".into(),
            "--board".into(),
            "radxa-zero3".into(),
        ]
    }
    fn verify_args(&self) -> Vec<String> {
        vec![
            "--manifest".into(),
            self.manifest.to_string_lossy().into_owned(),
            "--sig".into(),
            self.sig.to_string_lossy().into_owned(),
            "--pub".into(),
            self.pubkey.to_string_lossy().into_owned(),
            "--platform".into(),
            "rk3566".into(),
            "--board".into(),
            "radxa-zero3".into(),
        ]
    }
}
impl Drop for OtaFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn write_key(path: &Path, seed: &[u8; 32]) -> PathBuf {
    std::fs::write(path, format!("{}\n", sign::rr3_hex_encode(seed))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path.to_path_buf()
}
/// 生成 → 签名 → 验签全链；镜像篡改必须拒。
#[test]
fn ota_flow_end_end() {
    let f = OtaFixture::new("flow");
    f.prepare();
    let mut args = f.verify_args();
    args.extend(["--current-version".into(), "0.0.7".into()]);
    let msg = rr3_cmd_verify(&args).expect("验签应通过");
    assert!(msg.contains("验签通过") && msg.contains("rk3566"), "{msg}");
    let text = std::fs::read(&f.manifest).unwrap();
    let m = sign::rr3_manifest_parse(&text).unwrap();
    assert_eq!(m.bytes, IMAGE.len() as u64);
    assert_eq!(m.key_id, sign::rr3_key_id(&sign::rr3_pubkey(&SEED)));
    std::fs::write(&f.image, [IMAGE, b"x"].concat()).unwrap();
    let (m, c) = rr3_cmd_verify(&args).unwrap_err();
    assert_eq!(c, ExitCode::from(1), "篡改镜像属校验失败");
    assert!(m.contains("镜像校验失败"), "{m}");
}
/// 用错私钥签名必须拒；私钥权限过宽必须拒。
#[test]
fn sign_rej_permissions() {
    let f = OtaFixture::new("wrong-key");
    f.prepare();
    let other = write_key(&f.dir.join("other.key"), &[9u8; 32]);
    let e = rr3_cmd_sign(&[
        "--manifest".into(),
        f.manifest.to_string_lossy().into_owned(),
        "--key-file".into(),
        other.to_string_lossy().into_owned(),
        "--sig-out".into(),
        f.dir.join("other.sig").to_string_lossy().into_owned(),
    ])
    .unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("key_id"), "{:?}", e.0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f.key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = rr3_cmd_keypub(&["--key-file".into(), f.key.to_string_lossy().into_owned()])
            .unwrap_err();
        assert_eq!(e.1, ExitCode::from(1));
        assert!(e.0.contains("0600"), "{:?}", e.0);
    }
}
/// 降级门与开关互斥；platform/board 不匹配必须拒。
#[test]
fn verify_target_policy() {
    let f = OtaFixture::new("policy");
    f.prepare();
    let mut args = f.verify_args();
    args.extend(["--current-version".into(), "0.0.8".into()]);
    let (m, c) = rr3_cmd_verify(&args).unwrap_err();
    assert_eq!(c, ExitCode::from(1));
    assert!(m.contains("拒绝降级"), "{m}");
    args.push("--allow-downgrade".into());
    rr3_cmd_verify(&args).expect("显式允许降级应通过");
    let e = rr3_cmd_verify(&[
        "--manifest".into(),
        f.manifest.to_string_lossy().into_owned(),
        "--sig".into(),
        f.sig.to_string_lossy().into_owned(),
        "--pub".into(),
        f.pubkey.to_string_lossy().into_owned(),
        "--allow-downgrade".into(),
    ])
    .unwrap_err();
    assert_eq!(e.1, ExitCode::from(2), "无 current 的降级开关是用法错");
    assert!(e.0.contains("--current-version"), "{:?}", e.0);
    let mut wrong = f.verify_args();
    wrong[7] = "raspberry-pi-4".into();
    wrong.extend(["--current-version".into(), "0.0.7".into()]);
    let (m, c) = rr3_cmd_verify(&wrong).unwrap_err();
    assert_eq!(c, ExitCode::from(1));
    assert!(m.contains("platform 不匹配"), "{m}");
}
/// --pub-dir 按 key_id 查公钥；缺键点名实际查找路径。
#[test]
fn pub_key_id_miss_key() {
    let f = OtaFixture::new("pub-dir");
    f.prepare();
    let keys = f.dir.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    let key_id = sign::rr3_hex_encode(&sign::rr3_key_id(&sign::rr3_pubkey(&SEED)));
    std::fs::copy(&f.pubkey, keys.join(format!("{key_id}.pub"))).unwrap();
    let mut args = f.verify_args_pub_dir(&keys);
    args.extend(["--current-version".into(), "0.0.7".into()]);
    rr3_cmd_verify(&args).expect("按 key_id 查公钥");
    let empty = f.dir.join("empty-keys");
    std::fs::create_dir_all(&empty).unwrap();
    let e = rr3_cmd_verify(&f.verify_args_pub_dir(&empty)).unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains(&format!("{key_id}.pub")), "{:?}", e.0);
}
/// install：验签通过才落 staging 文件；缺 confirm、目录目标、篡改镜像都拒。
#[test]
fn install_writes_file() {
    let f = OtaFixture::new("install");
    f.prepare();
    let target = f.dir.join("staging.img");
    let mut args = f.install_args(&target);
    args.extend(["--current-version".into(), "0.0.7".into()]);
    let msg = rr3_cmd_install(&args).expect("验签后安装");
    assert!(msg.contains("安装完成"), "{msg}");
    assert_eq!(
        std::fs::read(&target).unwrap(),
        IMAGE,
        "目标字节必须等于镜像"
    );
    let mut no_confirm = f.verify_args();
    no_confirm.extend(["--target".into(), target.to_string_lossy().into_owned()]);
    let e = rr3_cmd_install(&no_confirm).unwrap_err();
    assert_eq!(e.1, ExitCode::from(2), "缺 --confirm 是用法错");
    assert!(e.0.contains("--confirm"), "{:?}", e.0);
    let dir_target = f.dir.join("target-dir");
    std::fs::create_dir_all(&dir_target).unwrap();
    let e = rr3_cmd_install(&f.install_args(&dir_target)).unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("不是普通文件"), "{:?}", e.0);
    std::fs::write(&f.image, [IMAGE, b"x"].concat()).unwrap();
    let bad_target = f.dir.join("bad-staging.img");
    let e = rr3_cmd_install(&f.install_args(&bad_target)).unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("镜像校验失败"), "{:?}", e.0);
    assert!(!bad_target.exists(), "验签失败不得落目标");
}

/// 私钥与安装目标为符号链接须当场拒：权限门/目标门不跟链（与条目1084 同口径）。
#[cfg(unix)]
#[test]
fn symlink_key_and_target_rejected() {
    use std::os::unix::fs::PermissionsExt;
    let f = OtaFixture::new("link");
    f.prepare();
    let real_key = f.dir.join("real.key");
    std::fs::write(&real_key, std::fs::read(&f.key).unwrap()).unwrap();
    std::fs::set_permissions(&real_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let key_link = f.dir.join("link.key");
    std::os::unix::fs::symlink(&real_key, &key_link).unwrap();
    let e = rr3_cmd_keypub(&["--key-file".into(), key_link.to_string_lossy().into_owned()])
        .unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("符号链接"), "{:?}", e.0);
    let victim = f.dir.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    let link_target = f.dir.join("link-target.img");
    std::os::unix::fs::symlink(&victim, &link_target).unwrap();
    let e = rr3_cmd_install(&f.install_args(&link_target)).unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("不是普通文件"), "{:?}", e.0);
    assert!(e.0.contains("符号链接"), "{:?}", e.0);
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "untouched",
        "链接目标不得被写"
    );
}
/// 文本输入有上界：超大私钥/manifest 在读取前拒，不把内存读穿。
#[test]
fn oversized_text_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-sign-{}-big", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let big_key = dir.join("big.key");
    std::fs::write(&big_key, "a".repeat(8192)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&big_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let e =
        rr3_cmd_keypub(&["--key-file".into(), big_key.to_string_lossy().into_owned()]).unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("过大"), "{:?}", e.0);
    let big_manifest = dir.join("big.manifest");
    std::fs::write(&big_manifest, "a".repeat(8192)).unwrap();
    let e = rr3_cmd_sign(&[
        "--manifest".into(),
        big_manifest.to_string_lossy().into_owned(),
        "--key-file".into(),
        big_key.to_string_lossy().into_owned(),
        "--sig-out".into(),
        dir.join("x.sig").to_string_lossy().into_owned(),
    ])
    .unwrap_err();
    assert_eq!(e.1, ExitCode::from(1));
    assert!(e.0.contains("过大"), "{:?}", e.0);
    let _ = std::fs::remove_dir_all(&dir);
}
/// manifest 元数据不合法时在生成面拒，不产生半成品。
#[test]
fn mft_rej_bad_metadata() {
    let f = OtaFixture::new("metadata");
    let mk = |version: &str, platform: &str| -> Vec<String> {
        vec![
            "--image".into(),
            f.image.to_string_lossy().into_owned(),
            "--platform".into(),
            platform.into(),
            "--board".into(),
            "radxa-zero3".into(),
            "--version".into(),
            version.into(),
            "--key-file".into(),
            f.key.to_string_lossy().into_owned(),
            "--out".into(),
            f.manifest.to_string_lossy().into_owned(),
        ]
    };
    for (version, platform) in [("0.0", "rk3566"), ("0.0.8", "RK3566")] {
        let (m, c) = rr3_cmd_manifest(&mk(version, platform)).unwrap_err();
        assert_eq!(c, ExitCode::from(1), "非法元数据属业务拒");
        assert!(m.contains("拒绝生成 manifest"), "{m}");
        assert!(!f.manifest.exists(), "被拒不得留下 manifest");
    }
}

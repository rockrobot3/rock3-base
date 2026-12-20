// SPDX-License-Identifier: Apache-2.0
//! 在线 OTA 下载链单测（文件头：本文件只放测试，生产面在 `../fetch_cmd.rs`）。
//!
//! 用进程内 `TcpListener` 起最小 HTTP 服务，验证：规范名下载+验签落盘、版本/镜像
//! 名错配拒、镜像篡改拒、非 http(s) URL 拒、404 拒、字节上限拒、online-upgrade
//! 缺 confirm 不碰网络即拒、--out-dir 拒。

use super::*;
use rr_ota::sign;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const SEED: [u8; 32] = [0x22u8; 32];

/// 进程内最小 HTTP 服务：只回固定文件表（其余 404），Drop 停线程。
struct Rr3Srv {
    url: String,
    stop: Arc<AtomicBool>,
    h: Option<JoinHandle<()>>,
}

impl Rr3Srv {
    fn rr3_new(files: Vec<(String, Vec<u8>)>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let h = std::thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .trim_start_matches('/')
                            .to_string();
                        let body = files
                            .iter()
                            .find(|(k, _)| *k == path)
                            .map(|(_, v)| v.clone());
                        let resp = match body {
                            Some(b) => {
                                let mut r = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    b.len()
                                )
                                .into_bytes();
                                r.extend_from_slice(&b);
                                r
                            }
                            None => {
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    .to_vec()
                            }
                        };
                        let _ = s.write_all(&resp);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://{addr}"),
            stop,
            h: Some(h),
        }
    }
}

impl Drop for Rr3Srv {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
    }
}

struct Rr3Fixture {
    dir: PathBuf,
    pub_path: PathBuf,
    files: Vec<(String, Vec<u8>)>,
    img_name: String,
}

/// 生成一套可验签制品（manifest/sig/image/pub），`tamper` 时镜像多一字节。
fn rr3_fixture(tag: &str, version: &str, tamper: bool) -> Rr3Fixture {
    let dir = std::env::temp_dir().join(format!("rr3-ota-fetch-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let img_name = rr3_names("rk3566", version).0;
    let image = dir.join(&img_name);
    let img_bytes: &[u8] = b"rr3-rootfs-online-test-image";
    std::fs::write(&image, img_bytes).unwrap();
    let (sha256, bytes) = sign::rr3_image_digest(&image).unwrap();
    let pubkey = sign::rr3_pubkey(&SEED);
    let key_id = sign::rr3_key_id(&pubkey);
    let m = sign::Rr3OtaManifest {
        kind: sign::RR3_OTA_KIND_ROOTFS,
        platform: "rk3566",
        board: "radxa-zero3",
        version,
        image: &img_name,
        bytes,
        sha256,
        key_id,
    };
    let manifest_text = sign::rr3_manifest_render(&m);
    let sig_hex = sign::rr3_hex_encode(&sign::rr3_sign(manifest_text.as_bytes(), &SEED));
    let pub_path = dir.join("sign.pub");
    std::fs::write(&pub_path, format!("{}\n", sign::rr3_hex_encode(&pubkey))).unwrap();
    let (_, man_name, sig_name) = rr3_names("rk3566", version);
    let mut served_img = img_bytes.to_vec();
    if tamper {
        served_img.push(b'x');
    }
    let files = vec![
        (man_name, manifest_text.into_bytes()),
        (sig_name, format!("{sig_hex}\n").into_bytes()),
        (img_name.clone(), served_img),
    ];
    Rr3Fixture {
        dir,
        pub_path,
        files,
        img_name,
    }
}

impl Drop for Rr3Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// 正例：下载三件套并验签落盘，落盘内容逐字节一致。
#[test]
fn fetch_ok_lands_verified_files() {
    let fx = rr3_fixture("ok", "0.0.9", false);
    let srv = Rr3Srv::rr3_new(fx.files.clone());
    let out = fx.dir.join("out");
    let args = v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &fx.pub_path.to_string_lossy(),
        "--out-dir",
        &out.to_string_lossy(),
    ]);
    let msg = rr3_cmd_fetch(&args).expect("fetch 正例");
    assert!(msg.contains("下载并验签通过"), "回执点名: {msg}");
    assert!(msg.contains("version=0.0.9"), "回执含版本: {msg}");
    assert!(out.join(&fx.img_name).is_file());
    assert!(out.join(format!("{}.manifest", fx.img_name)).is_file());
    assert!(out.join(format!("{}.sig", fx.img_name)).is_file());
    let want = fx
        .files
        .iter()
        .find(|(k, _)| *k == fx.img_name)
        .map(|(_, b)| b.clone())
        .unwrap();
    assert_eq!(std::fs::read(out.join(&fx.img_name)).unwrap(), want);
}

/// 版本错配：URL 按 0.0.9 取文件，但 manifest 签的是 0.0.8 → 拒。
#[test]
fn fetch_rejects_version_mismatch() {
    let fx = rr3_fixture("vmis", "0.0.8", false);
    // 把 0.0.8 的制品文件改名成 0.0.9 的 URL 名（内容仍是 0.0.8 签名）
    let renamed: Vec<(String, Vec<u8>)> = fx
        .files
        .iter()
        .map(|(k, b)| (k.replace("0.0.8", "0.0.9"), b.clone()))
        .collect();
    let srv = Rr3Srv::rr3_new(renamed);
    let out = fx.dir.join("out");
    let args = v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &fx.pub_path.to_string_lossy(),
        "--out-dir",
        &out.to_string_lossy(),
    ]);
    let (msg, code) = rr3_cmd_fetch(&args).expect_err("版本错配必须拒");
    assert_eq!(code, ExitCode::from(1));
    assert!(
        msg.contains("版本错配") || msg.contains("镜像名错配"),
        "拒因: {msg}"
    );
}

/// 镜像篡改：签名/ manifest 都真，但镜像多一字节 → 摘要核对拒。
#[test]
fn fetch_rejects_tampered_image() {
    let fx = rr3_fixture("tamper", "0.0.9", true);
    let srv = Rr3Srv::rr3_new(fx.files.clone());
    let out = fx.dir.join("out");
    let args = v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &fx.pub_path.to_string_lossy(),
        "--out-dir",
        &out.to_string_lossy(),
    ]);
    let (msg, code) = rr3_cmd_fetch(&args).expect_err("篡改镜像必须拒");
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("镜像校验失败"), "拒因: {msg}");
}

/// URL 形制：只收 http/https（用法错 exit 2，不发网络）。
#[test]
fn fetch_rejects_bad_scheme() {
    let args = v(&[
        "--url",
        "ftp://example.invalid/x",
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        "/tmp/none.pub",
        "--out-dir",
        "/tmp/none-out",
    ]);
    let (msg, code) = rr3_cmd_fetch(&args).expect_err("非 http(s) 必须拒");
    assert_eq!(code, ExitCode::from(2));
    assert!(
        msg.contains("http://") && msg.contains("https://"),
        "拒因: {msg}"
    );
}

/// 404：服务端缺文件即拒并点名 HTTP 状态。
#[test]
fn fetch_rejects_http_404() {
    let fx = rr3_fixture("404", "0.0.9", false);
    let srv = Rr3Srv::rr3_new(Vec::new());
    let out = fx.dir.join("out");
    let args = v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &fx.pub_path.to_string_lossy(),
        "--out-dir",
        &out.to_string_lossy(),
    ]);
    let (msg, code) = rr3_cmd_fetch(&args).expect_err("404 必须拒");
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("HTTP 404"), "拒因: {msg}");
}

/// 字节上限：流式读到超限即断并清 `.part`，不留半截文件。
#[test]
fn download_rejects_over_cap() {
    let fx = rr3_fixture("cap", "0.0.9", false);
    let srv = Rr3Srv::rr3_new(fx.files.clone());
    let a = Rr3OnlineArgs {
        url: srv.url.clone(),
        platform: "rk3566".into(),
        board: "radxa-zero3".into(),
        version: "0.0.9".into(),
        current: None,
        allow_downgrade: false,
        pubkey: Some(fx.pub_path.clone()),
        pub_dir: None,
    };
    let out = fx.dir.join("cap-out");
    std::fs::create_dir_all(&out).unwrap();
    let agent = rr3_agent();
    let (msg, code) =
        rr3_download_all(&agent, &a, &out, 4, RR3_FETCH_TEXT_MAX).expect_err("超上限必须拒");
    assert_eq!(code, ExitCode::from(1));
    assert!(
        msg.contains("超过上限") || msg.contains("超上限"),
        "拒因: {msg}"
    );
    let img_part = out.join(format!("{}.part", fx.img_name));
    assert!(!img_part.exists(), "超限后 .part 必须清掉");
    assert!(!out.join(&fx.img_name).exists(), "超限不得落成品");
}

/// online-upgrade 缺 --confirm：在碰网络前以用法错拒（exit 2）。
#[test]
fn online_upgrade_requires_confirm() {
    let args = v(&[
        "--url",
        "http://127.0.0.1:1",
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        "/tmp/none.pub",
        "--slot",
        "rr_b",
        "--slot-dev",
        "/tmp/none.dev",
        "--cmdline",
        "/tmp/none.cmdline",
        "--bootconf",
        "/tmp/none.conf",
        "--env",
        "/tmp/none.env",
        "--limit",
        "3",
        "--altcmd",
        "run altbootcmd",
    ]);
    let (msg, code) = rr3_cmd_online(&args).expect_err("缺 confirm 必须拒");
    assert_eq!(code, ExitCode::from(2), "拒因: {msg}");
    assert!(msg.contains("--confirm"), "拒因: {msg}");
}

/// 生产信任面负例：http 拒、未知 host 拒、客户端可写目录公钥拒；受控 host 正例过。
#[test]
fn trust_rejects_prod_scheme_host_and_pub() {
    let trust = Rr3FetchTrust {
        hosts: vec!["ghcr.io".into()],
        allow_http: false,
        key_dirs: vec![PathBuf::from("/nonexistent-rr3-keys")],
        require_root_keys: true,
    };
    assert!(trust.rr3_url_chk("http://ghcr.io/x").is_err());
    let e = trust.rr3_url_chk("https://evil.test/x").unwrap_err().0;
    assert!(e.contains("允许表"), "拒因: {e}");
    assert!(trust.rr3_url_chk("https://ghcr.io/x").is_ok());
    let evil = std::env::temp_dir().join("rr3-ota-evil.pub");
    let e = trust.rr3_key_chk("pub", &evil).unwrap_err().0;
    assert!(e.contains("受控密钥目录"), "拒因: {e}");
}

/// online-upgrade 拒 --out-dir（临时目录由工具独占管理）。
#[test]
fn online_upgrade_rejects_out_dir() {
    let args = v(&["--out-dir", "/tmp/x"]);
    let (msg, code) = rr3_cmd_online(&args).expect_err("--out-dir 必须拒");
    assert_eq!(code, ExitCode::from(2));
    assert!(msg.contains("--out-dir"), "拒因: {msg}");
}

mod url;

// SPDX-License-Identifier: Apache-2.0
//! stage-update 单测：参数/暂存根门、action 门、原子提交与旧版清理。

use super::*;
use rr_ota::sign;
use rr_ota::update_index::{rr3_index_sign, RR3_INDEX_HEADER};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SEED: [u8; 32] = [0x44u8; 32];

struct Rr3IdxSrv {
    url: String,
    stop: Arc<AtomicBool>,
    h: Option<std::thread::JoinHandle<()>>,
}

impl Rr3IdxSrv {
    fn rr3_new(files: Vec<(String, Vec<u8>)>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let h = std::thread::spawn(move || {
            while !s2.load(Ordering::SeqCst) {
                let Ok((mut s, _)) = l.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/');
                let body = files
                    .iter()
                    .find(|(k, _)| k == path)
                    .map(|(_, v)| v.as_slice());
                let (head, data): (&[u8], &[u8]) = match body {
                    Some(b) => (b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", b),
                    None => (
                        b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n",
                        &b""[..],
                    ),
                };
                let _ = s.write_all(head);
                let _ = s.write_all(data);
            }
        });
        Self {
            url: format!("http://{addr}"),
            stop,
            h: Some(h),
        }
    }
}

impl Drop for Rr3IdxSrv {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
    }
}

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parse_and_root_gates() {
    let ok = v(&[
        "--index-url",
        "https://rockrobot3.spharx.cn/i.txt",
        "--channel",
        "stable",
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--current-version",
        "0.0.7",
        "--pub",
        "/tmp/a.pub",
        "--stage-dir",
        "/tmp/stage",
    ]);
    assert!(rr3_pairs_check(&ok, &RR3_STAGE_FLAGS, "stage-update").is_ok());
    let odd = v(&["--stage-dir"]);
    let (msg, code) = rr3_cmd_stage(&odd).err().unwrap();
    assert_eq!(code, ExitCode::from(2));
    assert!(msg.contains("成对"), "{msg}");
    let unknown = v(&["--bogus", "x"]);
    assert!(rr3_cmd_stage(&unknown).err().unwrap().0.contains("非法"));
    let rel = v(&["--stage-dir", "relative/path"]);
    let (msg, code) = rr3_stage_root(&rel).unwrap_err();
    assert_eq!(code, ExitCode::from(2));
    assert!(msg.contains("绝对路径"), "{msg}");
    let dotdot = v(&["--stage-dir", "/tmp/../etc"]);
    assert!(rr3_stage_root(&dotdot).unwrap_err().0.contains("穿越"));
}

fn plan_at(root: &Path, tmp: &Path, label: &str) -> Rr3StagePlan {
    Rr3StagePlan {
        hit: Rr3IndexHit {
            action: "update-available",
            version: "0.0.9".into(),
            base_url: "https://rockrobot3.spharx.cn/updates/rk3566/".into(),
            reason: "ok".into(),
            min_supported: "0.0.1".into(),
            serial: 2,
        },
        channel: "stable".into(),
        platform: "rk3566".into(),
        board: "radxa-zero3".into(),
        root: root.to_path_buf(),
        label: label.into(),
        prefix: "stable-rk3566-radxa-zero3-".into(),
        tmp: tmp.to_path_buf(),
        final_dir: root.join(label),
        fetch: Vec::new(),
    }
}

#[test]
fn commit_replaces_and_cleans() {
    let root = std::env::temp_dir().join(format!("rr3-stage-commit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let old = root.join("stable-rk3566-radxa-zero3-0.0.8");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("old.bin"), b"old").unwrap();
    let tmp = root.join(".tmp-new");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("new.bin"), b"new").unwrap();
    let p = plan_at(&root, &tmp, "stable-rk3566-radxa-zero3-0.0.9");
    rr3_stage_commit(&p).unwrap();
    assert!(p.final_dir.join("new.bin").is_file());
    assert!(!tmp.exists());
    assert!(!old.exists(), "旧版暂存应清理");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn commit_rejects_symlink_final() {
    let root = std::env::temp_dir().join(format!("rr3-stage-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let final_dir = root.join("stable-rk3566-radxa-zero3-0.0.9");
    std::os::unix::fs::symlink(&real, &final_dir).unwrap();
    let tmp = root.join(".tmp-x");
    std::fs::create_dir_all(&tmp).unwrap();
    let p = plan_at(&root, &tmp, "stable-rk3566-radxa-zero3-0.0.9");
    let err = rr3_stage_commit(&p).unwrap_err().0;
    assert!(err.contains("非真目录"), "{err}");
    assert!(real.is_dir(), "符号链接目标不得被删");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn action_gate_no_stage_dir_touch() {
    let root = std::env::temp_dir().join(format!("rr3-stage-gate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = std::env::temp_dir().join(format!("rr3-stage-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pubkey = sign::rr3_pubkey(&SEED);
    let key_id = sign::rr3_hex_encode(&sign::rr3_key_id(&pubkey));
    let pub_path = dir.join("test.pub");
    std::fs::write(&pub_path, format!("{}\n", sign::rr3_hex_encode(&pubkey))).unwrap();
    let text = format!(
        "{RR3_INDEX_HEADER}\nchannel stable\nserial 1\ngenerated_unix 1798600000\n\
min_supported 0.0.1\nkey_id {key_id}\n\
target rk3566 radxa-zero3 0.0.8 https://rockrobot3.spharx.cn/updates/rk3566/\n"
    );
    let sig = rr3_index_sign(text.as_bytes(), &SEED);
    let files = vec![
        ("rr3-index.txt".to_string(), text.into_bytes()),
        (
            "rr3-index.txt.sig".to_string(),
            format!("{}\n", sign::rr3_hex_encode(&sig)).into_bytes(),
        ),
    ];
    let srv = Rr3IdxSrv::rr3_new(files);
    let idx = format!("{}/rr3-index.txt", srv.url);
    let state = dir.join("state");
    let args = v(&[
        "--index-url",
        &idx,
        "--channel",
        "stable",
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--current-version",
        "0.0.8",
        "--pub",
        &pub_path.to_string_lossy(),
        "--state-dir",
        &state.to_string_lossy(),
        "--stage-dir",
        &root.to_string_lossy(),
    ]);
    let (msg, code) = rr3_cmd_stage(&args).unwrap_err();
    assert_eq!(code, ExitCode::from(1));
    assert!(msg.contains("不执行暂存"), "{msg}");
    assert!(!root.exists(), "未获 update-available 不得创建暂存根");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ready_requires_three_verified_files() {
    let root = std::env::temp_dir().join(format!("rr3-stage-ready-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let tmp = root.join(".tmp-ready");
    let p = plan_at(&root, &tmp, "stable-rk3566-radxa-zero3-0.0.9");
    std::fs::create_dir_all(&p.final_dir).unwrap();
    let (img, man, sig) = fetch_cmd::rr3_file_names("rk3566", "0.0.9");
    std::fs::write(p.final_dir.join(&img), b"i").unwrap();
    std::fs::write(p.final_dir.join(&man), b"m").unwrap();
    assert!(!rr3_stage_ready(&p), "缺签文件不得视为就绪");
    std::fs::write(p.final_dir.join(&sig), b"s").unwrap();
    assert!(rr3_stage_ready(&p));
    let _ = std::fs::remove_dir_all(&root);
}

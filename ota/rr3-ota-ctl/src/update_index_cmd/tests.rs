// SPDX-License-Identifier: Apache-2.0
//! update-check 单测：判定矩阵、模式门、进程内最小 HTTP 端到端验签与 serial 防回滚。

use super::*;
use rr_ota::update_index::{rr3_index_sign, RR3_INDEX_HEADER};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SEED: [u8; 32] = [0x33u8; 32];

struct Rr3TestSrv {
    url: String,
    stop: Arc<AtomicBool>,
    h: Option<std::thread::JoinHandle<()>>,
}

impl Rr3TestSrv {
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
                    .trim_start_matches('/')
                    .to_string();
                let body = files
                    .iter()
                    .find(|(k, _)| *k == path)
                    .map(|(_, v)| v.as_slice());
                let (head, data): (&[u8], &[u8]) = match path.as_str() {
                    "redir" => (
                        &b"HTTP/1.1 302 Found\r\nLocation: /hi.txt\r\nConnection: close\r\n\r\n"[..],
                        &b""[..],
                    ),
                    "huge" => {
                        let big = vec![b'x'; 70 * 1024];
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                        let _ = s.write_all(&big);
                        continue;
                    }
                    _ => match body {
                        Some(b) => (b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", b),
                        None => (b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n", b""),
                    },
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

impl Drop for Rr3TestSrv {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
    }
}

fn make_index(serial: u64) -> (Vec<u8>, String) {
    let key_id = sign::rr3_hex_encode(&sign::rr3_key_id(&sign::rr3_pubkey(&SEED)));
    let text = format!(
        "{RR3_INDEX_HEADER}\nchannel stable\nserial {serial}\ngenerated_unix 1798600000\n\
min_supported 0.0.1\nkey_id {key_id}\n\
target rk3566 radxa-zero3 0.0.8 https://rockrobot3.spharx.cn/updates/rk3566/\n"
    );
    let sig = rr3_index_sign(text.as_bytes(), &SEED);
    (text.into_bytes(), sign::rr3_hex_encode(&sig))
}

fn check_args(idx: &str, pub_path: &Path, state: &Path) -> Vec<String> {
    vec![
        "--index-url".into(),
        idx.into(),
        "--channel".into(),
        "stable".into(),
        "--platform".into(),
        "rk3566".into(),
        "--board".into(),
        "radxa-zero3".into(),
        "--current-version".into(),
        "0.0.7".into(),
        "--pub".into(),
        pub_path.to_string_lossy().into_owned(),
        "--state-dir".into(),
        state.to_string_lossy().into_owned(),
    ]
}

#[test]
fn verdict_matrix() {
    assert_eq!(rr3_verdict("0.0.8", "0.0.9", false).0, "update-available");
    assert_eq!(rr3_verdict("0.0.8", "0.0.9", true).2, "current-withdrawn");
    assert_eq!(rr3_verdict("0.0.8", "0.0.8", false).0, "up-to-date");
    assert_eq!(rr3_verdict("0.0.9", "0.0.8", false).2, "downgrade-blocked");
}

#[test]
fn mode_rejects_non_check() {
    let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(rr3_check_mode(&v(&["--mode", "check"])).is_ok());
    assert!(rr3_check_mode(&v(&["--mode", "apply"])).is_err());
}

#[test]
fn check_fetches_verifies_and_blocks_rollback() {
    let dir = std::env::temp_dir().join(format!("rr3-ucheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pub_path = dir.join("ota.pub");
    let pub_hex = sign::rr3_hex_encode(&sign::rr3_pubkey(&SEED));
    std::fs::write(&pub_path, format!("{pub_hex}\n")).unwrap();
    let (idx7, sig7) = make_index(7);
    let (idx6, sig6) = make_index(6);
    let files = vec![
        ("hi.txt".to_string(), idx7.clone()),
        ("hi.txt.sig".to_string(), sig7.into_bytes()),
        ("lo.txt".to_string(), idx6),
        ("lo.txt.sig".to_string(), sig6.into_bytes()),
    ];
    let srv = Rr3TestSrv::rr3_new(files);
    let state = dir.join("state");
    let hi = format!("{}/hi.txt", srv.url);
    let out = rr3_cmd_update_check(&check_args(&hi, &pub_path, &state)).expect("check");
    assert!(out.contains("action=update-available"), "{out}");
    assert!(out.contains("current=0.0.7 latest=0.0.8"), "{out}");
    assert!(out.contains("serial=7 reason=ok"), "{out}");
    assert!(state.join("ota-index-stable.state").exists());
    let again = rr3_cmd_update_check(&check_args(&hi, &pub_path, &state)).expect("idempotent");
    assert!(again.contains("action=update-available"), "{again}");
    let lo = format!("{}/lo.txt", srv.url);
    let err = rr3_cmd_update_check(&check_args(&lo, &pub_path, &state)).unwrap_err();
    assert!(err.0.contains("回退"), "{}", err.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_rejects_bad_sig_redirect_oversize_and_fork() {
    let dir = std::env::temp_dir().join(format!("rr3-ucheck-neg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pub_path = dir.join("ota.pub");
    let pub_hex = sign::rr3_hex_encode(&sign::rr3_pubkey(&SEED));
    std::fs::write(&pub_path, format!("{pub_hex}\n")).unwrap();
    let (idx7, sig7) = make_index(7);
    let bad_sig = format!("{}00", &sig7[..sig7.len() - 2]);
    let text_fork = String::from_utf8(idx7.clone())
        .unwrap()
        .replace("0.0.1", "0.0.2");
    let sig_fork = sign::rr3_hex_encode(&rr3_index_sign(text_fork.as_bytes(), &SEED));
    let files = vec![
        ("hi.txt".to_string(), idx7.clone()),
        ("hi.txt.sig".to_string(), sig7.into_bytes()),
        ("bad.txt".to_string(), idx7.clone()),
        ("bad.txt.sig".to_string(), bad_sig.into_bytes()),
        ("fork.txt".to_string(), text_fork.into_bytes()),
        ("fork.txt.sig".to_string(), sig_fork.into_bytes()),
    ];
    let srv = Rr3TestSrv::rr3_new(files);
    let state = dir.join("state");
    let hi = format!("{}/hi.txt", srv.url);
    rr3_cmd_update_check(&check_args(&hi, &pub_path, &state)).expect("once");
    let bad = format!("{}/bad.txt", srv.url);
    let err = rr3_cmd_update_check(&check_args(&bad, &pub_path, &state)).unwrap_err();
    assert!(err.0.contains("验签"), "{}", err.0);
    let fork = format!("{}/fork.txt", srv.url);
    let err = rr3_cmd_update_check(&check_args(&fork, &pub_path, &state)).unwrap_err();
    assert!(err.0.contains("摘要"), "{}", err.0);
    let redir = format!("{}/redir", srv.url);
    let err = rr3_cmd_update_check(&check_args(&redir, &pub_path, &state)).unwrap_err();
    assert!(
        err.0.contains("3xx") || err.0.contains("重定向") || err.0.contains("状态"),
        "{}",
        err.0
    );
    let huge = format!("{}/huge", srv.url);
    let err = rr3_cmd_update_check(&check_args(&huge, &pub_path, &state)).unwrap_err();
    assert!(err.0.contains("上限") || err.0.contains("超"), "{}", err.0);
    let _ = std::fs::remove_dir_all(&dir);
}

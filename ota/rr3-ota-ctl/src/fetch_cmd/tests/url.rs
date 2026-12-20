// SPDX-License-Identifier: Apache-2.0
//! URL authority 与下载落位安全边界单测（fetch_cmd/tests 子模块）。

use super::*;

/// host 提取必须按 authority 边界（`/`、`?`、`#`、`\`）截断：query/fragment/
/// 反斜杠里的 `@allowed` 不得冒充 host 通过允许表；坏端口 fail-closed 拒。
#[test]
fn trust_rejects_authority_tricks() {
    let trust = Rr3FetchTrust {
        hosts: vec!["allowed.test".into(), "[::1]".into()],
        allow_http: false,
        key_dirs: Vec::new(),
        require_root_keys: true,
    };
    for ok in [
        "https://allowed.test/x",
        "https://ALLOWED.test/x",
        "https://allowed.test:443/x",
        "https://user:pw@allowed.test/x",
        "https://[::1]:8443/x",
    ] {
        assert!(trust.rr3_url_chk(ok).is_ok(), "正例必须过: {ok}");
    }
    for bad in [
        "https://evil.test?x=@allowed.test",
        "https://evil.test#@allowed.test",
        "https://evil.test\\@allowed.test/x",
        "https://allowed.test@evil.test/x",
        "https://allowed.test:abc/x",
        "https://allowed.test:/x",
        "https://[::1/x",
        "https://[::1]x/x",
        "https://:443/x",
    ] {
        assert!(trust.rr3_url_chk(bad).is_err(), "绕过形必须拒: {bad}");
    }
}

/// 3xx 重定向不跟随：首跳在表内、Location 指向表外时不得请求目标主机，且点名拒。
#[test]
fn download_rejects_redirect() {
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let loc = format!("http://{}/evil", target.local_addr().unwrap());
    let srv = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = srv.local_addr().unwrap();
    let h = std::thread::spawn(move || {
        if let Ok((mut s, _)) = srv.accept() {
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    let out = std::env::temp_dir().join(format!("rr3-ota-redir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let dst = out.join("x.bin");
    let agent = rr3_agent();
    let (msg, code) = rr3_http_get(
        &agent,
        &format!("http://{addr}/f"),
        &dst,
        RR3_FETCH_TEXT_MAX,
    )
    .expect_err("3xx 必须拒");
    let _ = h.join();
    assert_eq!(code, ExitCode::from(1));
    assert!(
        msg.contains("302") && msg.contains("重定向"),
        "拒因点名重定向: {msg}"
    );
    assert!(!dst.exists(), "重定向拒后不得落成品");
    assert!(
        target.accept().is_err(),
        "重定向目标主机不得被请求（redirects=0 必须拦住跨 host 跟随）"
    );
    let _ = std::fs::remove_dir_all(&out);
}

/// 预置 `.part` 符号链接不许写穿：fetch 换掉链接后落成品，受害文件原封。
#[cfg(unix)]
#[test]
fn download_replaces_symlink_part() {
    use std::os::unix::fs::symlink;
    let fx = rr3_fixture("partlink", "0.0.9", false);
    let srv = Rr3Srv::rr3_new(fx.files.clone());
    let out = fx.dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let victim = fx.dir.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    let part = out.join(format!("{}.part", fx.img_name));
    symlink(&victim, &part).unwrap();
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
    let msg = rr3_cmd_fetch(&args).expect("fetch 应换掉预置链接而不是写穿");
    assert!(msg.contains("下载并验签通过"), "回执点名: {msg}");
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "untouched",
        "链接目标不许被写"
    );
    assert!(out.join(&fx.img_name).is_file(), "成品必须落位");
}

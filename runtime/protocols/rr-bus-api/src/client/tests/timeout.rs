// SPDX-License-Identifier: Apache-2.0
//! 写阻塞与收尾：对端不读时写超时点名、Drop 不等待 `sock` 锁（独立句柄收尾）。

use super::*;

/// 假 rrd：应答注册后不再读，让客户端写满发送缓冲阻塞在 write 上。
fn fake_no_read_rrd(listener: UnixListener, hold_rx: mpsc::Receiver<()>) {
    let Ok((mut stream, _)) = listener.accept() else {
        return;
    };
    let Ok(frame) = rr3_frame_read(&mut stream) else {
        return;
    };
    let Ok((_, body)) = rr3_body_split(&frame.payload) else {
        return;
    };
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return;
    };
    let id = v["id"].as_u64().unwrap_or(1);
    let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"src_task": 7}});
    let payload = rr3_body_encode(Rr3PayloadType::Response, reply.to_string().as_bytes());
    if rr3_frame_write(&mut stream, &frame_send(payload)).is_err() {
        return;
    }
    let _ = hold_rx.recv();
}

/// 对端停读导致写阻塞：写超时必须按时醒来、错误点名时限与载荷，且判连接不可用。
#[test]
fn write_timeout_named() {
    use std::time::Instant;
    let path = tmp_bus_path("wto");
    let listener = UnixListener::bind(&path).unwrap();
    let (hold_tx, hold_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || fake_no_read_rrd(listener, hold_rx));
    let manifest = MANIFEST.replace("heartbeat_ms = 50", "heartbeat_ms = 3600000");
    let client = Rr3BusClient::rr3_connect_limits(
        path.to_str().unwrap(),
        rr3_manifest_ident(&manifest).unwrap(),
        &manifest,
        Duration::from_secs(5),
        Duration::from_millis(120),
    )
    .expect("注册握手应成功");
    let blob = "x".repeat(256 * 1024);
    let t0 = Instant::now();
    let mut err = None;
    for seq in 0..64u32 {
        match client.rr3_publish("rr3-bus-t/big", json!({"seq": seq, "blob": blob})) {
            Ok(()) => {}
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    let e = err.expect("对端不读时必须写超时");
    assert!(e.contains("写帧超时"), "错误须点名写超时: {e}");
    assert!(e.contains("120ms"), "错误须点名时限: {e}");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "写超时不得无限挂起: {:?}",
        t0.elapsed()
    );
    assert!(!client.rr3_connected(), "写超时后连接须判不可用");
    let _ = hold_tx.send(());
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// 收尾不取 `sock` 锁：写线程持锁阻塞时 Drop（及心跳失败收尾）仍须立即返回。
#[test]
fn drop_no_wait_sock() {
    use std::time::Instant;
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("drop-lock", log);
    let inner = client.inner.clone();
    let guard = inner.sock.lock().unwrap_or_else(|p| p.into_inner());
    let t0 = Instant::now();
    drop(client);
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "收尾不得等待 sock 锁: {:?}",
        t0.elapsed()
    );
    drop(guard);
    let _ = std::fs::remove_file(&path);
}

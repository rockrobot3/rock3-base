// SPDX-License-Identifier: Apache-2.0
//! 连接/注册握手/清单入口/调用失败与对端静默。

use super::*;

/// 显式端点入口：与 `rr3_connect` 同一套注册/心跳，只是路径不经环境变量
/// （`rr3-ctl tail --bus-path` 的唯一落点）。
#[test]
fn connect_explicit() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = fake_on("at", log.clone());
    let client =
        Rr3BusClient::rr3_connect_at(path.to_str().unwrap(), MANIFEST).expect("连假 rrd 应成功");
    assert_eq!(client.rr3_task(), 7);
    assert!(
        log.lock().unwrap().iter().any(|(m, _)| m == "rr3.register"),
        "注册帧必须到过假 rrd"
    );
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// 句柄计数（批844 C3a 根因回归）：短命克隆析构不得拆共享连接——末句柄才关。
#[test]
fn clone_drop_keeps_bus() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = fake_on("clone", log.clone());
    let client =
        Rr3BusClient::rr3_connect_at(path.to_str().unwrap(), MANIFEST).expect("连假 rrd 应成功");
    let short = client.clone();
    drop(short);
    assert!(
        client
            .rr3_publish("rr3-bus-t/x/y", serde_json::json!({ "k": 1 }))
            .is_ok(),
        "短命克隆析构后主句柄仍须可写（连接未被拆）"
    );
    drop(client);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn mft_name_heartbeat() {
    let id = rr3_manifest_ident(MANIFEST).unwrap();
    assert_eq!(id.name, "rr3-bus-t");
    assert_eq!(id.heartbeat_ms, 50);
    assert!(rr3_manifest_ident("no-toml-here [").is_err());
    assert!(
        rr3_manifest_ident("[manifest]\nname=\"x\"\n").is_err(),
        "缺 heartbeat_ms 必须报错"
    );
}

#[test]
fn entry_keeps_rest() {
    let out = rr3_entry_absolutize(MANIFEST, Path::new("/opt/rr3/rr3-sense")).unwrap();
    let root: toml::Value = out.parse().unwrap();
    assert_eq!(
        root["manifest"]["entry"].as_str(),
        Some("/opt/rr3/rr3-sense")
    );
    assert_eq!(root["manifest"]["name"].as_str(), Some("rr3-bus-t"));
    assert_eq!(root["health"]["heartbeat_ms"].as_integer(), Some(50));
    assert!(rr3_entry_absolutize(MANIFEST, Path::new("rel/bin")).is_err());
}

#[test]
fn connect_call_trips() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("call", log.clone());
    assert_eq!(client.rr3_task(), 7);
    assert_eq!(client.rr3_name(), "rr3-bus-t");
    let r = client
        .rr3_call("rr3.heartbeat", json!({}), Duration::from_secs(2))
        .unwrap();
    assert_eq!(r["beat"], "accepted");
    let log = log.lock().unwrap();
    assert!(
        log.iter().any(|(m, _)| m == "rr3.register"),
        "注册帧必须到过假 rrd"
    );
    assert!(log.iter().any(|(m, _)| m == "rr3.heartbeat"));
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// B-9（本轮审计）：对端接受连接但静默不回注册应答时，连接必须按超时失败，
/// 且失败路径关 socket 收掉 reader——旧写法只置 stop 再 join，reader 卡在
/// read 上会把启动超时拖成永久挂死。
#[test]
fn connect_out_silent() {
    use std::time::Instant;
    let path = tmp_bus_path("silent");
    let listener = UnixListener::bind(&path).unwrap();
    let (hold_tx, hold_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let (_stream, _) = listener.accept().expect("假 rrd 应接受连接");
        let _ = hold_rx.recv(); // 持有连接保持静默：不回注册应答
    });
    let t0 = Instant::now();
    let e = match Rr3BusClient::rr3_connect_timeout(
        path.to_str().unwrap(),
        rr3_manifest_ident(MANIFEST).unwrap(),
        MANIFEST,
        Duration::from_millis(150),
    ) {
        Ok(_) => panic!("静默对端必须超时失败"),
        Err(e) => e,
    };
    assert!(e.contains("注册失败") && e.contains("超时"), "{e}");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "reader 必须被收掉，连接失败不得挂死：{:?}",
        t0.elapsed()
    );
    let _ = hold_tx.send(());
    let _ = std::fs::remove_file(&path);
}

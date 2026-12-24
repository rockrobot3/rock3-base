// SPDX-License-Identifier: Apache-2.0
//! 运行期：心跳计数、call 帧形状与断链探针。

use super::*;

/// 计数自报 → 心跳载荷（0.0.4 批B，Q1 裁定的双端兼容面；b3c 2026-10-21
/// 增量语义钉死）：无上报的拍 params 维持 `{}`；bump 后的拍 params 带非空
/// `counters`，值是「自上一拍以来」的增量（首拍水位 0，增量恰为累计值；
/// 之后跨拍只发新增量——rrd 归并按增量累加，聚合表才是生命周期累计而非
/// 二次方膨胀）。有界轮询不猜时刻（hb=50ms，2s 上界足够）。
#[test]
fn heartbeat_bump() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("cnt", log.clone());
    // 第一段：等一个不带 counters 的心跳（空增量 → params = {}）
    wait_empty_hb(&log);
    // bump 两次同键（累加）+ 一次异键
    client.rr3_counter_bump("relay_on", 2);
    client.rr3_counter_bump("relay_on", 1);
    client.rr3_counter_bump("chat_rounds", 1);
    // 第二段：等带 counters 的心跳，值逐键核对（首拍增量 = 累计值）
    let c = wait_counters_hb(&log);
    assert_eq!(c["relay_on"], 3, "首拍增量 = 水位 0 起的累计");
    assert_eq!(c["chat_rounds"], 1);
    // 观测点游标：第三段只看此后的新增日志（旧拍仍在账上，整表倒查会撞旧值）
    let observed_len = log.lock().unwrap().len();
    // 第三段（b3c 语义钉）：水位已到 3，再 bump 1 → 下一拍只发增量 1（旧
    // 快照语义会发全量 4，被 rrd 当增量再收一遍即 40 亿病灶）
    client.rr3_counter_bump("relay_on", 1);
    let c = wait_incr_hb(&log, observed_len);
    assert_eq!(c["relay_on"], 1, "跨拍只发自上一拍以来的增量，不发全量快照");
    assert!(
        c.get("chat_rounds").is_none(),
        "零增量键不上线（空闲键不刷拍）: {c}"
    );
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// 计数饱和：bump 累加溢出不得 debug panic / release 回绕（观测面只增不减）。
#[test]
fn counter_saturates() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("sat", log.clone());
    client.rr3_counter_bump("huge", u64::MAX);
    client.rr3_counter_bump("huge", 1);
    let c = wait_counters_hb(&log);
    assert_eq!(c["huge"], u64::MAX, "溢出必须钳在 u64::MAX");
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// 心跳被拒一拍：该拍 counters 不得推进水位——下一拍成功心跳必须把漏发增量重带上。
#[test]
fn hb_fail_keeps_cnt() {
    let path = tmp_bus_path("hbfail");
    let listener = UnixListener::bind(&path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_t = Arc::clone(&seen);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut rejected = false;
        while let Ok(frame) = rr3_frame_read(&mut stream) {
            let Ok((ty, body)) = rr3_body_split(&frame.payload) else {
                return;
            };
            if ty != Rr3PayloadType::Request {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                return;
            };
            let id = v["id"].as_u64().unwrap_or(0);
            let method = v["method"].as_str().unwrap_or("");
            let reply = if method == "rr3.register" {
                json!({"jsonrpc": "2.0", "id": id, "result": {"src_task": 7}})
            } else if method == "rr3.heartbeat" {
                seen_t.lock().unwrap().push(v["params"].clone());
                if !rejected {
                    rejected = true;
                    json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32000, "message": "busy"}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"beat": "accepted"}})
                }
            } else {
                json!({"jsonrpc": "2.0", "id": id, "result": {"noop": true}})
            };
            let payload = rr3_body_encode(Rr3PayloadType::Response, reply.to_string().as_bytes());
            if rr3_frame_write(&mut stream, &frame_send(payload)).is_err() {
                return;
            }
        }
    });
    let manifest = MANIFEST.replace("heartbeat_ms = 50", "heartbeat_ms = 80");
    let client = Rr3BusClient::rr3_connect_with(
        path.to_str().unwrap(),
        rr3_manifest_ident(&manifest).unwrap(),
        &manifest,
    )
    .unwrap();
    client.rr3_counter_bump("relay_on", 5);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if seen.lock().unwrap().len() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "心跳两拍未到: {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let s = seen.lock().unwrap();
    let first = s
        .iter()
        .position(|p| p.get("counters").is_some())
        .expect("首拍带 counters");
    assert_eq!(s[first]["counters"]["relay_on"], 5, "首拍增量 = 5");
    let second = s[first + 1..]
        .iter()
        .find(|p| p.get("counters").is_some())
        .expect("被拒后成功拍必须重带 counters");
    assert_eq!(
        second["counters"]["relay_on"], 5,
        "被拒拍增量须下一拍重带（水位不因失败推进）: {s:?}"
    );
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// topic 参数的写入形状钉死：rrd 的 rr3.call 解析器按 params.topic/args 取值
#[test]
fn call_sends_shape() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("ct", log.clone());
    // 假 rrd 对 rr3.call 不回标准应答（走 _ 分支回了 {"noop":true}）——够用来核对线上形状
    let _ = client.rr3_call_topic("rr3-t/say", json!({"text": "hi"}), Duration::from_secs(2));
    let log = log.lock().unwrap();
    let (_, params) = log
        .iter()
        .find(|(m, _)| m == RR3_METHOD_CALL)
        .expect("rr3.call 应到达");
    assert_eq!(params["topic"], "rr3-t/say");
    assert_eq!(params["args"]["text"], "hi");
    drop(client);
    let _ = std::fs::remove_file(&path);
}

/// 总线死亡探针：对端在注册后掉线 → reader EOF → `rr3_connected` 翻假、
/// `rr3_poll_wait` 立即返回空。心跳用大间隔（3600s）：否则心跳线程先撞上
/// 断连走 `exit(1)`，测试进程自己先死，探针根本轮不到被观察。
#[test]
fn disc_wait_promptly() {
    use std::time::Instant;
    let path = tmp_bus_path("dead");
    let listener = UnixListener::bind(&path).unwrap();
    // 假 rrd：完成注册握手后**挂起等信号**，测试先观察"活着"，再 drop 发送端
    // 让 stream 掉线（FIN）——直接退场会和 connect 返回赛跑，探针的初值就成了赌运气
    let (close_tx, close_rx) = mpsc::channel::<()>();
    spawn_dead_rrd(listener, close_rx);
    // 心跳用大间隔：否则心跳线程先撞上断连走 exit(1)，测试进程自己先死
    let manifest = MANIFEST.replace("heartbeat_ms = 50", "heartbeat_ms = 3600000");
    let client = Rr3BusClient::rr3_connect_with(
        path.to_str().unwrap(),
        rr3_manifest_ident(&manifest).unwrap(),
        &manifest,
    )
    .expect("注册握手应成功");
    assert_eq!(client.rr3_task(), 7);
    assert!(client.rr3_connected(), "握手刚完成时必须活着");

    // 发令掉线：对端 stream drop → 客户端 reader 撞上 EOF
    drop(close_tx);
    // 有界轮询，不猜时刻
    let deadline = Instant::now() + Duration::from_secs(2);
    while client.rr3_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!client.rr3_connected(), "对端掉线后探针必须翻假");
    // 断开后的 poll_wait 立即返回空（满转僵尸的根源，这里钉住它是"可检测的"）
    let started = Instant::now();
    assert!(client.rr3_poll_wait(Duration::from_secs(5)).is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "断开后 poll_wait 必须立即返回"
    );
    let _ = std::fs::remove_file(&path);
}

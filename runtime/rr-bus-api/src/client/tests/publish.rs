// SPDX-License-Identifier: Apache-2.0
//! 发布路径：总线容量拒绝与入环投递。

use super::*;

/// B-8（本轮审计）：载荷超总线读侧策略帽时写侧必须先拒——旧行为是把帧写进
/// socket，rrd 读侧拒收后断链，模块只看到"总线已断开"，根因丢失。
#[test]
fn pub_rej_bus_cap() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("cap", log);
    let big = "x".repeat(RR3_FRAMING_PLEN_CAP_DEFAULT);
    let e = client
        .rr3_publish("rr3-t/big", json!({"blob": big}))
        .expect_err("超帽载荷必须在写侧被拒");
    assert!(e.contains("超总线帧上界"), "{e}");
    drop(client);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn pub_bus_lands_inbox() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let (client, path) = connect_on("pub", log.clone());
    client.rr3_publish("rr3-t/pcm", json!({"seq": 1})).unwrap();
    assert!(
        client.rr3_publish("bad", json!([])).is_err(),
        "非对象体必须被拒"
    );
    let frames = client.rr3_poll_wait(Duration::from_secs(2));
    assert_eq!(frames.len(), 1, "回播的广播应落进 inbox");
    let (ty, v) = Rr3BusClient::rr3_frame_body(&frames[0]).unwrap();
    assert_eq!(ty, Rr3PayloadType::Event);
    assert_eq!(v["topic"], "rr3-fake/echo");
    let log = log.lock().unwrap();
    let pubed = log
        .iter()
        .find(|(m, _)| *m == "EVENT")
        .expect("发布应到达假 rrd");
    assert_eq!(pubed.1["topic"], "rr3-t/pcm");
    assert_eq!(pubed.1["seq"], 1);
    drop(client);
    let _ = std::fs::remove_file(&path);
}

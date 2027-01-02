// SPDX-License-Identifier: Apache-2.0
//! conn 单测（文件头：本文件只放测试，生产面在 `conn.rs`）。
//!
//! 拆分动因：`conn.rs` 已 592 行，续轮二十五的写超时用例再内联会触 600 行门。

use super::*;

mod pubsub;

/// 对端已走判定（批730）：macOS 对已断开的 UNIX socket 设 `SO_SNDTIMEO` 返回 EINVAL，
/// 连接建立窗口里的探针/早退客户端不能因此写成连接故障。三分支：活对端不判走、
/// 干净关闭判走、有在途数据不判走（发完即关的请求仍要读完，不得静默丢弃）。
#[test]
fn peer_gone_probe() {
    let (live, peer) = UnixStream::pair().expect("pair");
    assert!(!rr3_peer_gone(&live), "活对端不得判走");
    drop(peer);
    assert!(rr3_peer_gone(&live), "对端干净关闭必须判走");
    let (live2, peer2) = UnixStream::pair().expect("pair");
    use std::io::Write;
    (&peer2).write_all(b"x").expect("写入在途数据");
    assert!(!rr3_peer_gone(&live2), "有在途数据不得判走");
}

/// 写超时分类（续轮二十五）：对端不收 + 短写超时 → `WouldBlock`，计数必须 +1
/// （与"通道坏了"分开点名）。对端缓冲可能很大，故连续写若干帧直到失败，
/// 不用单帧大小赌缓冲上限。
///
/// 单帧仍须在**总线上界内**（批91 起写侧按 1MiB 帽先拒）：旧夹具用 4MiB 帧，
/// 那种帧在生产里根本发不出去，测的是"超帽被拒"而不是"对端不收"。这里改成
/// 64KiB 帧写满 socket 缓冲——真正走慢消费者那条路。
#[test]
fn write_counted() {
    let (peer, writer) = UnixStream::pair().expect("pair");
    writer
        .set_write_timeout(Some(Duration::from_millis(50)))
        .expect("set_write_timeout");
    let out = Arc::new(Mutex::new(writer));
    let frame = rr3_out_frame(Rr3PayloadType::Notification, 7, &vec![0u8; 64 << 10]);
    let before = rr3_wr_timeouts();
    let mut failed = false;
    for _ in 0..256 {
        if !rr3_write(&out, &frame) {
            failed = true;
            break;
        }
    }
    assert!(failed, "对端不收时连续写必须在写超时后失败");
    assert!(
        rr3_wr_timeouts() > before,
        "写超时必须单独入账（慢消费者点名的另一半）"
    );
    drop(peer);
}

/// 写超时文案（批762）：除 dst 与时限外必须点名**本帧载荷字节数**——同样 5s
/// 不收，小帧查对端卡死、大帧查消费者吞吐，缺这一项只能靠猜。归属口径（读者
/// 线程收尾、不由本行断言生死）也须在同一行里。
#[test]
fn wr_timeout_msg_shape() {
    let frame = rr3_out_frame(Rr3PayloadType::Notification, 9, &[0u8; 300]);
    let msg = super::reply::rr3_wr_timeout_msg(&frame, &"WouldBlock");
    assert!(msg.contains("dst=9"), "{msg}");
    assert!(msg.contains("5s"), "须给单帧时限: {msg}");
    assert!(
        msg.contains(&format!("{}B", frame.payload.len())),
        "须给本帧字节数: {msg}"
    );
    assert!(msg.contains("读者线程"), "须给生死归属: {msg}");
}

/// 拒收点名节奏（批765）：首见放行、其后每 64 次——心跳与发布体两路共用这一个
/// 判据，任何一路改成别的节奏都会在这里显形。
#[test]
fn rej_due_cadence() {
    assert!(rr3_rej_due(1), "首见必须点名");
    assert!(!rr3_rej_due(2), "第二次不重复");
    assert!(!rr3_rej_due(64), "第 64 次仍不重复");
    assert!(rr3_rej_due(65), "第 65 次再点名");
    assert!(!rr3_rej_due(0), "0 不是任何一次计数");
}

/// 心跳拒因（批764）：两态各有下一步，不得再合回一句"已过期或不在册"；
/// 也不得把"已判死"引向重注册（Failed 条目补心跳无效，重注册只在退场后成立）。
#[test]
fn beat_rej_why_shape() {
    let expired = super::beat::rr3_beat_why(Rr3Beat::Expired);
    let absent = super::beat::rr3_beat_why(Rr3Beat::Rejected);
    assert!(expired.contains("supervisor 重启"), "{expired}");
    assert!(absent.contains("重新注册"), "{absent}");
    assert_ne!(expired, absent, "两态下一步不同，文案不得合并");
}

/// 应答写失败必须置写死标志（批615）：对端已关时写返回 EPIPE，而一次失败可能
/// 已写出半个帧——读者线程只在标志置位后收尾，绝不在残帧流上继续补应答。
#[test]
fn reply_marks_dead() {
    let (peer_end, writer) = UnixStream::pair().expect("pair");
    writer
        .set_write_timeout(Some(Duration::from_millis(50)))
        .expect("set_write_timeout");
    let out = Arc::new(Mutex::new(writer));
    drop(peer_end);
    let me = Rr3Peer::rr3_new(2, "rr3-sima".into(), Arc::new(AtomicBool::new(false)));
    rr3_reply_ok(&out, &me, 1, &serde_json::json!({"src_task": 2}));
    assert!(me.rr3_write_dead(), "应答写失败必须置位写死标志");
}

/// 心跳计数归并**不跟着判活走**（`beat.rs` 文件头）：不在册/已失效 task 的心跳
/// 照样合并运维计数，再回 `TimedOut`。回归若把归并挪进"接受分支"，濒死实例的
/// 最后一笔计数会静默丢失——线上难构造（要一条已过期却还在发心跳的连接），
/// 这条判据只在单测面。
#[test]
fn rejected_beat_merges() {
    let (mut peer, writer) = UnixStream::pair().expect("pair");
    let out = Arc::new(Mutex::new(writer));
    let ctx = rr3_test_ctx();
    let me = Rr3Peer::rr3_new(99, "rr3-sima".into(), Arc::new(AtomicBool::new(false)));
    let params = json!({"counters": {"drops": 3}});
    let before = super::beat::rr3_beat_rejects();
    let flow = super::beat::rr3_beat_handle(&out, &ctx, &me, 7, &params).expect("应答应写成功");
    assert!(matches!(flow, Rr3Flow::Keep), "Rejected 不断连");
    assert!(
        super::beat::rr3_beat_rejects() > before,
        "拒心跳必须进数字（日志节流不等于不计数，批766）"
    );
    assert_eq!(
        rr3_lock(&ctx.shared)
            .rr3_reg_counters()
            .get("rr3-sima/drops"),
        Some(&3),
        "Rejected 心跳也照归并（计数是运维账，不跟判活走）"
    );
    let f = rr_ipc::rr3_frame_read_cap(&mut peer, rr_ipc::RR3_FRAMING_PLEN_CAP_DEFAULT)
        .expect("读到错误应答");
    let (ty, body) = rr3_body_split(&f.payload).expect("前缀合法");
    assert_eq!(ty, Rr3PayloadType::Response);
    let v: Value = serde_json::from_slice(&body).expect("应答是 JSON");
    assert_eq!(
        v["error"]["code"],
        Rr3StatusCode::TimedOut as i32,
        "不在册的 task 必须回 TimedOut: {v}"
    );
}

/// UID 门必须先于形状门：未授权对端即便首帧 dst 错/前缀坏，也只拿到 Permission
/// 且日志留痕，不得回 Invalid 泄露协议形状（S03-1 次序判据）。
#[test]
fn handshake_uid_first() {
    let (mut rd, mut wr) = UnixStream::pair().expect("pair");
    let mut frame = rr3_out_frame(
        Rr3PayloadType::Request,
        RR3_TASK_RRD,
        br#"{"id":5,"method":"rr3.register","params":{}}"#,
    );
    frame.header.src_task = 7;
    frame.header.dst_task = 99;
    rr_ipc::rr3_frame_write(&mut wr, &frame).expect("写首帧");
    drop(wr);
    let (resp_rd, resp_wr) = UnixStream::pair().expect("pair");
    let out = Arc::new(Mutex::new(resp_wr));
    let cred = crate::supervisor::Rr3PeerCred {
        uid: 4_000_000_000,
        pid: 7,
    };
    let end = super::handshake::rr3_hs_first(&mut rd, &out, cred).expect_err("未授权须拒");
    let Rr3End::Note(msg) = end else {
        panic!("未授权须带原因拒");
    };
    assert!(msg.contains("不在允许 UID 集"), "{msg}");
    let mut resp = resp_rd;
    let f = rr_ipc::rr3_frame_read_cap(&mut resp, rr_ipc::RR3_FRAMING_PLEN_CAP_DEFAULT)
        .expect("读到拒绝应答");
    let (_, body) = rr3_body_split(&f.payload).expect("前缀合法");
    let v: Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(v["error"]["code"], Rr3StatusCode::Permission as i32, "{v}");
}

/// S03-3：ctl 身份门正反例——非授权 UID 全拒；授权读放行；写操作另需写授权集。
#[test]
fn ctl_auth_check_matrix() {
    use std::collections::BTreeSet;
    let cred = |uid| crate::supervisor::Rr3PeerCred { uid, pid: 7 };
    let allowed: BTreeSet<u32> = [1000].into_iter().collect();
    let write_allowed: BTreeSet<u32> = [2000].into_iter().collect();
    let read = Rr3RpcMethod::CtlStatus;
    let write = Rr3RpcMethod::CtlReboot;
    assert!(super::ctl::rr3_ctl_auth_check(&read, cred(1000), &allowed, &write_allowed).is_ok());
    let e = super::ctl::rr3_ctl_auth_check(&read, cred(999), &allowed, &write_allowed)
        .expect_err("非授权 UID 读也拒");
    assert_eq!(e.0, Rr3StatusCode::Permission);
    let e = super::ctl::rr3_ctl_auth_check(&write, cred(1000), &allowed, &write_allowed)
        .expect_err("读授权不在写授权集须拒");
    assert_eq!(e.0, Rr3StatusCode::Permission);
    assert!(e.1.contains("写操作"), "{e:?}");
    assert!(super::ctl::rr3_ctl_auth_check(&write, cred(2000), &allowed, &write_allowed).is_err());
    let both: BTreeSet<u32> = [2000].into_iter().collect();
    assert!(super::ctl::rr3_ctl_auth_check(&write, cred(2000), &both, &both).is_ok());
}

/// `rr3_beat_handle` 的最小现场：本用例只碰计数与应答，不注册、不设看门狗；
/// supervisor 通道只占位（这条路径不发重启计划）。
fn rr3_test_ctx() -> Rr3ConnCtx {
    let (tx, _rx) = mpsc::channel();
    Rr3ConnCtx {
        shared: Arc::new(Mutex::new(RrdRegistry::new(20))),
        topics: Arc::new(Rr3TopicSet::default()),
        t0: Instant::now(),
        pre_register_timeout_ms: 1000,
        sup: Rr3Supervisor::rr3_new(tx),
        ctr_store: None,
        counters_gate: Arc::new(Mutex::new(crate::counters::Rr3CountersGate::rr3_new(
            1000, 8,
        ))),
        log_dir: std::env::temp_dir().join(format!("rr3-conn-test-{}", std::process::id())),
    }
}

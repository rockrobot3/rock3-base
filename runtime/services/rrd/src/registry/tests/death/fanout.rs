// SPDX-License-Identifier: Apache-2.0
//! 扇出路径：发起者排除、对端已 drop 的少计，不 panic。

use super::super::*;

/// fanout：跳过发起者；对端已 drop 只是少计，不 panic
#[test]
fn fanout_skips_peer() {
    let mut r = RrdRegistry::new(1000);
    let (txa, rxa) = chan();
    let (txb, rxb) = chan();
    let ta = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), txa, 0)
        .unwrap();
    r.rr3_reg_add(&facts("rr3-simb", 100, 500, "always"), txb, 0)
        .unwrap();
    let frame = Rr3Frame {
        header: rr_ipc::Rr3Header::rr3_hdr_broadcast(rr_ipc::opcode::SEND, 0),
        payload: vec![],
    };
    assert_eq!(r.rr3_reg_fanout(frame.clone(), ta), 1, "只发给非发起者");
    assert!(rxa.try_recv().is_err());
    assert!(rxb.try_recv().is_ok());
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        2,
        "0 不是任何模块的 task，两人都该收到"
    );
    assert!(rxa.try_recv().is_ok(), "上一行里发起者也不能被排除");
    drop(rxb);
    assert_eq!(r.rr3_reg_fanout(frame.clone(), ta), 0);
}

/// 有界队列满侧（0.0.8b 审计 B-5 初版；本轮审计修正）：容量用满即**丢当前帧、
/// 保留连接**——返回 0、计数 +1；队列腾空后下一帧自动续投。旧行为置 tx=None
/// 会让模块在心跳仍通的情况下永久失聪（没有重连信号），播放期积压即可触发。
#[test]
fn fanout_but_consumer() {
    let mut r = RrdRegistry::new(1000);
    let (tx, rx) = mpsc::sync_channel::<Rr3FanFrame>(1);
    let t = r
        .rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), tx, 0)
        .unwrap();
    let frame = Rr3Frame {
        header: rr_ipc::Rr3Header::rr3_hdr_broadcast(rr_ipc::opcode::SEND, 0),
        payload: vec![],
    };
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), t),
        0,
        "发起者自己永远被排除"
    );
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        1,
        "第一帧入队"
    );
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        0,
        "队列满 → 丢当前帧（不阻塞、不摘连接）"
    );
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        0,
        "仍满继续丢，但连接保留"
    );
    assert_eq!(
        r.rr3_reg_fan_dropped(),
        2,
        "积压丢帧总数必须可读（ctl.status 的 fan_dropped 列）"
    );
    assert_eq!(
        r.rr3_reg_health(0)[0].fan_dropped,
        2,
        "health 行必须点名慢消费者（不能只有一个全局总数）"
    );
    // 锁内只收集、放锁后落盘（续轮十七）：首次丢帧点名一行，取走即空
    let logs = r.rr3_logs_take();
    assert_eq!(logs.len(), 1, "每 64 帧点名一次：两次丢帧只应收集一行");
    assert!(
        logs[0].contains("广播积压丢帧 rr3-sima"),
        "待打印行必须点名慢消费者: {logs:?}"
    );
    assert!(r.rr3_logs_take().is_empty(), "取走即清空，不得重复打印");
    assert!(rx.try_recv().is_ok(), "已入队的帧不丢");
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        1,
        "队列腾空后自动续投（连接未被永久断投）"
    );
}

/// 收件端消失（writer 线程写超时收摊 → 通道 drop）→ 该连接**当场摘出投递面**：
/// 投递数不再计入、`tx` 置空（`rr3_reg_live` 转假），活连接不受牵连。
/// 这是"慢消费者不拖累全局"的最后一段闭环——写侧只负责让 writer 退出，
/// 回收由本分支完成；缺了它，扇出会一直往一条没人读的通道里塞帧并记 `fan_dropped`。
#[test]
fn fanout_drops_dead_writer() {
    let mut r = RrdRegistry::new(1000);
    let (txa, _rxa) = chan();
    let (txb, rxb) = chan();
    r.rr3_reg_add(&facts("rr3-sima", 100, 500, "always"), txa, 0)
        .unwrap();
    r.rr3_reg_add(&facts("rr3-simb", 100, 500, "always"), txb, 0)
        .unwrap();
    drop(rxb);
    let frame = frame_to(rr_bus::RR3_BROADCAST_DST_TASK);
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        1,
        "死连接不得计入投递数"
    );
    assert!(
        !r.rr3_reg_live("rr3-simb"),
        "Disconnected 必须把 tx 置空（此后不再投递）"
    );
    assert!(r.rr3_reg_live("rr3-sima"), "活连接不受牵连");
    assert_eq!(
        r.rr3_reg_fanout(frame.clone(), rr_bus::RR3_BROADCAST_DST_TASK),
        1,
        "置空后第二帧仍只投活连接"
    );
    assert_eq!(
        r.rr3_reg_fan_dropped(),
        0,
        "死连接的帧不算积压丢帧（两者是不同故障）"
    );
}

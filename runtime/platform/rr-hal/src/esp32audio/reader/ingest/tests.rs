// SPDX-License-Identifier: Apache-2.0
//! 会话内帧落账单测：好帧入环/就绪与溢丢打点一次、回执成败记账、坏帧双计数与
//! 千帧抽样点名、拆帧器弃扫计数；全部纯逻辑，不触串口/线程。

use std::sync::atomic::Ordering;

use rr_ipc::{
    opcode, rr3_base64_encode, rr3_body_encode, rr3_header_encode, FrameAssembler, Rr3Header,
    Rr3PayloadType,
};

use super::super::super::evt::{Rr3BoardFrameIn, Rr3Esp32AudioChunk, RR3_AUDIO_TOPIC};
use super::*;

fn rr3_core() -> Rr3Esp32AudioCore {
    crate::esp32audio::core::rr3_core_test(2, 16)
}

fn rr3_audio_frame(samples: &[u8]) -> Vec<u8> {
    let body = serde_json::json!({
        "topic": RR3_AUDIO_TOPIC,
        "seq": 1u32,
        "format": "s16le",
        "rate": 16000u32,
        "channels": 2u32,
        "ms": 128u64,
        "pcm_b64": rr3_base64_encode(samples),
    });
    let payload = rr3_body_encode(Rr3PayloadType::Event, body.to_string().as_bytes());
    let mut hdr = Rr3Header::rr3_hdr_broadcast(opcode::SEND, payload.len() as u32);
    hdr.trace_id = 0;
    hdr.timestamp_ns = 100;
    hdr.src_task = crate::esp32_uart::RR3_PERIPH_TASK;
    hdr.dst_task = crate::esp32audio::RR3_HOST_TASK;
    let mut out = rr3_header_encode(&hdr, &payload).to_vec();
    out.extend_from_slice(&payload);
    out
}

#[test]
fn take_audio_fills_ring_and_once_logs() {
    let core = rr3_core();
    let mut once = Rr3IngestLog::default();
    let mut streak = 7u64;
    let chunk = Rr3Esp32AudioChunk {
        rate: 16000,
        samples: vec![0x34, 0x12, 0x78, 0x56],
    };
    rr3_esp32_take(&core, &mut once, &mut streak, Rr3BoardFrameIn::Audio(chunk));
    assert_eq!(streak, 0, "好帧清连续坏帧计数");
    assert_eq!(core.chunks.load(Ordering::Relaxed), 1);
    assert_eq!(core.errs.load(Ordering::Relaxed), 0);
    let mut out = [0i16; 4];
    let n = core.ring.lock().unwrap().rr3_ring_take(&mut out, 2);
    assert_eq!(n, 2);
    assert_eq!(out[0], 0x1234);
    assert_eq!(out[1], 0x5678);
    let mut once2 = Rr3IngestLog {
        ready: true,
        ..Default::default()
    };
    rr3_audio_ready_once(&mut once2, 16000);
    rr3_overflow_once(&mut once2, 0);
    let mut o3 = Rr3IngestLog::default();
    rr3_overflow_once(&mut o3, 2);
    assert!(o3.overflow);
}

#[test]
fn reply_ack_once_and_error_logged() {
    let core = rr3_core();
    let mut once = Rr3IngestLog::default();
    let mut streak = 0u64;
    rr3_esp32_take(
        &core,
        &mut once,
        &mut streak,
        Rr3BoardFrameIn::Reply { id: 9, err: None },
    );
    assert!(once.ack);
    rr3_esp32_take(
        &core,
        &mut once,
        &mut streak,
        Rr3BoardFrameIn::Reply { id: 10, err: None },
    );
    rr3_esp32_take(
        &core,
        &mut once,
        &mut streak,
        Rr3BoardFrameIn::Reply {
            id: 11,
            err: Some("busy".into()),
        },
    );
    assert!(once.ack);
}

#[test]
fn miss_and_lost_dual_count_and_periodic_log() {
    let core = rr3_core();
    let mut streak = 0u64;
    let mut total = 0u64;
    rr3_esp32_miss(&core, &mut streak, &mut total, "bad");
    assert_eq!((streak, total), (1, 1));
    assert_eq!(core.errs.load(Ordering::Relaxed), 1);
    for _ in 0..999 {
        rr3_esp32_miss(&core, &mut streak, &mut total, "bad");
    }
    assert_eq!(total, 1000, "千帧抽样日志分支覆盖");
    assert_eq!(core.errs.load(Ordering::Relaxed), 1000);
    streak = 0;
    rr3_esp32_lost(&core, &mut streak, &mut total, 12, "discard");
    assert_eq!((streak, total), (1, 1001));
    assert_eq!(core.errs.load(Ordering::Relaxed), 1001);
}

#[test]
fn frames_loop_pulls_good_and_rejects_bad() {
    let core = rr3_core();
    let mut once = Rr3IngestLog::default();
    let mut asm = FrameAssembler::new();
    asm.feed(&rr3_audio_frame(&[0x00, 0x00, 0x01, 0x00]));
    let mut streak = 0u64;
    let mut total = 0u64;
    rr3_esp32_frames(&core, &mut asm, &mut once, &mut streak, &mut total);
    assert_eq!(core.chunks.load(Ordering::Relaxed), 1);
    assert_eq!(total, 0);
    assert!(once.ready);
    let mut bad = Rr3Header::rr3_hdr_broadcast(opcode::SEND, 4);
    bad.src_task = crate::esp32_uart::RR3_PERIPH_TASK;
    bad.dst_task = crate::esp32audio::RR3_HOST_TASK;
    rr3_esp32_frame(
        &core,
        &mut once,
        &mut streak,
        &mut total,
        bad,
        b"bad".to_vec(),
    );
    assert_eq!(total, 1);
    assert_eq!(streak, 1);
}

// SPDX-License-Identifier: Apache-2.0
//! rr-audio-mech crate 级单测（自 `lib.rs` 内联模块原样抽出，判据不变）：
//! VAD 起始/尾沿、静音窗与 speech_ms 结算。

use super::*;

const FRAME_MS: u64 = 20;
const CFG: Rr3VadConfig = Rr3VadConfig {
    rms_start: 1500,
    rms_tail: 1500,
    silence_tail_ms: 700,
    min_speech_ms: 200,
};

fn state() -> Rr3VadState {
    Rr3VadState::rr3_vad_new(CFG, FRAME_MS)
}

fn frame(amp: i16) -> [i16; 320] {
    [amp; 320]
}

#[test]
fn isqrt_edge_values() {
    let cases = [
        (0u64, 0u64),
        (1, 1),
        (2, 1),
        (3, 1),
        (4, 2),
        (8, 2),
        (9, 3),
        (15, 3),
        (16, 4),
        (24, 4),
        (25, 5),
        (9_000_000, 3000),
        (8_999_999, 2999),
        (320 * 3000i64.pow(2) as u64, 53_665),
    ];
    for (x, want) in cases {
        assert_eq!(rr3_isqrt(x), want, "isqrt({x})");
    }
    assert_eq!(rr3_isqrt(u64::MAX), 4_294_967_295);
}

#[test]
fn frame_rms_frames() {
    assert_eq!(rr3_frame_rms(&[]), 0);
    assert_eq!(rr3_frame_rms(&[0; 320]), 0);
    assert_eq!(rr3_frame_rms(&frame(3000)), 3000);
    assert_eq!(rr3_frame_rms(&frame(-3000)), 3000);
}

/// golden 向量：常幅 3000 连喂 10 帧（200ms）→ 第 10 帧发 Onset。
#[test]
fn retune_thr_frames() {
    let mut vad = state();
    for _ in 0..10 {
        assert_eq!(vad.rr3_vad_feed(&frame(1000)), None);
    }
    vad.rr3_vad_retune(Rr3VadConfig {
        rms_start: 800,
        ..CFG
    });
    for _ in 0..9 {
        assert_eq!(vad.rr3_vad_feed(&frame(1000)), None);
    }
    assert!(matches!(
        vad.rr3_vad_feed(&frame(1000)),
        Some(Rr3VadEdge::Onset { .. })
    ));
}

#[test]
fn constant_boundary() {
    let mut vad = state();
    for i in 1..10u32 {
        assert_eq!(vad.rr3_vad_feed(&frame(3000)), None, "第 {i} 帧不该发边沿");
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(3000)),
        Some(Rr3VadEdge::Onset {
            rms_peak: 3000,
            speech_ms: 200
        })
    );
}

/// golden 向量：起音后 5 帧语音 + 35 帧静音 → speech_ms=300 的 Offset。
#[test]
fn speech_tail_net_ms() {
    let mut vad = state();
    for _ in 0..10 {
        vad.rr3_vad_feed(&frame(3000));
    }
    for _ in 0..5 {
        assert_eq!(vad.rr3_vad_feed(&frame(3000)), None);
    }
    for i in 1..35u32 {
        assert_eq!(vad.rr3_vad_feed(&frame(0)), None, "静音第 {i} 帧不该发边沿");
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(0)),
        Some(Rr3VadEdge::Offset { speech_ms: 300 })
    );
}

/// 短于 min_speech_ms 的 blip 不发任何边沿。
#[test]
fn blip_min_nothing() {
    let mut vad = state();
    for _ in 0..5 {
        assert_eq!(vad.rr3_vad_feed(&frame(3000)), None);
    }
    for _ in 0..60 {
        assert_eq!(vad.rr3_vad_feed(&frame(0)), None, "blip 后静音不得补发边沿");
    }
}

/// rms_peak 取起音窗内的最大帧 RMS。
#[test]
fn onset_rms_window() {
    let mut vad = state();
    for _ in 0..3 {
        assert_eq!(vad.rr3_vad_feed(&frame(2000)), None);
    }
    for _ in 0..6 {
        assert_eq!(vad.rr3_vad_feed(&frame(4000)), None);
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(4000)),
        Some(Rr3VadEdge::Onset {
            rms_peak: 4000,
            speech_ms: 200
        })
    );
}

#[test]
fn silence_any_edge() {
    let mut vad = state();
    for _ in 0..200 {
        assert_eq!(vad.rr3_vad_feed(&frame(0)), None);
    }
}

/// 滞回：语音态用 rms_tail 判静音，起音档与收尾档互不串用。
#[test]
fn tail_thr_start_tail() {
    let mut vad = Rr3VadState::rr3_vad_new(
        Rr3VadConfig {
            rms_tail: 800,
            ..CFG
        },
        FRAME_MS,
    );
    for _ in 0..10 {
        vad.rr3_vad_feed(&frame(1500));
    }
    for _ in 0..60 {
        assert_eq!(
            vad.rr3_vad_feed(&frame(1000)),
            None,
            "1000 ≥ tail 800：语音态内不得判停"
        );
    }
    for _ in 0..34 {
        assert_eq!(vad.rr3_vad_feed(&frame(0)), None);
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(0)),
        Some(Rr3VadEdge::Offset { speech_ms: 1400 })
    );
}

/// 判停中途恢复有声：silence_ms 清零重新数，净 speech_ms 继续累计。
#[test]
fn mid_tail_window() {
    let mut vad = state();
    for _ in 0..10 {
        vad.rr3_vad_feed(&frame(3000));
    }
    for _ in 0..30 {
        assert_eq!(vad.rr3_vad_feed(&frame(0)), None);
    }
    for _ in 0..10 {
        assert_eq!(vad.rr3_vad_feed(&frame(3000)), None);
    }
    for i in 1..35u32 {
        assert_eq!(
            vad.rr3_vad_feed(&frame(0)),
            None,
            "恢复后静音第 {i} 帧不该发边沿"
        );
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(0)),
        Some(Rr3VadEdge::Offset { speech_ms: 400 })
    );
}

/// 等号边界：rms == rms_start 算有声。
#[test]
fn rms_thr_as_speech() {
    let mut vad = state();
    for _ in 0..9 {
        assert_eq!(vad.rr3_vad_feed(&frame(1500)), None);
    }
    assert_eq!(
        vad.rr3_vad_feed(&frame(1500)),
        Some(Rr3VadEdge::Onset {
            rms_peak: 1500,
            speech_ms: 200
        })
    );
}

/// 最新帧 RMS 与语音态查询（批839）：底噪统计复用喂帧结果，不重扫样点；
/// 自适应整定据此只在空闲帧采样。
#[test]
fn vad_accessors() {
    let cfg = Rr3VadConfig {
        rms_start: 1000,
        rms_tail: 1000,
        silence_tail_ms: 100,
        min_speech_ms: 20,
    };
    let mut v = Rr3VadState::rr3_vad_new(cfg, FRAME_MS);
    assert_eq!(v.rr3_last_rms(), 0, "未喂帧无读数");
    assert!(!v.rr3_in_speech());
    assert!(
        v.rr3_vad_feed(&[300i16; 320]).is_none(),
        "300 < 1000 不起音"
    );
    assert_eq!(v.rr3_last_rms(), 300);
    assert!(!v.rr3_in_speech());
    assert!(v.rr3_vad_feed(&[3000i16; 320]).is_some(), "20ms 起音");
    assert!(v.rr3_in_speech(), "起音后进语音态");
    assert_eq!(v.rr3_last_rms(), 3000);
}

/// 句中 200ms 停顿不得切断（表格"VAD 误判 / 句中临时停顿 200ms"验收点）：
/// 语音 300ms → 静音 200ms → 语音 300ms 只发一个 Onset；静音累计到判停窗
/// （400ms）才发 Offset——判停窗短于句中换气会把整句切成两段，ASR 只拿到前半句。
#[test]
fn vad_keeps_mid_pause() {
    use alloc::vec::Vec;
    let cfg = Rr3VadConfig {
        rms_start: 1500,
        rms_tail: 1500,
        silence_tail_ms: 400,
        min_speech_ms: 200,
    };
    let mut v = Rr3VadState::rr3_vad_new(cfg, FRAME_MS);
    let loud = [3000i16; 320];
    let quiet = [0i16; 320];
    let mut edges = Vec::new();
    for _ in 0..15 {
        edges.extend(v.rr3_vad_feed(&loud));
    }
    for _ in 0..10 {
        edges.extend(v.rr3_vad_feed(&quiet));
    }
    assert_eq!(edges.len(), 1, "200ms 停顿不得发 Offset：{edges:?}");
    for _ in 0..15 {
        edges.extend(v.rr3_vad_feed(&loud));
    }
    assert_eq!(edges.len(), 1, "复说不得重复 Onset：{edges:?}");
    for _ in 0..20 {
        edges.extend(v.rr3_vad_feed(&quiet));
    }
    assert_eq!(edges.len(), 2, "满判停窗才收尾：{edges:?}");
    assert!(matches!(edges[1], Rr3VadEdge::Offset { .. }), "{edges:?}");
}

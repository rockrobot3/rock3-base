// SPDX-License-Identifier: Apache-2.0
//! 本地语音机制核：VAD 边沿检测 + 双麦 TDOA 判向 + 多通道下混，整数运算，零平台依赖。
//!
//! VAD：每帧（20ms）调用 [`Rr3VadState::rr3_vad_feed`]，状态机只在**边沿**返回 `Some`：
//! `rms ≥ rms_start` 连续 ≥ min_speech_ms → Onset；`rms < rms_tail` 连续 ≥
//! silence_tail_ms → Offset。滞回（`rms_tail ≤ rms_start`；两者相等即无滞回）是内建语义，
//! 自适应见 [`noise`]。
//!
//! DoA：判向窗上做 plain 时域互相关，lag>0 = 右麦先到 = 声源在右；Q7 亚样本抛物线 +
//! 256 格 asin 出整度。整数纪律：RMS 走 `isqrt(sum_sq / n)`，DoA 全程整数——golden
//! 向量要求任何机器逐位一致。

#![no_std]

extern crate alloc;

mod chan;
mod doa;
mod doa_track;
mod noise;
mod pcm;
mod pcm_stream;
mod spool;
mod wav;

pub use chan::{rr3_chan_pick, rr3_chan_take, rr3_pcm_best_channel};
pub use doa::{rr3_doa_fix, rr3_frames_per_tick, Rr3DoaBin, Rr3DoaCfg, Rr3DoaFix};
pub use doa_track::Rr3DoaTrack;
pub use noise::{rr3_vad_tune, Rr3NoiseEst, Rr3VadTune, RR3_NOISE_FRAMES};
pub use pcm::{rr3_pcm_ms, rr3_pcm_stereo, rr3_wav_info, rr3_wav_pcm, Rr3WavInfo, Rr3WavPcm};
pub use pcm_stream::Rr3PcmStream;
pub use spool::{
    rr3_hdr_decode, rr3_hdr_encode, Rr3HdrErr, Rr3SegInfo, Rr3Spool, Rr3SpoolErr, Rr3SpoolIo,
    RR3_SPOOL_DATA, RR3_SPOOL_HDR, RR3_SPOOL_MAGIC, RR3_SPOOL_PCM, RR3_SPOOL_SECTOR, RR3_SPOOL_VER,
};
pub use wav::rr3_wav_header;

/// VAD 参数（策略量由装配注入；机制件零策略载荷）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3VadConfig {
    /// 起音阈值（帧 RMS ≥ 它才算"有声"）
    pub rms_start: i64,
    /// 收尾阈值（语音态内帧 RMS < 它才算静音；须 ≤ `rms_start`）
    pub rms_tail: i64,
    /// 判停尾静音：在语音中连续静音达到此时长 → Offset
    pub silence_tail_ms: u64,
    /// 最短语音：起音须连续保持此时长才认（防瞬态 blip 误触发）
    pub min_speech_ms: u64,
}

impl Default for Rr3VadConfig {
    fn default() -> Self {
        Self {
            rms_start: 1500,
            rms_tail: 1500,
            silence_tail_ms: 700,
            min_speech_ms: 200,
        }
    }
}

/// 边沿事件（映射到 `rr3-sense/audio/vad_start` 的负载字段）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3VadEdge {
    /// 起音：`rms_peak` 是起音窗内的峰值帧 RMS，`speech_ms` 是达到 min_speech 的时长
    Onset { rms_peak: i64, speech_ms: u64 },
    /// 判停：`speech_ms` 是本次语音段的净有声时长（不含尾静音）
    Offset { speech_ms: u64 },
}

/// VAD 状态机（每模块一份，非线程安全——主循环单线程喂）
pub struct Rr3VadState {
    cfg: Rr3VadConfig,
    frame_ms: u64,
    in_speech: bool,
    /// 起音窗内连续有声时长（below 一帧即清零）
    above_ms: u64,
    /// 判停窗内连续静音时长（above 一帧即清零）
    silence_ms: u64,
    /// 本次语音段的净有声时长
    speech_ms: u64,
    /// 起音窗内峰值帧 RMS
    rms_peak: i64,
    /// 最近一帧 RMS（批839：底噪统计复用同一份计算，不重扫样点）
    last_rms: i64,
}

/// 整数平方根（牛顿二分）：`isqrt(x)` = ⌊√x⌋。sum_sq/n 最大约
/// 320 × 32767² ≈ 3.4e11，u64 绰绰有余；`mid <= x / mid` 的写法避免 mid*mid 溢出。
pub fn rr3_isqrt(x: u64) -> u64 {
    if x < 2 {
        return x;
    }
    rr3_isqrt_scan(x)
}

/// 二分求整数平方根（`x ≥ 2`）。
fn rr3_isqrt_scan(x: u64) -> u64 {
    let (mut lo, mut hi, mut ans) = (1u64, x, 1u64);
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        if mid <= x / mid {
            ans = mid;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    ans
}

/// 帧 RMS（整数）：空帧按 0 处理
pub fn rr3_frame_rms(samples: &[i16]) -> i64 {
    if samples.is_empty() {
        return 0;
    }
    let sum_sq: u64 = samples
        .iter()
        .map(|&s| {
            let v = s as i64;
            (v * v) as u64
        })
        .sum();
    rr3_isqrt(sum_sq / samples.len() as u64) as i64
}

impl Rr3VadState {
    pub fn rr3_vad_new(cfg: Rr3VadConfig, frame_ms: u64) -> Self {
        Self {
            cfg,
            frame_ms,
            in_speech: false,
            above_ms: 0,
            silence_ms: 0,
            speech_ms: 0,
            rms_peak: 0,
            last_rms: 0,
        }
    }

    /// 运行期换判据（滞回：起音用高档、收尾用低档）。只换阈值，不重置状态机。
    pub fn rr3_vad_retune(&mut self, cfg: Rr3VadConfig) {
        self.cfg = cfg;
    }

    /// 最近一帧 RMS（`rr3_vad_feed` 内已算，底噪统计直接取用）。
    pub fn rr3_last_rms(&self) -> i64 {
        self.last_rms
    }

    /// 语音态查询（自适应整定只在空闲帧上采底噪，避免把语音计入噪声中位）。
    pub fn rr3_in_speech(&self) -> bool {
        self.in_speech
    }

    /// 喂一帧采样，返回边沿（无边沿返回 `None`）。
    /// 判定按**帧 RMS**整帧二值化：一帧内不做过渡带。
    pub fn rr3_vad_feed(&mut self, samples: &[i16]) -> Option<Rr3VadEdge> {
        let rms = rr3_frame_rms(samples);
        self.last_rms = rms;
        if !self.in_speech {
            return self.rr3_vad_onset(rms);
        }
        self.rr3_vad_tail(rms)
    }

    /// 非语音态：起音窗积累（`min_speech_ms` 到点发 Onset；below 一帧即清零）。
    fn rr3_vad_onset(&mut self, rms: i64) -> Option<Rr3VadEdge> {
        if rms >= self.cfg.rms_start {
            self.above_ms += self.frame_ms;
            self.rms_peak = self.rms_peak.max(rms);
            if self.above_ms >= self.cfg.min_speech_ms {
                self.in_speech = true;
                self.speech_ms = self.above_ms;
                self.silence_ms = 0;
                return Some(Rr3VadEdge::Onset {
                    rms_peak: self.rms_peak,
                    speech_ms: self.speech_ms,
                });
            }
        } else {
            // below 一帧即清零起音窗：瞬态 blip 永远攒不满 min_speech_ms
            self.above_ms = 0;
            self.rms_peak = 0;
        }
        None
    }

    /// 语音态：净有声时长累计 / 判停窗积累（`silence_tail_ms` 到点发 Offset）。
    fn rr3_vad_tail(&mut self, rms: i64) -> Option<Rr3VadEdge> {
        if rms >= self.cfg.rms_tail {
            self.silence_ms = 0;
            self.speech_ms += self.frame_ms;
            return None;
        }
        self.rr3_tail_silence()
    }

    /// 静音尾段：攒够静音尾即报 offset 并清窗。
    fn rr3_tail_silence(&mut self) -> Option<Rr3VadEdge> {
        self.silence_ms += self.frame_ms;
        if self.silence_ms < self.cfg.silence_tail_ms {
            return None;
        }
        self.in_speech = false;
        let speech_ms = self.speech_ms;
        self.above_ms = 0;
        self.silence_ms = 0;
        self.speech_ms = 0;
        self.rms_peak = 0;
        Some(Rr3VadEdge::Offset { speech_ms })
    }
}

#[cfg(test)]
mod tests;

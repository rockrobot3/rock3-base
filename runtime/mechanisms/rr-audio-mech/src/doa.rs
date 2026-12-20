// SPDX-License-Identifier: Apache-2.0
//! DoA 粗判向：本件只吃原始 L/R 对做时差判向（多通道下混在 [`crate::chan`]）。
//!
//! 双麦**到达时差（TDOA）**判向：plain 时域互相关 `cc[d] = Σ_t R[t]·L[t+d]`，
//! lag>0 = R 先到 = 声源在右；frame[0] = 物理右麦、frame[1] = 物理左麦（板上实测锚定）。
//!
//! 搜索域钉死物理可达范围 ±lag_max（15cm 基线 @16k = ±7 样本）。plain 时域而非
//! FFT/PHAT：离线对拍与限带 FFT 版同号同档，零浮点零滤波器，golden 纪律最短路径。
//!
//! 整型化（golden 纪律，任何机器逐位一致）：① 互相关 i64 累加（窗 16000 帧 ×
//! 32767² ≈ 1.7e13）；② 亚样本抛物线定标 Q7：sub = 32·(y0−y2)/(2y1−y0−y2)，
//! clamp [−64, 64]；③ lag_Q7 × K_Q15 >> 7 反演 sinθ，经 256 格 asin 查表出整度。
//!
//! 能量门：窗内任一帧 rms ≥ `window_rms_min` 才判；置信度 `conf_q15` 低值由策略面丢弃。

use alloc::vec;
use alloc::vec::Vec;

use crate::rr3_isqrt;

// ---------- 帧节拍换算 ----------

/// 一次采集节拍读多少帧：`rate × frame_ms / 1000`（16000×20 = 320 帧）。
pub fn rr3_frames_per_tick(sample_rate_hz: u32, frame_ms: u64) -> usize {
    let n = sample_rate_hz as u128 * frame_ms as u128 / 1000;
    n.min(usize::MAX as u128) as usize
}

// ---------- DoA 配置与结果 ----------

/// DoA 判向窗配置形状：TDOA 机制面所需的全部策略量一次注入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3DoaCfg {
    pub sample_rate_hz: u32,
    pub frame_ms: u64,
    pub mic_baseline_mm: u32,
    pub window_rms_min: i64,
    pub bin_threshold_deg: i32,
    /// 物理通道序校准：+1 = 帧内 ch0 在物理左；-1 = 通道序反向（换装/接线后按
    /// 真板标定注入）。只翻判向符号，不改 TDOA/基线/阈值。
    pub sign: i32,
}

/// DoA 分档（±90° 值域的三档离散）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3DoaBin {
    /// 声源在左（θ < -threshold_deg）
    Left,
    /// 声源在正前附近（-threshold_deg ≤ θ ≤ threshold_deg）
    Center,
    /// 声源在右（θ > threshold_deg）
    Right,
}

impl Rr3DoaBin {
    pub fn rr3_doa_bin_as_str(&self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
}

/// 一次判向结果：连续角（度，-90..=90，负=左）+ 三档离散档位 + 归一化互相关
/// 峰值置信度（Q15，0..=32767）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3DoaFix {
    pub deg: i32,
    pub bin: Rr3DoaBin,
    pub conf_q15: i32,
}

/// 声速（mm/s，20°C 空气 ~343 m/s）：机制面物理常量，换环境校准随换装批。
const RR3_SOUND_MM_PER_S: i64 = 343_000;

/// 256 格 asin 查表（度）：`RR3_ASIN_DEG_LUT[i] = round(asin((i − 128) / 128))`，
/// i ∈ [0, 256] 覆盖 sinθ ∈ [−1, 1] 全值域。生成式一次性钉死，运行期零浮点。
const RR3_ASIN_DEG_LUT: [i32; 257] = [
    -90, -83, -80, -78, -76, -74, -72, -71, -70, -68, -67, -66, -65, -64, -63, -62, -61, -60, -59,
    -58, -58, -57, -56, -55, -54, -54, -53, -52, -51, -51, -50, -49, -49, -48, -47, -47, -46, -45,
    -45, -44, -43, -43, -42, -42, -41, -40, -40, -39, -39, -38, -38, -37, -36, -36, -35, -35, -34,
    -34, -33, -33, -32, -32, -31, -31, -30, -29, -29, -28, -28, -27, -27, -26, -26, -25, -25, -24,
    -24, -23, -23, -23, -22, -22, -21, -21, -20, -20, -19, -19, -18, -18, -17, -17, -16, -16, -15,
    -15, -14, -14, -14, -13, -13, -12, -12, -11, -11, -10, -10, -9, -9, -9, -8, -8, -7, -7, -6, -6,
    -5, -5, -4, -4, -4, -3, -3, -2, -2, -1, -1, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7,
    7, 8, 8, 9, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 14, 15, 15, 16, 16, 17, 17, 18, 18,
    19, 19, 20, 20, 21, 21, 22, 22, 23, 23, 23, 24, 24, 25, 25, 26, 26, 27, 27, 28, 28, 29, 29, 30,
    31, 31, 32, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 38, 38, 39, 39, 40, 40, 41, 42, 42, 43, 43,
    44, 45, 45, 46, 47, 47, 48, 49, 49, 50, 51, 51, 52, 53, 54, 54, 55, 56, 57, 58, 58, 59, 60, 61,
    62, 63, 64, 65, 66, 67, 68, 70, 71, 72, 74, 76, 78, 80, 83, 90,
];

/// DoA 分档：`|θ| ≤ threshold_deg` 落中档，否则左/右档。
fn rr3_doa_bin_of(deg: i32, threshold_deg: i32) -> Rr3DoaBin {
    if deg < -threshold_deg {
        Rr3DoaBin::Left
    } else if deg > threshold_deg {
        Rr3DoaBin::Right
    } else {
        Rr3DoaBin::Center
    }
}

/// 判向窗 TDOA 判向。返回 `None` 的情形：单声道（channels < 2）/ 空窗 /
/// 基线为 0（无几何可换算）/ 能量门不过（全静音或欠能量窗）。
/// `samples` = 判向窗快照（帧交错：帧内 ch 通道，R=0/L=1）。
pub fn rr3_doa_fix(samples: &[i16], channels: u8, cfg: &Rr3DoaCfg) -> Option<Rr3DoaFix> {
    let (ch, frames) = rr3_doa_gate(samples, channels, cfg)?;
    // 物理 lag 上限：round(sr·基线/声速)——15cm @16k = round(6.997) = 7。
    // 用 u128 算避免 sr×基线/2×sr 溢出；超过窗帧数的 lag 互相关恒 0，按 frames 截顶。
    let sr_mm = cfg.sample_rate_hz as u128 * cfg.mic_baseline_mm as u128;
    let lag_phys = (2 * sr_mm + RR3_SOUND_MM_PER_S as u128) / (2 * RR3_SOUND_MM_PER_S as u128);
    let lag_max = usize::try_from(lag_phys).ok()?.min(frames);
    let half = lag_max + 1;
    let cc = rr3_doa_cc(samples, ch, frames, half);
    let (lag_q7, peak) = rr3_doa_peak(&cc, lag_max, half);
    // sinθ = lag·声速/(sr·基线)：K_Q15 定标（Q7 lag → Q15 sinθ），查表出整度
    let k_q15 = RR3_SOUND_MM_PER_S as u128 * 32768 / sr_mm;
    let sin_q15 = ((lag_q7 as i128 * k_q15 as i128) >> 7).clamp(-32768, 32767) as i32;
    let idx = (((sin_q15 + 32768) * 256 + 32768) >> 16) as usize;
    let deg = if cfg.sign < 0 {
        -RR3_ASIN_DEG_LUT[idx]
    } else {
        RR3_ASIN_DEG_LUT[idx]
    };
    let bin = rr3_doa_bin_of(deg, cfg.bin_threshold_deg);
    let conf_q15 = rr3_doa_conf(samples, ch, peak);
    Some(Rr3DoaFix { deg, bin, conf_q15 })
}

/// 归一化互相关峰值置信度（Q15）：`|peak| / √(ΣL²·ΣR²)`。分母按两通道能量
/// 开方后相乘（避免平方和相乘溢出），相干源接近 32767，独立噪声低值。
fn rr3_doa_conf(samples: &[i16], ch: usize, peak: i64) -> i32 {
    let (sq_l, sq_r) = rr3_sq_pair(samples, ch);
    let den = rr3_isqrt(sq_l) as u128 * rr3_isqrt(sq_r) as u128;
    if den == 0 {
        return 0;
    }
    ((peak.unsigned_abs() as u128 * 32768) / den).min(32767) as i32
}

/// 形状门 + 能量门：通道/基线/帧数合法且至少一采集帧 rms ≥ 阈值才继续。
fn rr3_doa_gate(samples: &[i16], channels: u8, cfg: &Rr3DoaCfg) -> Option<(usize, usize)> {
    let ch = rr3_doa_shape(channels, cfg)?;
    let frames = samples.len() / ch;
    if frames == 0 {
        return None;
    }
    if !rr3_doa_loud(samples, ch, cfg) {
        return None;
    }
    Some((ch, frames))
}

/// 形状门：通道数/基线/采样率合法才继续（单声道/零基线/零采样率无方向可判）。
fn rr3_doa_shape(channels: u8, cfg: &Rr3DoaCfg) -> Option<usize> {
    if channels < 2 || cfg.mic_baseline_mm == 0 || cfg.sample_rate_hz == 0 {
        return None;
    }
    Some(channels as usize)
}

/// 能量门（门内任一采集帧 rms 过阈即过；阈值²×帧长定标比较，免 isqrt）。
fn rr3_doa_loud(samples: &[i16], ch: usize, cfg: &Rr3DoaCfg) -> bool {
    let min = cfg.window_rms_min.max(0) as u64;
    if min == 0 {
        return true;
    }
    let raw = (cfg.sample_rate_hz as u128 * cfg.frame_ms as u128) / 1000;
    let Ok(frame_len) = usize::try_from(raw.max(1)) else {
        return false;
    };
    let Some(span) = ch.checked_mul(frame_len) else {
        return false;
    };
    if span > samples.len() {
        return false;
    }
    let gate_sq = min.saturating_mul(min).saturating_mul(frame_len as u64);
    rr3_any_loud(samples, ch, frame_len, gate_sq)
}

/// 门内任一采集帧 rms 过阈即过。
fn rr3_any_loud(samples: &[i16], ch: usize, frame_len: usize, gate_sq: u64) -> bool {
    samples
        .chunks_exact(ch * frame_len)
        .any(|fr| rr3_doa_frame_loud(fr, ch, gate_sq))
}

/// 单采集帧的 L/R 能量门（i16 取绝对值后平方累加）。
fn rr3_doa_frame_loud(fr: &[i16], ch: usize, gate_sq: u64) -> bool {
    let (sq_l, sq_r) = rr3_sq_pair(fr, ch);
    sq_l >= gate_sq || sq_r >= gate_sq
}

/// 单采集帧的 L/R 平方和（`(左, 右)`）。
fn rr3_sq_pair(fr: &[i16], ch: usize) -> (u64, u64) {
    let (mut sq_l, mut sq_r) = (0u64, 0u64);
    let mut i = 0;
    while i + 1 < fr.len() {
        let v = (fr[i] as i64).unsigned_abs();
        sq_l += v * v;
        let w = (fr[i + 1] as i64).unsigned_abs();
        sq_r += w * w;
        i += ch;
    }
    (sq_l, sq_r)
}

/// 互相关积分：cc[d] = Σ_t R[t]·L[t+d]，d ∈ [−(lag_max+1), lag_max+1]。
fn rr3_doa_cc(samples: &[i16], ch: usize, frames: usize, half: usize) -> Vec<i64> {
    let mut cc = vec![0i64; 2 * half + 1];
    for (i, slot) in cc.iter_mut().enumerate() {
        *slot = rr3_doa_lag(samples, ch, frames, i as i64 - half as i64);
    }
    cc
}

/// 单个 lag 的互相关：`Σ_t R[t]·L[t+d]`（d 正负两向；d 越出帧数即 0）。
fn rr3_doa_lag(samples: &[i16], ch: usize, frames: usize, d: i64) -> i64 {
    if d >= 0 {
        return rr3_doa_lag_fwd(samples, ch, frames, d as usize);
    }
    rr3_doa_lag_back(samples, ch, frames, (-d) as usize)
}

/// 反向 lag 的互相关（`L` 领先 `off` 帧）。
fn rr3_doa_lag_back(samples: &[i16], ch: usize, frames: usize, off: usize) -> i64 {
    let mut acc: i64 = 0;
    for t in off..frames {
        acc += samples[t * ch] as i64 * samples[(t - off) * ch + 1] as i64;
    }
    acc
}

/// 正向 lag 的互相关（`d` 越出帧数即 0）。
fn rr3_doa_lag_fwd(samples: &[i16], ch: usize, frames: usize, dd: usize) -> i64 {
    let mut acc: i64 = 0;
    if dd < frames {
        for t in 0..frames - dd {
            acc += samples[t * ch] as i64 * samples[(t + dd) * ch + 1] as i64;
        }
    }
    acc
}

/// 峰值 + 整数抛物线亚样本（Q7）：峰值搜索限物理域 [−lag_max, lag_max]；
/// 返回 `(lag_q7, 峰值绝对值)` 供置信度复用同一峰值。
fn rr3_doa_peak(cc: &[i64], lag_max: usize, half: usize) -> (i64, i64) {
    let (best, bv) = rr3_doa_argmax(cc, lag_max, half);
    let y0 = cc[(best - 1 + half as i64) as usize].abs();
    let y2 = cc[(best + 1 + half as i64) as usize].abs();
    let den = 2 * bv as i128 - y0 as i128 - y2 as i128;
    let sub = if den > 0 {
        (((y0 as i128 - y2 as i128) * 32) / den).clamp(-64, 64) as i64
    } else {
        0
    };
    (best.saturating_mul(128).saturating_add(sub), bv)
}

/// 物理域内峰值搜索（域外次峰按构造剔除）。
fn rr3_doa_argmax(cc: &[i64], lag_max: usize, half: usize) -> (i64, i64) {
    let mut best = 0i64;
    let mut bv = -1i64;
    for d in -(lag_max as i64)..=(lag_max as i64) {
        let v = cc[(d + half as i64) as usize].abs();
        if v > bv {
            bv = v;
            best = d;
        }
    }
    (best, bv)
}

#[cfg(test)]
mod tests;

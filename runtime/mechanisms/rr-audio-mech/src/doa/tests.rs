// SPDX-License-Identifier: Apache-2.0
//! doa 的单测（自同名单测模块原样抽出，判据不变）：确定性宽带源的时差判向、
//! 亚样本插值、能量门与三通道不影响 L/R 对的边界。

use alloc::vec;

use super::*;

/// 确定性宽带源：xorshift32(13,17,5) 高 16 位带符号截取 × amp 定标。
struct Xorshift(u32);

impl Xorshift {
    fn next_i16_scaled(&mut self, amp: i32) -> i16 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        let v = (x as i32) >> 16;
        ((v * amp) >> 15) as i16
    }
}

/// 延迟立体声窗：τ>0 声源在右（R 无延迟、L 延迟 |τ|），τ<0 反之。
fn delayed_stereo(tau: i32, frames: usize, amp: i32) -> Vec<i16> {
    let mut xs = Xorshift(0x1234_5678);
    let u: Vec<i16> = (0..frames + tau.unsigned_abs() as usize)
        .map(|_| xs.next_i16_scaled(amp))
        .collect();
    let (r, l): (Vec<i16>, Vec<i16>) = if tau >= 0 {
        (u[tau as usize..].to_vec(), u[..frames].to_vec())
    } else {
        (u[..frames].to_vec(), u[(-tau) as usize..].to_vec())
    };
    (0..frames).flat_map(|t| [r[t], l[t]]).collect()
}

/// 独立双通道噪声（两麦不相关）：置信度低值判据的输入。
fn uncorrelated_stereo(frames: usize, amp: i32) -> Vec<i16> {
    let mut a = Xorshift(0x1234_5678);
    let mut b = Xorshift(0x9e37_79b9);
    (0..frames)
        .flat_map(|_| [a.next_i16_scaled(amp), b.next_i16_scaled(amp)])
        .collect()
}

fn doa_cfg() -> Rr3DoaCfg {
    Rr3DoaCfg {
        sample_rate_hz: 16000,
        frame_ms: 20,
        mic_baseline_mm: 150,
        window_rms_min: 800,
        bin_threshold_deg: 30,
        sign: 1,
    }
}

#[test]
fn frame_reg_odd_rates() {
    assert_eq!(rr3_frames_per_tick(16000, 20), 320, "登记配置的黄金值");
    assert_eq!(rr3_frames_per_tick(16000, 10), 160);
    assert_eq!(rr3_frames_per_tick(8000, 20), 160);
    assert_eq!(rr3_frames_per_tick(22050, 20), 441, "22050×20/1000 整除");
    assert_eq!(
        rr3_frames_per_tick(16000, 0),
        0,
        "0ms 节拍读 0 帧（不 panic）"
    );
}

/// 边界：零采样率无方向可判（不除零 panic）；极端配置不溢出、不按物理 lag
/// 分配超大表（lag 按窗帧数截顶）。
#[test]
fn zero_rate_and_extreme_cfg() {
    let mut cfg = doa_cfg();
    cfg.sample_rate_hz = 0;
    assert_eq!(
        rr3_doa_fix(&delayed_stereo(4, 320, 3000), 2, &cfg),
        None,
        "零采样率不得除零 panic"
    );
    assert_eq!(rr3_frames_per_tick(u32::MAX, u64::MAX), usize::MAX);
    let samples = delayed_stereo(2, 320, 3000);
    let mut huge = doa_cfg();
    huge.mic_baseline_mm = u32::MAX;
    let fix = rr3_doa_fix(&samples, 2, &huge).expect("巨大基线按窗截顶仍可判");
    assert!((-90..=90).contains(&fix.deg));
    let mut gate = doa_cfg();
    gate.frame_ms = u64::MAX;
    gate.window_rms_min = i64::MAX;
    assert_eq!(
        rr3_doa_fix(&samples, 2, &gate),
        None,
        "超大帧长能量门不溢出"
    );
}

/// golden 向量：延迟反演逐位钉死——符号、lag 上限、Q7、K_Q15、asin 查表。
#[test]
fn tdoa_delay_bins_pm90() {
    let cfg = doa_cfg();
    for (tau, want_deg, want_bin) in [
        (-7, -90, Rr3DoaBin::Left),
        (-4, -35, Rr3DoaBin::Left),
        (-2, -17, Rr3DoaBin::Center),
        (0, 0, Rr3DoaBin::Center),
        (2, 17, Rr3DoaBin::Center),
        (4, 35, Rr3DoaBin::Right),
        (7, 90, Rr3DoaBin::Right),
    ] {
        let samples = delayed_stereo(tau, 3200, 3000);
        let fix = rr3_doa_fix(&samples, 2, &cfg).unwrap_or_else(|| panic!("tau={tau} 应判出"));
        assert_eq!(fix.deg, want_deg, "tau={tau} 反演角");
        assert_eq!(fix.bin, want_bin, "tau={tau} 档位");
    }
}

/// 符号校准注入面：同一 TDOA 窗换 `sign` 即翻左右，角度取反。
#[test]
fn sign_left_right() {
    let samples = delayed_stereo(4, 3200, 3000);
    let normal = rr3_doa_fix(&samples, 2, &doa_cfg()).unwrap();
    let mut flipped = doa_cfg();
    flipped.sign = -1;
    let inv = rr3_doa_fix(&samples, 2, &flipped).unwrap();
    assert_eq!(normal.bin, Rr3DoaBin::Right);
    assert_eq!(inv.bin, Rr3DoaBin::Left);
    assert_eq!(inv.deg, -normal.deg);
}

/// 置信度：相干声源接近满值，独立双麦噪声低值（漫反射抑制的判据）。
#[test]
fn confidence_low_noise() {
    let cfg = doa_cfg();
    let coherent = delayed_stereo(4, 3200, 3000);
    let fx = rr3_doa_fix(&coherent, 2, &cfg).expect("相干源应判出");
    assert!(fx.conf_q15 > 20_000, "相干源置信度应高: {}", fx.conf_q15);
    let noise = uncorrelated_stereo(3200, 3000);
    let nf = rr3_doa_fix(&noise, 2, &cfg).expect("独立噪声仍过能量门");
    assert!(nf.conf_q15 < 4_000, "独立噪声置信度应低: {}", nf.conf_q15);
}

/// 单声道/空窗/全静音/欠能量窗恒 None；尾帧过门照样判。
#[test]
fn tdoa_none_mono_quiet() {
    let cfg = doa_cfg();
    assert_eq!(
        rr3_doa_fix(&[10, -10, 20, -20], 1, &cfg),
        None,
        "mono 无方向"
    );
    assert_eq!(rr3_doa_fix(&[], 2, &cfg), None, "空窗");
    assert_eq!(rr3_doa_fix(&[0; 640], 2, &cfg), None, "全静音");
    let quiet = delayed_stereo(4, 3200, 375);
    assert_eq!(rr3_doa_fix(&quiet, 2, &cfg), None, "欠能量窗不判");
    let mut burst = vec![0i16; 3200 * 2];
    for (i, v) in delayed_stereo(4, 320, 3000).into_iter().enumerate() {
        burst[(3200 - 320) * 2 + i] = v;
    }
    assert_eq!(
        rr3_doa_fix(&burst, 2, &cfg).map(|f| f.bin),
        Some(Rr3DoaBin::Right),
        "尾部语音帧过门判向"
    );
}

/// 分档阈值注入面：同一窗换 `bin_threshold_deg` 即换档，反演角与阈值无关。
#[test]
fn injected_thr_bins() {
    let samples = delayed_stereo(2, 3200, 3000);
    let wide = rr3_doa_fix(&samples, 2, &doa_cfg()).unwrap();
    assert_eq!(wide.bin, Rr3DoaBin::Center, "30° 边界：17° 落中档");
    let mut narrow = doa_cfg();
    narrow.bin_threshold_deg = 10;
    let narrowed = rr3_doa_fix(&samples, 2, &narrow).unwrap();
    assert_eq!(narrowed.bin, Rr3DoaBin::Right, "10° 边界越界落右档");
    assert_eq!(wide.deg, narrowed.deg, "反演角与阈值无关");
}

/// 多通道（>2）取前两路 L/R 对：第三路起的内容不影响判向结果。
#[test]
fn tdoa_two_channels() {
    let stereo = delayed_stereo(-4, 1600, 3000);
    let three: Vec<i16> = stereo
        .chunks_exact(2)
        .flat_map(|f| [f[0], f[1], -777])
        .collect();
    let cfg = doa_cfg();
    assert_eq!(
        rr3_doa_fix(&stereo, 2, &cfg),
        rr3_doa_fix(&three, 3, &cfg),
        "第三路不得影响 L/R 对的判向"
    );
}

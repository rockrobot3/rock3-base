// SPDX-License-Identifier: Apache-2.0
//! linux（ALSA）音频后端：Buildroot 根文件系统内的采集/回放（architecture.md §5、ADR-0007）。
//!
//! 编译门是双重的：`target_os = "linux"` **且** `alsa` feature（Cargo.toml 的目标门控依赖）。
//! 板上真实设备（ES8388 codec 经 ALSA 暴露）的回放/采集验证属板上收口事项，主机 CI
//! （macOS）不编译本文件——这里是"代码与配置就绪"，真机验证见 rock3-docs/status.md 登记。
//!
//! 实现要点：`open` 用 hw_params 固定 16bit 交错 S16 / 声道数 / 采样率（与
//! [`crate::Rr3AudioCfg`] 一一对应，采样率精确匹配不取近似），之后 `readi`/`writei` 阻塞搬运。运行期
//! underrun/overrun（errno EPIPE = -32）走 `recover` 后重试一次——这是 ALSA 回放
//! 的常规存活手段；设备名取 `RR3_HAL_ALSA_DEVICE`（默认 `default`，见 backend.rs）。
//! 签名同步化（批I F1，契约层 rr-hal-api）：`read` 写调用方缓冲返回样点数、
//! `write` 借用切片；配置不符在 `open` 一处把关，write 不再重复校验。

use std::sync::Mutex;

use crate::{Rr3AudioCfg, Rr3AudioSink, Rr3AudioSource, Rr3ErrText, Rr3HalError};

/// ALSA underrun/overrun 的 errno（EPIPE）
const EPIPE: i32 = 32;

/// 单次搬运的无进展上界（读/写同一口径）：`readi`/`writei` 回 0 帧，或 recover
/// 成功但复搬运仍失败（PCM 半恢复/挂起态），逐次累计。到界即带因上抛——此前是
/// `Ok(_) => continue` 裸空转：设备挂起时 100% CPU 死循环且零日志，板上表现就是
/// "模块卡死、不知卡在哪"。
const RR3_ALSA_STALL_MAX: u32 = 64;

/// 无进展上抛（纯函数，点名操作/进度/累计次数）。
fn rr3_alsa_stall_err(op: &str, done: usize, frames: usize, n: u32) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
        "alsa {op} 连续 {n} 次无进展（已搬 {done}/{frames} 帧）——设备挂起或半恢复，交调用方重开设备"
    )))
}

/// open 参数门禁：与 sim 后端同一套要求（16bit 采样且 rate/channels 非零）
fn rr3_alsa_cfg_check(cfg: Rr3AudioCfg) -> Result<(), Rr3HalError> {
    if cfg.sample_rate_hz == 0 || cfg.channels == 0 || cfg.bit_depth != 16 {
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
            &format!("alsa 后端要求 16bit 采样且 rate/channels 非零，收到 {cfg:?}"),
        )));
    }
    Ok(())
}

/// 精确采样率：先 test_rate 确认硬件支持该率，再 Nearest 必落到该率；否则硬件
/// 静默选邻近值，而调用方仍按 cfg 的 rate 组 WAV/计时，音高与时长整体偏移。
fn rr3_alsa_rate(hwp: &alsa::pcm::HwParams, rate: u32) -> Result<(), Rr3HalError> {
    hwp.test_rate(rate).map_err(|e| {
        Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "alsa 不支持采样率 {rate}: {e}"
        )))
    })?;
    hwp.set_rate(rate, alsa::ValueOr::Nearest).map_err(|e| {
        Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "alsa 设采样率 {rate} 失败: {e}"
        )))
    })
}

fn rr3_alsa_open(
    cfg: Rr3AudioCfg,
    dir: alsa::Direction,
    device: &str,
) -> Result<alsa::pcm::PCM, Rr3HalError> {
    let pcm = alsa::pcm::PCM::new(device, dir, false).map_err(|e| {
        Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "alsa 打开设备 {device:?} 失败: {e}"
        )))
    })?;
    {
        let hwp = alsa::pcm::HwParams::any(&pcm).map_err(|e| {
            Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                "alsa hw_params 起步失败: {e}"
            )))
        })?;
        hwp.set_access(alsa::pcm::Access::RWInterleaved)
            .map_err(|e| {
                Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                    "alsa 设 access 失败: {e}"
                )))
            })?;
        hwp.set_format(alsa::pcm::Format::s16()).map_err(|e| {
            Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                "alsa 设 s16 格式失败: {e}"
            )))
        })?;
        hwp.set_channels(cfg.channels as u32).map_err(|e| {
            Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                "alsa 设声道 {} 失败: {e}",
                cfg.channels
            )))
        })?;
        rr3_alsa_rate(&hwp, cfg.sample_rate_hz)?;
        pcm.hw_params(&hwp).map_err(|e| {
            Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                "alsa hw_params 提交失败: {e}"
            )))
        })?;
    }
    Ok(pcm)
}

/// 运行期 IO 错误：先按 errno 尝试 recover（underrun/overrun）， recover 不了才上抛。
/// 返回 Ok(true) 表示已恢复、调用方应重试本次搬运。
fn rr3_alsa_io_recover(pcm: &alsa::pcm::PCM, e: &alsa::Error) -> bool {
    // alsa::Error::errno() 返回裸 i32（alsa-gated 代码只能板上 alsa 构建验证——
    // musl 交叉路径结构性互斥 R13，此分支从未被宿主编译踩过，0.0.6 批F1 真板首检）
    let err = e.errno();
    if err == -EPIPE || err == EPIPE {
        return pcm.recover(err, true).is_ok();
    }
    false
}

/// 无进展一拍：累加并判上限（到限即 stall 错，op 由调用方定型）。
fn rr3_alsa_stall(
    op: &str,
    done: usize,
    frames: usize,
    stall: &mut u32,
) -> Result<(), Rr3HalError> {
    *stall += 1;
    if *stall >= RR3_ALSA_STALL_MAX {
        return Err(rr3_alsa_stall_err(op, done, frames, *stall));
    }
    Ok(())
}

/// 单次搬运推进（readi/writei 同口径）：成功推进 done 并清零 stall；零帧/可恢复
/// 错误累计 stall 到界即带因上抛；硬错点名 errno 后上抛。
fn rr3_alsa_advance(
    op: &str,
    got: Result<usize, alsa::Error>,
    pcm: &alsa::pcm::PCM,
    done: &mut usize,
    frames: usize,
    stall: &mut u32,
) -> Result<(), Rr3HalError> {
    match got {
        Ok(n) => {
            if n > 0 {
                *done += n;
                *stall = 0;
                return Ok(());
            }
            rr3_alsa_stall(op, *done, frames, stall)?;
            std::thread::yield_now();
            Ok(())
        }
        Err(e) if rr3_alsa_io_recover(pcm, &e) => {
            let op = format!("{op}(recover)");
            rr3_alsa_stall(&op, *done, frames, stall)
        }
        Err(e) => {
            let errno = e.errno();
            eprintln!(
                "rr-hal-alsa: {op} 硬错 errno={errno}（已搬 {}/{frames} 帧）",
                *done
            );
            Err(Rr3HalError::Busy)
        }
    }
}

struct Rr3AlsaOpen {
    cfg: Rr3AudioCfg,
    pcm: alsa::pcm::PCM,
}

/// linux 音频源（ALSACapture，上行拾音）
pub struct Rr3AlsaAudioSource {
    device: String,
    open: Mutex<Option<Rr3AlsaOpen>>,
}

impl Rr3AlsaAudioSource {
    /// 指定设备名构造（选择函数从生效物理绑定取 `alsa_device`，批D④
    /// fail-closed——设备名没有代码缺省，描述符/env 都没给就在选择面点名）
    pub fn rr3_alsa_source_new(device: &str) -> Self {
        Self {
            device: device.to_string(),
            open: Mutex::new(None),
        }
    }
}

impl Rr3AudioSource for Rr3AlsaAudioSource {
    fn open(&mut self, cfg: Rr3AudioCfg) -> Result<(), Rr3HalError> {
        rr3_alsa_cfg_check(cfg)?;
        let pcm = rr3_alsa_open(cfg, alsa::Direction::Capture, &self.device)?;
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) = Some(Rr3AlsaOpen { cfg, pcm });
        Ok(())
    }

    fn read(&mut self, buf: &mut [i16]) -> Result<usize, Rr3HalError> {
        let mut guard = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let Some(open) = guard.as_mut() else {
            return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
                "alsa 源 read 前必须 open",
            )));
        };
        let ch = open.cfg.channels as usize;
        let frames = buf.len() / ch;
        let io = open.pcm.io_i16().map_err(|_e| Rr3HalError::Busy)?;
        let mut done = 0usize;
        let mut stall = 0u32;
        while done < frames {
            let got = io.readi(&mut buf[done * ch..]);
            rr3_alsa_advance("readi", got, &open.pcm, &mut done, frames, &mut stall)?;
        }
        Ok(done * ch)
    }
}

/// linux 音频播放面（ALSA Playback，下行出话）
pub struct Rr3AlsaAudioSink {
    device: String,
    open: Mutex<Option<Rr3AlsaOpen>>,
}

impl Rr3AlsaAudioSink {
    /// 指定设备名构造（同 [`Rr3AlsaAudioSource::rr3_alsa_source_new`]，批D④）
    pub fn rr3_alsa_sink_new(device: &str) -> Self {
        Self {
            device: device.to_string(),
            open: Mutex::new(None),
        }
    }
}

impl Rr3AudioSink for Rr3AlsaAudioSink {
    fn open(&mut self, cfg: Rr3AudioCfg) -> Result<(), Rr3HalError> {
        rr3_alsa_cfg_check(cfg)?;
        let pcm = rr3_alsa_open(cfg, alsa::Direction::Playback, &self.device)?;
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) = Some(Rr3AlsaOpen { cfg, pcm });
        Ok(())
    }

    fn write(&mut self, samples: &[i16]) -> Result<(), Rr3HalError> {
        let mut guard = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let Some(open) = guard.as_mut() else {
            return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
                "alsa 扬声器 write 前必须 open",
            )));
        };
        let ch = open.cfg.channels as usize;
        let total_frames = samples.len() / ch;
        let io = open.pcm.io_i16().map_err(|_e| Rr3HalError::Busy)?;
        let mut done = 0usize;
        let mut stall = 0u32;
        while done < total_frames {
            let got = io.writei(&samples[done * ch..]);
            rr3_alsa_advance(
                "writei",
                got,
                &open.pcm,
                &mut done,
                total_frames,
                &mut stall,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rr3AudioCfg, RR3_AUDIO_CFG_16K_MONO16};

    /// 入参门禁：合法档过，零采样率/零声道/非 16bit 点名拒。
    #[test]
    fn cfg_gate() {
        assert!(rr3_alsa_cfg_check(RR3_AUDIO_CFG_16K_MONO16).is_ok());
        for bad in [
            Rr3AudioCfg {
                sample_rate_hz: 0,
                channels: 1,
                bit_depth: 16,
            },
            Rr3AudioCfg {
                sample_rate_hz: 16000,
                channels: 0,
                bit_depth: 16,
            },
            Rr3AudioCfg {
                sample_rate_hz: 16000,
                channels: 1,
                bit_depth: 8,
            },
        ] {
            assert!(
                matches!(rr3_alsa_cfg_check(bad), Err(Rr3HalError::InvalidParam(_))),
                "非法 cfg 应回 InvalidParam: {bad:?}"
            );
        }
    }

    /// 无进展上抛文案点名操作/进度/累计次数（挂死面回归锚点）。
    #[test]
    fn stall_err_names_progress() {
        let e = rr3_alsa_stall_err("writei", 32, 160, RR3_ALSA_STALL_MAX);
        let Rr3HalError::InvalidParam(t) = &e else {
            panic!("stall 应回 InvalidParam");
        };
        let s = t.rr3_err_text_as_str();
        assert!(s.contains("writei"), "文案应点名操作: {s}");
        assert!(s.contains("32/160"), "文案应带进度: {s}");
        assert!(s.contains("64"), "文案应带累计次数: {s}");
    }

    /// ALSA null PCM 回放：open + 两次 write 走通（容器无真声卡的真库路径验证）。
    #[test]
    fn null_sink_write() {
        let mut sink = Rr3AlsaAudioSink::rr3_alsa_sink_new("null");
        sink.open(RR3_AUDIO_CFG_16K_MONO16).expect("null 回放 open");
        let pcm = [0i16; 160];
        sink.write(&pcm).expect("null 回放首次 write");
        sink.write(&pcm).expect("null 回放二次 write");
    }

    /// ALSA null PCM 拾音：open + read 返回请求帧数（静音样点）。
    #[test]
    fn null_source_read() {
        let mut src = Rr3AlsaAudioSource::rr3_alsa_source_new("null");
        src.open(RR3_AUDIO_CFG_16K_MONO16).expect("null 拾音 open");
        let mut buf = [0i16; 160];
        let n = src.read(&mut buf).expect("null 拾音 read");
        assert_eq!(n, 160, "null 拾音应返回请求样点数");
    }

    /// 拒路：设备不在位 open 回 InvalidParam；未 open 读写回 InvalidParam；
    /// 非法 cfg 在 open 处拒。
    #[test]
    fn bad_device_and_unopened_reject() {
        let mut sink = Rr3AlsaAudioSink::rr3_alsa_sink_new("rr3-no-such-pcm");
        assert!(matches!(
            sink.open(RR3_AUDIO_CFG_16K_MONO16),
            Err(Rr3HalError::InvalidParam(_))
        ));
        let mut src = Rr3AlsaAudioSource::rr3_alsa_source_new("null");
        let mut buf = [0i16; 16];
        assert!(matches!(
            src.read(&mut buf),
            Err(Rr3HalError::InvalidParam(_))
        ));
        let mut sink2 = Rr3AlsaAudioSink::rr3_alsa_sink_new("null");
        assert!(matches!(
            sink2.write(&[0i16; 16]),
            Err(Rr3HalError::InvalidParam(_))
        ));
        let bad_cfg = Rr3AudioCfg {
            sample_rate_hz: 0,
            channels: 1,
            bit_depth: 16,
        };
        assert!(matches!(
            src.open(bad_cfg),
            Err(Rr3HalError::InvalidParam(_))
        ));
    }
}

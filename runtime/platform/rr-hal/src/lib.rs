// SPDX-License-Identifier: Apache-2.0
//! rr-hal —— 硬件抽象层实现层（architecture.md §5）。
//!
//! 契约层在 [`rr-hal-api`](../rr-hal-api)（no_std，ADR-0018 修订 1 ③，批I F1）：
//! trait 同步签名 + 值类型 + 错型。本 crate 是它的 **Linux/sim 实现层**，并经
//! `pub use` 把契约名与路径原样保住（`rr_hal::Rr3GpioOut` 等，六模块调用点不改路径）。
//! 慢速事件级接口优先：1kHz 以上闭环属模块进程内的反射环，永不进 HAL trait
//! （ADR-0007 裁定 1）。
//!
//! 承载层数据 [`Rr3PcmStream`]（cfg + `Vec<i16>`）留在此处：契约面的读写已改借用
//! 形状（`read` 写调用方缓冲、`write` 借用切片），`Vec` 形状只在 std 承载层（载荷
//! 组装、件间传递）使用，不再出现在契约签名里。

// 错型尺寸是契约决定的，不是缺陷：Rr3HalError（rr-hal-api no_std 契约错误面，
// InvalidParam(Rr3ErrText) 内联 128B 定长文案缓冲）按值传约 136B，超 clippy
// `result_large_err` 的 128B 缺省阈值。装箱（Box）破坏 no_std 契约面、缩容
// 动契约常量（Rr3ErrText 定长 128B）——两个"修法"都比 lint 本身更伤，crate 级豁免。
#![allow(clippy::result_large_err)]

pub use rr_hal_api::{
    rr3_ble_ack_encode, rr3_ble_chunk_parse, rr3_ble_conn_encode, rr3_ble_conn_parse,
    rr3_ble_crc16, rr3_ble_frame_encode, rr3_ble_frame_parse, rr3_ble_scan_encode,
    rr3_rail_tier_fold, Rr3ApBackend, Rr3ApState, Rr3AudioCfg, Rr3AudioSink, Rr3AudioSource,
    Rr3BatteryState, Rr3BleBackend, Rr3BleChunk, Rr3BleFrame, Rr3BleState, Rr3Display, Rr3ErrText,
    Rr3FaceFrame, Rr3GpioOut, Rr3HalError, Rr3Link, Rr3LinkState, Rr3Power, Rr3PwmServo, Rr3Rail,
    Rr3RailState, Rr3RailTier, Rr3SsidText, Rr3UnavailableSource, Rr3WifiAp, Rr3WifiScan,
    RR3_AUDIO_CFG_16K_MONO16, RR3_BLE_CHUNK_FIRST, RR3_BLE_CHUNK_HDR, RR3_BLE_CHUNK_LAST,
    RR3_BLE_CODE_ARG, RR3_BLE_CODE_BACKEND, RR3_BLE_CODE_OK, RR3_BLE_CTRL_UUID, RR3_BLE_FRAME_HDR,
    RR3_BLE_FRAME_MAX, RR3_BLE_PAIR_UUID, RR3_BLE_PASS_MAX, RR3_BLE_PROTO_VER, RR3_BLE_REPLY_UUID,
    RR3_BLE_REQ_CONNECT, RR3_BLE_REQ_FORGET, RR3_BLE_REQ_SCAN, RR3_BLE_RSP_ACK, RR3_BLE_RSP_ERR,
    RR3_BLE_RSP_SCAN, RR3_BLE_RSSI_NONE, RR3_BLE_SCAN_MAX, RR3_BLE_SSID_MAX, RR3_BLE_STATUS_UUID,
    RR3_BLE_SVC_UUID, RR3_BLE_TEXT_MAX, RR3_WIFI_SCAN_MAX,
};

/// 音频采样配置的共同下界（各后端共用判据）：16bit、采样率与声道数非零。
pub(crate) fn rr3_cfg_bad(cfg: Rr3AudioCfg) -> bool {
    cfg.sample_rate_hz == 0 || cfg.channels == 0 || cfg.bit_depth != 16
}

pub mod ap_cred;
pub mod backend;
pub mod ble_cred;
/// 物理绑定描述符（ADR-0018 裁定 4、批D④）：引脚/总线/设备的唯一数据事实源，
/// 描述符为底、env 应急覆盖、代码缺省 fail-closed。
pub mod descriptor;
/// ESP32 外设桥后端（批C）：舵机/显示两能力面的 UART 能力帧承载——板上外设
/// 不进城（不注册总线身份），宿主直连 UART 发在册主题形状的 `rr3.call` 帧。
/// 宿主档门（批N8 件三，形状同 linux_* 系）：桥后端是 Pi 侧件（开宿主串口
/// 设备与板对话，经 rr-ipc UART 面），espidf 档不载。
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod esp32_uart;
/// ESP32-UART 板面音频源后端（A 批 c3）：板面 INMP441 双麦流（AUDIO ON 起流 →
/// A-IPC Event 帧）→ 宿主环形缓冲 → `rr3_audio_source()` esp32 档。flock
/// 排他与舵机/显示同源——流期间外设面/收流工具互斥（fail-closed）。
/// 宿主档门（批N8 件三）：同 [`crate::esp32_uart`]。
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod esp32audio;
#[cfg(all(target_os = "linux", feature = "alsa"))]
pub mod linux;
/// linux NetworkManager 链路读数后端（R18，判据 13）：nmcli 子进程承载（std
/// Command 零新依赖），同为单重平台门，不挂 alsa feature。
#[cfg(target_os = "linux")]
pub mod linux_ap;
#[cfg(target_os = "linux")]
pub mod linux_ble;
/// linux spidev MAX7219 点阵显示后端（真件档，链④）：libc 仅做 ioctl 声明壳，
/// 同为单重平台门，不挂 alsa feature。
#[cfg(target_os = "linux")]
pub mod linux_display;
/// linux chardev GPIO 数字输出后端（R11②）：libc 仅做 ioctl/close 声明
/// （musl 静态零额外 C 依赖），同为单重平台门，不挂 alsa feature。
#[cfg(target_os = "linux")]
pub mod linux_gpio;
#[cfg(target_os = "linux")]
pub mod linux_link;
/// linux I2C SSD1306 OLED 显示后端（W5-3，Pi 显示面换装）：128x64 单色屏，
/// libc 仅做 ioctl/write 声明壳，同为单重平台门，不挂 alsa feature。
#[cfg(target_os = "linux")]
pub mod linux_oled;
/// linux I2C 电池读数后端（R18，INA219@0x40）：libc 仅做 ioctl/read/write/close
/// 声明壳，同为单重平台门，不挂 alsa feature。
#[cfg(target_os = "linux")]
pub mod linux_power;
/// linux sysfs PWM 舵机后端：纯 std 无外部依赖，只按平台门编译（R11①），
/// 不挂 alsa feature——音频可用性与舵机可用性是两回事，各能力面各判各的。
#[cfg(target_os = "linux")]
pub mod linux_pwm;
/// Linux 平台系统调用安全边界单点（ioctl/read/write/close/fcntl 收口；
/// 各 linux_* 后端只调安全包装，调用面零裸调用）。
#[cfg(target_os = "linux")]
mod linux_sys;
/// macOS（CoreAudio/AudioQueue）音频后端：宿主真麦拾音/扬声器回放。手写 extern "C"
/// 绑定（系统框架链接，crates.io 零增量）；真件与 AudioQueue 绑定仍单重 macOS 门，
/// 纯逻辑（ASBD 组装/入参门禁/有界等待）跨平台编译以便容器宿主单测，选择纪律同
/// linux 先例——macOS 缺省仍 sim，真件显式 `RR3_HAL_BACKEND=mac`（backend.rs）。
pub mod macaudio;
/// nmcli 子进程承载的公共机制层（M-γ 抽共享）：terse 转义/字段提取与
/// "spawn + 超时守护 + 管道读"，链路读数（linux_link）与配网凭据存储
/// （provision_store，MC-6）两后端共用一份真值。全平台编译（非阻塞读的
/// libc 依赖按平台 cfg 分叉，守护本体是纯 std）。
pub mod nmcli_support;
/// 板外设/仿真档环境读口（S49-227）：跨平台单一裁决，不挂宿主档门。
pub mod periph_env;
/// 配网凭据存储后端（0.0.5 批M M-γ，MC-6）：凭据由后端承载持久化（linux =
/// NetworkManager 连接配置，nmcli 子进程；sim = 内存档），件内不自写文件。
/// 全平台编译——"connect → 重启 → 仍在册"用 NMCONF_HOME 假脚本夹具主机可测。
pub mod provision_store;
pub mod sim;

/// PCM 帧缓冲（承载层数据，批I F1 起不再进契约签名）。所有权随返回值移交。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3PcmStream {
    pub cfg: Rr3AudioCfg,
    pub samples: Vec<i16>,
}

impl Rr3PcmStream {
    /// 时长（毫秒，向下取整）
    pub fn rr3_pcm_duration_ms(&self) -> u64 {
        if self.cfg.sample_rate_hz == 0 || self.cfg.channels == 0 {
            return 0;
        }
        let frames = self.samples.len() / self.cfg.channels as usize;
        frames as u64 * 1000 / self.cfg.sample_rate_hz as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_stream_uses_rate() {
        let s = Rr3PcmStream {
            cfg: RR3_AUDIO_CFG_16K_MONO16,
            samples: vec![],
        };
        assert_eq!(s.rr3_pcm_duration_ms(), 0);
        // 2400 帧 @16kHz 单声道 = 150ms
        let full = Rr3PcmStream {
            cfg: RR3_AUDIO_CFG_16K_MONO16,
            samples: vec![0i16; 2400],
        };
        assert_eq!(full.rr3_pcm_duration_ms(), 150);
    }
}

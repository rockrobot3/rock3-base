// SPDX-License-Identifier: Apache-2.0
//! rr-hal-api —— 能力面契约（no_std，ADR-0018 修订 1 ③）。
//!
//! 件 ↔ 硬件的唯一契约面：trait **同步签名**（名单见 crate README，数量不手抄）、去 `Send + Sync`、值类型去
//! `String`/`Vec`（core-only）。async 留模块侧；契约名与路径由 `rr-hal` re-export。
//!
//! - **同步签名**：方法即调用即返回，写 `&mut self`（单所有者）、读 `&self`；
//! - **值类型定长**：SSID 用 [`Rr3SsidText`]、错文案用 [`Rr3ErrText`]（32/128 octets）；
//! - **`Vec<i16>` 换借用**：[`Rr3AudioSource::read`] 写入调用方缓冲，[`Rr3AudioSink::write`]
//!   借用切片（采样配置在 `open` 时固定）。
//!
//! 占位后端 [`Rr3UnavailableSource`] 承载"能力缺失必须显式回错，不许静默退化"，no_std 可达面复用。

#![cfg_attr(not(test), no_std)]
// 契约错型 Rr3HalError 携带定长 128 octets 文案（Rr3ErrText）——Result 的体积是
// F1"值类型去 String"裁定的直接结果，不是失误：result_large_err 的默认阈值恰被
// 文案缓冲顶到。契约形状不让步，lint 在 crate 级显式豁免并留注（不留无解释 allow）。
#![allow(clippy::result_large_err)]

mod act;
mod audio;
mod ble_proto;
mod cfg;
mod err;
mod link;
mod power;
mod profile;
mod unavailable;

#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod tests;

pub use act::{
    rr3_motion_allowed, Rr3ActHardStop, Rr3ActMotion, Rr3Actuator, Rr3DigitalIn, Rr3Display,
    Rr3FaceFrame, Rr3GpioOut, Rr3Position, Rr3PositionSource, Rr3PwmServo, Rr3Sample,
    Rr3SampleKind, Rr3SampleQuality, Rr3Sensor, RR3_AXIS_UI_SPAN_PAN, RR3_AXIS_UI_SPAN_TILT,
};
pub use audio::{Rr3AudioSink, Rr3AudioSource};
pub use ble_proto::{
    rr3_ble_ack_encode, rr3_ble_chunk_parse, rr3_ble_conn_encode, rr3_ble_conn_parse,
    rr3_ble_crc16, rr3_ble_frame_encode, rr3_ble_frame_parse, rr3_ble_scan_encode, Rr3BleChunk,
    Rr3BleFrame, RR3_BLE_CHUNK_FIRST, RR3_BLE_CHUNK_HDR, RR3_BLE_CHUNK_LAST, RR3_BLE_CODE_ARG,
    RR3_BLE_CODE_BACKEND, RR3_BLE_CODE_OK, RR3_BLE_CTRL_UUID, RR3_BLE_FRAME_HDR, RR3_BLE_FRAME_MAX,
    RR3_BLE_PASS_MAX, RR3_BLE_PROTO_VER, RR3_BLE_REPLY_UUID, RR3_BLE_REQ_CONNECT,
    RR3_BLE_REQ_FORGET, RR3_BLE_REQ_SCAN, RR3_BLE_RSP_ACK, RR3_BLE_RSP_ERR, RR3_BLE_RSP_SCAN,
    RR3_BLE_RSSI_NONE, RR3_BLE_SCAN_MAX, RR3_BLE_SSID_MAX, RR3_BLE_TEXT_MAX,
};
pub use cfg::{Rr3AudioCfg, RR3_AUDIO_CFG_16K_MONO16};
pub use err::{Rr3ErrText, Rr3HalError};
pub use link::{
    Rr3ApBackend, Rr3ApState, Rr3BleBackend, Rr3BleState, Rr3Link, Rr3LinkState, Rr3SsidText,
    Rr3WifiAp, Rr3WifiScan, RR3_BLE_PAIR_UUID, RR3_BLE_STATUS_UUID, RR3_BLE_SVC_UUID,
    RR3_WIFI_SCAN_MAX,
};
pub use power::{
    rr3_rail_tier_fold, Rr3BatteryState, Rr3Power, Rr3Rail, Rr3RailState, Rr3RailTier,
};
pub use profile::{
    Rr3ActFieldKind, Rr3ActFieldReader, Rr3ActHold, Rr3ActProfile, Rr3ActProfileField,
    Rr3ActSource, Rr3Store, RR3_ACT_PROFILE_FIELDS, RR3_PERIPH_AXIS_DEFAULT, RR3_PERIPH_AXIS_ENV,
};
pub use unavailable::Rr3UnavailableSource;

/// 词表 ↔ 枚举查名的单点（`NAMES` 表驱动；表外回空串，调用侧不猜）。
pub(crate) fn rr3_word_of<T: PartialEq>(tbl: &[(T, &'static str)], v: &T) -> &'static str {
    tbl.iter().find(|(k, _)| k == v).map_or("", |(_, w)| *w)
}

/// 词表 ↔ 枚举查词的单点（词表外回 `None`，装载侧点名红，不猜）。
pub(crate) fn rr3_word_parse<T: Copy>(tbl: &[(T, &'static str)], s: &str) -> Option<T> {
    tbl.iter().find(|(_, w)| *w == s).map(|(k, _)| *k)
}

/// 定长文本槽的只读视图单点：长度越界或非 UTF-8 一律折空串（不编造内容）。
pub(crate) fn rr3_text_as_str(bytes: &[u8], len: u8) -> &str {
    bytes
        .get(..len as usize)
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("")
}

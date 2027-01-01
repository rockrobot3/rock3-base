// SPDX-License-Identifier: Apache-2.0
//! rr-gateway-proto —— classic 端侧终端↔本地网关的局域网 WebSocket 应用层帧协议。
//!
//! 传输承诺：局域网 `ws://`（不带 TLS）二进制消息；本 crate 只定义应用层字节帧，
//! 不懂 WebSocket 握手/分片，也不依赖任何平台或第三方库，固件与宿主网关同源复用。
//!
//! 帧布局（8 字节定长头 + 负载）：
//! - `0..4`  magic `"RRGW"`
//! - `4`     version = 1
//! - `5`     msg type（[`Rr3GwType`]）
//! - `6..8`  seq（大端 u16，按消息类型各自递增）
//! - `8..`   payload（≤ [`RR3_GW_MAX_PAYLOAD`]）
//!
//! 负载约定：
//! - 控制类（Hello/Ready/Action/Error/TurnEnd）：UTF-8 JSON，字段在消费方按真源校验；
//! - 音频上行（AudioUp）：`[doa:u8][pcm s16le/16k/mono]`，PCM 为偶数长度；
//! - 音频下行（AudioDown）：`pcm s16le/16k/mono`，PCM 为偶数长度；
//! - 断句（UtterEnd）：4 字节大端 duration_ms；
//! - 心跳（Ping/Pong）：负载原样回显。
//!
//! 协议漂移 fail-closed：坏 magic/版本/类型/超长/奇数字节 PCM 一律返回
//! [`Rr3GwErr`]，不截断不猜测。

#![cfg_attr(not(test), no_std)]

mod audio;
mod frame;
mod ws;

pub use audio::{
    rr3_gw_audio_down, rr3_gw_audio_pcm, rr3_gw_audio_split, rr3_gw_audio_up, rr3_gw_utter_end,
    rr3_gw_utter_ms, Rr3GwDoa, RR3_GW_PCM_CHUNK, RR3_GW_PCM_MAX,
};
pub use frame::{
    rr3_gw_decode, rr3_gw_encode, rr3_gw_text, Rr3GwErr, Rr3GwFrame, Rr3GwType, RR3_GW_HEADER_LEN,
    RR3_GW_MAGIC, RR3_GW_MAX_PAYLOAD, RR3_GW_VERSION,
};
pub use ws::{
    rr3_b64, rr3_sha1, rr3_ws_accept, rr3_ws_ext_n, rr3_ws_frame_dec, rr3_ws_frame_put, rr3_ws_h2,
    rr3_ws_len, rr3_ws_ok, rr3_ws_req, rr3_ws_unmask, Rr3Sha1, Rr3WsErr, Rr3WsFrame, Rr3WsH2,
    RR3_WS_ACCEPT_LEN, RR3_WS_MAX_PAYLOAD,
};

#[cfg(test)]
mod tests;

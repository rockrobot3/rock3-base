// SPDX-License-Identifier: Apache-2.0
//! 局域网 WebSocket（RFC 6455）最小线协议：握手摘要/升级请求/应答校验与单帧编解码。
//!
//! 传输承诺：仅 `ws://`（无 TLS）、单帧（不实现分片重组）、负载 ≤
//! [`RR3_WS_MAX_PAYLOAD`]；零依赖 no_std，固件客户端与宿主网关服务端同源复用。
//! 协议漂移 fail-closed：坏保留位/坏 opcode/方向掩码不符/非最小长度一律拒收。

mod b64;
mod frame;
mod http;
mod sha1;

pub use b64::{rr3_b64, RR3_WS_ACCEPT_LEN};
pub use frame::{
    rr3_ws_ext_n, rr3_ws_frame_dec, rr3_ws_frame_put, rr3_ws_h2, rr3_ws_len, rr3_ws_unmask,
    Rr3WsFrame, Rr3WsH2, RR3_WS_MAX_PAYLOAD,
};
pub use http::{rr3_ws_accept, rr3_ws_ok, rr3_ws_req};
pub use sha1::{rr3_sha1, Rr3Sha1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3WsErr {
    OutSmall,
    BadFrame,
    TooLong,
    BadMask,
    Fragmented,
    BadOp,
}

impl Rr3WsErr {
    pub fn rr3_as_str(&self) -> &'static str {
        const MSG: [&str; 6] = [
            "Ws 输出缓冲不足",
            "Ws 帧形状非法",
            "Ws 负载超上限",
            "Ws 掩码方向非法",
            "Ws 不支持分片帧",
            "Ws opcode 非法",
        ];
        MSG.get(*self as usize).copied().unwrap_or("未知错误")
    }
}

#[cfg(test)]
mod tests;

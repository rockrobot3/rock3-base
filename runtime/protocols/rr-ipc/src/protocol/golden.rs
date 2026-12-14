// SPDX-License-Identifier: Apache-2.0
//! IPC-T-003 对拍夹具单点：golden 头与五种 payload 类型的定值体，宿主对拍 bin
//! （`src/bin/ipct003_dump.rs`）与板级固件（`esp32-uart-echo`）两侧共用——同一份
//! 常量在两侧编译，不存在"ESP32 版 golden"。契约 hex 事实源仍是
//! `rock3-contracts/wire/golden/`，由 `ci/platform/ipct003.sh` 三方 diff 对拍。
//!
//! 全部字段是编译期字面量：无时钟、无随机、无环境依赖，同源码在任何架构上
//! 必须逐字节同值——这正是 IPC-T-003 要证明的命题。

use alloc::vec::Vec;

use crate::protocol::body::rr3_body_encode;
use crate::protocol::header::{opcode, rr3_header_encode, Rr3Header, Rr3PayloadType};

/// golden 头（与 `event-header-128.hex` 同一条头）：opcode=SEND / trace 0x12345678 /
/// ts=100 / src=7 / dst=0 / payload_len=96；纯头无载荷，CRC 覆盖载荷故为 0。
pub const RR3_GOLDEN_HDR: Rr3Header = Rr3Header {
    opcode: opcode::SEND,
    flags: 0,
    trace_id: 0x1234_5678,
    timestamp_ns: 100,
    src_task: 7,
    dst_task: 0,
    payload_len: 96,
    payload_crc32: 0,
};

/// 五种 payload 类型的对拍体（定长定值字节，字面量，无任何运行期来源）：
/// `(行名, 类型, 体字节)`，顺序即对拍输出的行序。
pub const RR3_GOLDEN_BODIES: [(&str, Rr3PayloadType, &[u8]); 5] = [
    (
        "request",
        Rr3PayloadType::Request,
        b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}",
    ),
    (
        "response",
        Rr3PayloadType::Response,
        b"{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":\"pong\"}",
    ),
    (
        "event",
        Rr3PayloadType::Event,
        b"{\"topic\":\"rr3-sim/ping\",\"n\":1}",
    ),
    (
        "stream",
        Rr3PayloadType::Stream,
        &[0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    ),
    (
        "notification",
        Rr3PayloadType::Notification,
        b"{\"topic\":\"rr3-sim/beat\",\"seq\":1}",
    ),
];

/// 整帧字节：128B 头（payload_len 取体真实值，CRC 由编码器按载荷算出并覆盖）+
/// 2 字节类型前缀 + 体；头字段同 [`RR3_GOLDEN_HDR`]，仅 payload_len 随体变化。
pub fn rr3_golden_frame(ty: Rr3PayloadType, body: &[u8]) -> Vec<u8> {
    let payload = rr3_body_encode(ty, body);
    let hdr = Rr3Header {
        payload_len: payload.len() as u32,
        ..RR3_GOLDEN_HDR
    };
    let mut out = rr3_header_encode(&hdr, &payload).to_vec();
    out.extend_from_slice(&payload);
    out
}

#[cfg(test)]
mod tests;

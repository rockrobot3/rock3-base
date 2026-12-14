// SPDX-License-Identifier: Apache-2.0
//! golden 夹具单点的单测：头与契约 hex 逐字节一致、整帧形状与类型前缀/体布局。

use super::*;
use crate::protocol::body::RR3_BODY_TYPE_PREFIX_LEN;
use std::string::String;
use std::vec::Vec;

const GOLDEN_HEX_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../rock3-contracts/wire/golden/event-header-128.hex"
);

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// golden 头逐字节等于契约 hex 文件（const 断言在 header.rs 绑定同一条链，这里
/// 兜运行期一读，失败信息直接给 hex）。
#[test]
fn golden_hdr_matches_hex_file() {
    let file = std::fs::read_to_string(GOLDEN_HEX_PATH)
        .unwrap_or_else(|e| panic!("读不到契约文件 {GOLDEN_HEX_PATH}: {e}"));
    let got = hex_lower(&RR3_GOLDEN_HDR.to_bytes());
    assert_eq!(got, file.trim(), "RR3_GOLDEN_HDR 与契约 hex 不一致");
}

/// 整帧形状：长度、头 magic/opcode、payload_len 真实值、类型前缀与体逐字节落位。
#[test]
fn golden_frame_shape() {
    for (name, ty, body) in RR3_GOLDEN_BODIES {
        let frame = rr3_golden_frame(ty, body);
        assert_eq!(
            frame.len(),
            128 + RR3_BODY_TYPE_PREFIX_LEN + body.len(),
            "{name} 帧长不符"
        );
        assert_eq!(&frame[0..4], &[0x31, 0x45, 0x52, 0x41], "{name} 头 magic");
        assert_eq!(
            u16::from_le_bytes([frame[4], frame[5]]),
            opcode::SEND,
            "{name} 头 opcode"
        );
        let pay = &frame[128..];
        assert_eq!(
            u16::from_le_bytes([pay[0], pay[1]]),
            ty as u16,
            "{name} 类型前缀"
        );
        assert_eq!(&pay[RR3_BODY_TYPE_PREFIX_LEN..], body, "{name} 体字节");
    }
}

/// 行名顺序即对拍输出行序（`ipct003.sh` 三方 diff 按行对齐，序变即对拍假红）。
#[test]
fn golden_bodies_line_order() {
    let names: Vec<&str> = RR3_GOLDEN_BODIES.iter().map(|(n, _, _)| *n).collect();
    assert_eq!(
        names,
        ["request", "response", "event", "stream", "notification"]
    );
}

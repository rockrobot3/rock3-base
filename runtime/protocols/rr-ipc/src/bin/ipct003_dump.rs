// SPDX-License-Identifier: Apache-2.0
//! IPC-T-003 跨架构对拍夹具（x86 与 aarch64 字节布局一致，ADR-0006 后果项）。
//!
//! 打印七行 `<name> <hex 小写>`：
//! - `header`：与 [`rock3-contracts/wire/golden/event-header-128.hex`](../../../../rock3-contracts/wire/golden/event-header-128.hex)
//!   同一条头的 128 字节（opcode=SEND / trace=0x12345678 / ts=100 / src=7 / dst=0 / payload_len=96）；
//! - `request`/`response`/`event`/`stream`/`notification`：五种 payload 类型各一**整帧**
//!   （128B 头 + 2 字节类型前缀 + 定长定值体），头字段同 golden 但 payload_len 取真实值；
//! - 末行 `version <contracts schema version>`：把 `RR3_CONTRACT_SCHEMA_VERSION` 带进对拍，
//!   防两架构各编了一个旧版契约还互相对上了。
//!
//! golden 头与五种定值体的字段真值单点在 [`rr_ipc::golden`]（板级固件同源引用）；
//! 对拍入口是 `ci/platform/ipct003.sh`（不进七步门，登记在 conventions.md §2），
//! 它把宿主输出、linux/arm64 容器输出与本 golden 三方 diff。

use rr_ipc::{rr3_golden_frame, RR3_CONTRACT_SCHEMA_VERSION, RR3_GOLDEN_BODIES, RR3_GOLDEN_HDR};

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn main() {
    println!("header {}", hex(&RR3_GOLDEN_HDR.to_bytes()));
    for (name, ty, body) in RR3_GOLDEN_BODIES {
        println!("{name} {}", hex(&rr3_golden_frame(ty, body)));
    }
    println!("version {RR3_CONTRACT_SCHEMA_VERSION}");
}

// SPDX-License-Identifier: Apache-2.0
//! 配置文本带帽读取入口（批816 建，批832 收口）：实现单点住 `rr_ipc::read`。
//!
//! 本模块只保留 `rrd::read::*` 这一入口名——仓内调用点与下游 `rr3-pack` /
//! `sim_peer` 都按该路径引用，改名只增噪声、不增语义。机制（带帽读尽、上界
//! 判定、UTF-8 解码、`NotFound` 保留）与其负例行全部住 rr-ipc：rrd 与
//! rr3-ota-ctl 分属独立 workspace，rr-ipc 是双方最低公共依赖层（与
//! `rr_ipc::persist` 同一条裁定）。契约层 rr-registry 出边为 0，保留自身副本。

pub use rr_ipc::read::{rr3_bytes_read, rr3_text_read, RR3_TEXT_FILE_MAX};

// SPDX-License-Identifier: Apache-2.0
//! rr-periph-proto —— 板-宿主外设帧面协议共享层（ADR-0024）。
//!
//! 外设帧面（128B rr-ipc 头 + JSON-RPC 信封）此前由两端各自维护一份：宿主
//! `rr-hal::esp32_uart` / `rr-hal::esp32audio`，板侧 `esp32-periph-base::frame`。
//! 同一套 task 位形、主题串、信封形状与应答门序抄两遍 = 漂移靠人记得同步。
//! 本 crate 把**协议机制**收拢成单点真值，两端只留**平台供给面**。
//!
//! 依赖仅 `rr-ipc`（字节契约、帧缓冲、body 前缀）与 `serde_json`（信封体），
//! **零 esp-idf 依赖**：宿主 `rr-hal`（linux/macos 档）与 xtensa 固件双向引用
//! 本 crate，任何一侧的平台依赖都会把另一侧拖进不兼容的构建面。
//!
//! 协议层与"哪个平台实现 UART/I2C/PWM"解耦：新平台后端只需实现自己的端口
//! 层并复用本 crate 的组帧/解析，不必再抄一遍帧面。

pub mod boot_fail;
pub mod cmd;
pub mod consts;
pub mod host_call;
pub mod log_fmt;
pub mod log_ring;
pub mod ota;
pub mod ota_gate;
pub mod ports;
pub mod request;
pub mod response;

pub use boot_fail::{rr3_fail_line, rr3_spawn_fail, Rr3BootDecision, Rr3TaskRole};
pub use cmd::{rr3_board_classify, rr3_esp32_cmd_frame, Rr3BoardFrame, Rr3PeriphCmd};
pub use consts::{
    RR3_BRIDGE_BAUD, RR3_FACE_TOPIC, RR3_HAL_PERIPH_BAUD_ENV, RR3_HAL_PERIPH_UART_ENV,
    RR3_MAGIC_FIRST, RR3_PERIPH_TASK, RR3_SERVO_TOPIC, RR3_TASK_HOST, RR3_TRACE_DIRECT,
};
pub use host_call::{rr3_bridge_call, rr3_bridge_req_body, rr3_bridge_req_frame};
pub use log_fmt::{
    rr3_fail_fields, rr3_iso, rr3_level_min, rr3_level_ok, rr3_log_line, rr3_log_tags,
};
pub use log_ring::{
    rr3_line_cap, rr3_slot_get, rr3_slot_put, Rr3LogRing, Rr3RingSlot, RR3_RING_LINE_MAX,
    RR3_RING_SLOTS,
};
pub use ota::{
    rr3_hex_decode, rr3_hex_encode, rr3_ota_crc, rr3_ota_line_begin, rr3_ota_line_data,
    rr3_ota_parse, Rr3OtaReq, Rr3OtaRx, RR3_OTA_CHUNK, RR3_OTA_CMD_ABORT, RR3_OTA_CMD_END,
    RR3_OTA_CMD_REBOOT, RR3_OTA_CMD_STATUS, RR3_OTA_MAX_BYTES,
};
pub use ota_gate::{
    Rr3OtaAction, Rr3OtaGate, Rr3OtaGateState, Rr3OtaHealth, RR3_OTA_CONFIRM_STABLE_MS,
    RR3_OTA_CONFIRM_TIMEOUT_MS,
};
pub use request::{rr3_req_parse, Rr3PeriphRequest};
pub use response::{rr3_bridge_decode, rr3_resp_frame};

// SPDX-License-Identifier: Apache-2.0
//! rr-ipc —— A-IPC（Airy IPC）协议层与传输层抽象。
//!
//! 字节级事实源是 `rock3-contracts/wire/envelope.schema.json`（歧义裁定见 `rock3-contracts/README.md`）。
//! v0.0.1 交付：128B 消息头编解码 + 与契约逐字段对齐的守护测试。
//! M2 交付：`trait Transport` 三件（连接 / 监听 / 端点）+ 所有权移交帧缓冲 + uds 实现
//! （ADR-0007 §裁定 3 / ADR-0008）。

// no_std 起手（0.0.7 批B）：协议层纯 core+alloc，裸金属目标（xtensa）可编译；
// std 目标经条件性 `extern crate std` 恢复 transport 层的 std::io 面——std 目标上
// 行为零变化（std 路径是显式的，不依赖 prelude）。
#![no_std]

// alloc 无条件引入（批J G1）：Rr3FrameBuf/Rr3Frame 的 Vec/String 载体在裸金属
// 目标上走 alloc（std 目标上 alloc 与 std::vec 是同一实现，零行为差）。
extern crate alloc;

#[cfg(not(target_os = "none"))]
extern crate std;

/// 发布版本：编译期嵌入仓根 `VERSION`。真值单点放本 crate——rrd（守护侧）与六个
/// 模块（`rr3mod` 及直依）都依赖 rr-ipc，是两侧唯一的共同底座；此前 rrd 横幅与
/// 六模块自述各自写死 `0.0.1`，发布到 0.0.8 后板上日志仍在印旧号。
pub const RR3_BUILD_VERSION: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../VERSION"));

/// 嵌入版本行去掉尾部换行（`include_str!` 原样带换行）。
pub fn rr3_build_version() -> &'static str {
    RR3_BUILD_VERSION.trim()
}

// 板侧绑定载荷真值（批N4 件七(b) 基-24 桥上配置腿）：no_std 纯 core，宿主
// （rr-hal 下发腿）与板侧（esp32-periph-base 接收腿）两侧消费；JSON 遍历留
// 各自消费面（本 crate 不引 serde_json——no_std 纪律）。
pub mod bindings;
// 环境变量 UTF-8 裁决（S49-228）：std::ffi 面，裸金属目标不载。
#[cfg(not(target_os = "none"))]
pub mod env;
// 证据引用校验（brain B-15，批N4 件一）：std::fs 文件面，裸金属目标不载文件
// 系统；消费面（面板写面/装载期）都在 std 语境。批N21 件四：门拓 windows——
// rrd 装载期半边（校验⑥-e）无条件消费本模块，原 any(linux,macos) 门令 rrd 在
// Windows target 编不过（⑨-y 红根因）；audio_session/persist 无跨平台消费面，
// 维持原门不动。
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "espidf"
))]
pub mod audit;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod evidence;
pub mod framing;
pub mod protocol;
pub mod redact;
pub mod url;
// 板面音频会话握手（A 批 c2 上提单点）：Rr3UartConn 同径 cfg 门（linux/macos）。
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod audio_session;
// 本地落盘原子序（批N4 件四 I-20 下沉，全仓唯一实现）：std::fs 文件面，与
// evidence 同径 cfg 门——消费面（rrd 计数/档案、面板凭据）都在宿主 std 语境。
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod persist;
// 带帽读取（批832）：与 persist 同址的文件面机制（读上界 / 写序各一份）。
// 消费面（rrd、rr3-ota-ctl、rr3mod 启动文本）与 persist 同径；espidf 侧
// rr3mod 的 manifest/config 装载也走本模块（非 linux/macos 走形制门回退）。
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "espidf"
))]
pub mod read;
// 属性面/设备面形制门（批1821，N-35）：sysfs 属性直写单点与字符设备开口单点
// （O_NOFOLLOW 单 fd 形制门）；消费面为板侧固件（Pi）与宿主工具，cfg 门与 read 同径。
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod attr;
// 系统熵随机串（令牌/会话/挑战单点）：与 persist 同址的文件面机制，消费面
// （rr3-ctl 令牌轮换、rr3-interact 会话与确认挑战）同径，故 cfg 门一致。
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod rand;
// transport 层拆门（批J G1，ADR-0018 修订 3 ①）：窄缝 bytestream（Rr3ByteStream）
// 与帧缓冲 buf（alloc 面）在裸金属目标（target_os="none"，如 0.0.7 层① 的
// xtensa-esp32-none-elf）上可达——"板侧接总线 = 实现两个 usize 方法"由此成立；
// std::io 半边（frame/uds/uart + Listener/Endpoint trait + std 单向 adapter）
// 留在门内。ESP32 侧 std 语境（esp-rs std / espidf 目标，0.0.7 Q2 裁定）走 unix
// 系照常编译，行为与线上字节零改动。
pub mod transport;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use audio_session::{
    handshake, ok_reply_line, read_reply_line, HANDSHAKE_RETRY_PAUSE, HANDSHAKE_TRIES, READ_BLOCK,
    READ_TIMEOUT_MS, REPLY_TIMEOUT_MS, RESYNC_ZERO_BAIL, SETTLE,
};
pub use bindings::{
    rr3_board_bind_entry, rr3_cred_store_parse, rr3_gpio_num_parse, Rr3BoardBindings,
    RR3_BOARD_BINDING_ADC_RAIL_PIN, RR3_BOARD_BINDING_CRED_STORE, RR3_BOARD_BINDING_I2C_SCL,
    RR3_BOARD_BINDING_I2C_SDA, RR3_BOARD_BINDING_I2S_BCLK, RR3_BOARD_BINDING_I2S_SD,
    RR3_BOARD_BINDING_I2S_WS, RR3_BOARD_BINDING_KEYS, RR3_BOARD_BINDING_LEDC_PAN,
    RR3_BOARD_BINDING_LEDC_TILT, RR3_BOARD_BINDING_UART2_RX, RR3_BOARD_BINDING_UART2_TX,
    RR3_METHOD_SET_BINDINGS,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use evidence::{rr3_evidence_ref_ok, rr3_evidence_verify};
pub use framing::{Assembled, FrameAssembler, RR3_FRAMING_PLEN_CAP_DEFAULT, RR3_MAGIC_LE};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use persist::{
    rr3_atomic_store, rr3_commit_staged, rr3_stage_excl, rr3_stage_stream, rr3_store_perm,
    rr3_sync_dir, rr3_tmp_of,
};
pub use protocol::b64::{rr3_base64_decode, rr3_base64_encode, Rr3Base64Error};
pub use protocol::body::{rr3_body_encode, rr3_body_split, Rr3BodyError, RR3_BODY_TYPE_PREFIX_LEN};
pub use protocol::golden::{rr3_golden_frame, RR3_GOLDEN_BODIES, RR3_GOLDEN_HDR};
pub use protocol::header::{
    flags, opcode, rr3_crc32, rr3_crc32_final, rr3_crc32_init, rr3_crc32_update, rr3_header_encode,
    Rr3HdrError, Rr3Header, Rr3PayloadType, Rr3StatusCode, MAGIC, MAX_PAYLOAD_LEN,
    RR3_IPC_HDR_SIZE,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use rand::{rr3_rand_digits, rr3_rand_hex};
pub use redact::rr3_redact_secrets;
// 窄缝与帧缓冲（no_std 可达，无条件导出）；帧数据形状（Rr3Frame / 编码）住
// protocol::wire；io 半边（读写）依赖 std::io，随门控。
#[cfg(not(target_os = "none"))]
pub use env::rr3_env_utf8;
pub use protocol::wire::{rr3_frame_to_bytes, Rr3Frame, Rr3FrameError};
pub use transport::buf::{rr3_fbuf_read_cap, rr3_framebuf_read, rr3_verify_crc, Rr3FrameBuf};
pub use transport::bytestream::Rr3ByteStream;
#[cfg(not(target_os = "none"))]
pub use transport::frame::rr3_frame_write_io;
#[cfg(not(target_os = "none"))]
pub use transport::frame::{rr3_frame_read, rr3_frame_read_cap, rr3_frame_write};
#[cfg(not(target_os = "none"))]
pub use transport::rr3_bus_env;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use transport::uart::{
    rr3_uart_baud_speed, rr3_uart_raw_fd, Rr3UartConn, RR3_UART_BAUD_DEFAULT,
};
#[cfg(unix)]
pub use transport::uds::Rr3UdsListener;
pub use transport::{Rr3TransportConn, RR3_BUS_PATH_ENV, RR3_UDS_PATH_DEFAULT};
#[cfg(not(target_os = "none"))]
pub use transport::{Rr3TransportEndpoint, Rr3TransportListener};

/// 契约 schema 版本（对应 `rock3-contracts/wire/envelope.schema.json` 的冻结轮次）
pub const RR3_CONTRACT_SCHEMA_VERSION: u32 = 1;

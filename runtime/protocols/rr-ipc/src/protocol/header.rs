// SPDX-License-Identifier: Apache-2.0
//! A-IPC 128B 定长消息头（Layout C）常量与编解码。
//!
//! 偏移/长度必须与 `rock3-contracts/wire/envelope.schema.json` 的 `x-offset-table` 完全一致，
//! 由本模块 `tests` 在 `cargo test` 时机器校验。

mod enums;

pub use enums::{flags, opcode, Rr3PayloadType, Rr3StatusCode};

mod crc;

pub use crc::{rr3_crc32, rr3_crc32_final, rr3_crc32_init, rr3_crc32_update};

/// 消息头字节数（AOS-STD-IPC-001）
pub const RR3_IPC_HDR_SIZE: usize = 128;

/// 魔数字段值；LE 落盘后线上字节为 31 45 52 41（AOS-STD-IPC-020）
pub const MAGIC: u32 = 0x4152_4531;

/// payload_len 上限 64 MiB（AOS-STD-IPC-021）
pub const MAX_PAYLOAD_LEN: u32 = 64 * 1024 * 1024;

pub const OFF_MAGIC: usize = 0;
pub const OFF_OPCODE: usize = 4;
pub const OFF_FLAGS: usize = 6;
pub const OFF_TRACE_ID: usize = 8;
pub const OFF_TIMESTAMP_NS: usize = 16;
pub const OFF_SRC_TASK: usize = 24;
pub const OFF_DST_TASK: usize = 32;
pub const OFF_PAYLOAD_LEN: usize = 40;
/// 载荷 CRC32 偏移（预留区首 4 字节，2026-10-30 启用；见 [`rr3_crc32`]）。
pub const OFF_CRC32: usize = 44;
/// 预留区偏移（CRC 之后的剩余部分，仍必须全 0）。
pub const OFF_RESERVED: usize = 48;

pub const LEN_MAGIC: usize = 4;
pub const LEN_OPCODE: usize = 2;
pub const LEN_FLAGS: usize = 2;
pub const LEN_TRACE_ID: usize = 8;
pub const LEN_TIMESTAMP_NS: usize = 8;
pub const LEN_SRC_TASK: usize = 8;
pub const LEN_DST_TASK: usize = 8;
pub const LEN_PAYLOAD_LEN: usize = 4;
/// 载荷 CRC32 宽度。
pub const LEN_CRC32: usize = 4;
pub const LEN_RESERVED: usize = 80;

// ---------------------------------------------------------------------------
// IPC-T-003 编译期布局断言（ADR-0006 后果项）。
//
// 这些 `const _` 在 **const 求值期**校验：任意目标——含 `cargo check --target
// aarch64-unknown-linux-gnu` 交叉编译——只要编译通过，下列偏移连续性、头长合计、
// magic 小端线上字节与 payload 类型枚举值即已成立，不依赖 `cargo test` 有没有人跑。
// 它们与运行期守护（本模块 tests 与 tests/envelope_meta.rs 读契约 JSON 的那批）分工：
// 这里钉"布局自洽"，那里钉"与契约文件一致"；跨架构等值本身由 `ci/platform/ipct003.sh`
// 三方对拍（登记于 conventions.md §2，不进七步门）。
const _: () = assert!(OFF_MAGIC == 0 && LEN_MAGIC == 4, "magic 必须在偏移 0、宽 4");
const _: () = assert!(
    OFF_OPCODE == OFF_MAGIC + LEN_MAGIC,
    "opcode 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_FLAGS == OFF_OPCODE + LEN_OPCODE,
    "flags 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_TRACE_ID == OFF_FLAGS + LEN_FLAGS,
    "trace_id 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_TIMESTAMP_NS == OFF_TRACE_ID + LEN_TRACE_ID,
    "timestamp_ns 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_SRC_TASK == OFF_TIMESTAMP_NS + LEN_TIMESTAMP_NS,
    "src_task 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_DST_TASK == OFF_SRC_TASK + LEN_SRC_TASK,
    "dst_task 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_PAYLOAD_LEN == OFF_DST_TASK + LEN_DST_TASK,
    "payload_len 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_CRC32 == OFF_PAYLOAD_LEN + LEN_PAYLOAD_LEN,
    "crc32 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_RESERVED == OFF_CRC32 + LEN_CRC32,
    "reserved 偏移出现空洞/重叠"
);
const _: () = assert!(
    OFF_RESERVED + LEN_RESERVED == RR3_IPC_HDR_SIZE,
    "偏移合计必须恰为 128（Layout C）"
);
// magic 的 LE 线上字节 31 45 52 41（rock3-contracts/README.md 歧义裁定：采字段值 0x41524531 小端存储）
const _: () = assert!(
    MAGIC.to_le_bytes()[0] == 0x31
        && MAGIC.to_le_bytes()[1] == 0x45
        && MAGIC.to_le_bytes()[2] == 0x52
        && MAGIC.to_le_bytes()[3] == 0x41,
    "magic LE 线上字节必须为 31 45 52 41"
);
// payload 类型枚举值 L1 冻结（AOS-STD-IPC-005）；改任一值这里先于任何测试变红
const _: () = assert!(
    Rr3PayloadType::Request as u16 == 0x0001
        && Rr3PayloadType::Response as u16 == 0x0002
        && Rr3PayloadType::Event as u16 == 0x0003
        && Rr3PayloadType::Stream as u16 == 0x0004
        && Rr3PayloadType::Notification as u16 == 0x0005,
    "payload 类型枚举值冻结（L1），不得变更"
);

/// 头解析错误
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3HdrError {
    /// 字节数不足 128
    TooShort { got: usize },
    /// magic 字段值不符（IPC-T-002）
    BadMagic { got: u32 },
    /// reserved 区非全 0（ADR-0006：扩展必须经 flags 标记）
    ReservedNotZero,
    /// payload_len 超 64 MiB
    PayloadTooLarge { len: u32 },
}

/// 消息头视图（解析结果，不含 payload）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3Header {
    pub opcode: u16,
    pub flags: u16,
    pub trace_id: u64,
    pub timestamp_ns: u64,
    pub src_task: u64,
    pub dst_task: u64,
    pub payload_len: u32,
    /// 载荷 CRC32（`0xEDB88320` 反射多项式，初值/异或均为 `0xFFFF_FFFF`）。
    /// **必须与 payload 一致**——发送侧由 [`rr3_header_encode`] 自动写入，
    /// 接收侧在拿到 payload 后必须校验（[`rr3_crc32`]）。头部自身完整性由 magic /
    /// 保留区全零 / payload_len 护栏三重限定，故 CRC 只覆盖载荷。
    pub payload_crc32: u32,
}

/// 保留区必须全零（线上形状漂移的当场签名）。
fn rr3_reserved_zero(buf: &[u8]) -> bool {
    buf[OFF_RESERVED..OFF_RESERVED + LEN_RESERVED]
        .iter()
        .all(|&b| b == 0)
}

/// 头层前置判据：magic 对齐 + 保留区全零（形状漂移的当场签名）。
fn rr3_hdr_precheck(magic: u32, buf: &[u8]) -> Result<(), Rr3HdrError> {
    if magic != MAGIC {
        return Err(Rr3HdrError::BadMagic { got: magic });
    }
    if !rr3_reserved_zero(buf) {
        return Err(Rr3HdrError::ReservedNotZero);
    }
    Ok(())
}

/// 头层前置判据（magic → 保留区 → payload_len 上界），定长头上取 payload_len。
/// 入参是已证明 128 字节的定长数组：字段读全部是编译期可判界的下标，无 unwrap。
/// 定长小端字段读：偏移由 `OFF_*` 常量给出、头长恒 128；越界只可能是偏移表
/// 未来改错，按 0 读不 panic（字段边界另有编译期常量对拍）。
fn rr3_le<const N: usize>(h: &[u8; RR3_IPC_HDR_SIZE], o: usize) -> [u8; N] {
    let mut a = [0u8; N];
    if let Some(s) = h.get(o..o + N) {
        a.copy_from_slice(s);
    }
    a
}

fn rr3_hdr_check(h: &[u8; RR3_IPC_HDR_SIZE]) -> Result<u32, Rr3HdrError> {
    let magic = u32::from_le_bytes([
        h[OFF_MAGIC],
        h[OFF_MAGIC + 1],
        h[OFF_MAGIC + 2],
        h[OFF_MAGIC + 3],
    ]);
    rr3_hdr_precheck(magic, h)?;
    let len = u32::from_le_bytes([
        h[OFF_PAYLOAD_LEN],
        h[OFF_PAYLOAD_LEN + 1],
        h[OFF_PAYLOAD_LEN + 2],
        h[OFF_PAYLOAD_LEN + 3],
    ]);
    rr3_hdr_len_max(len)
}

/// 载荷长度上界（超过即拒，防自称长度撑爆上限）。
fn rr3_hdr_len_max(payload_len: u32) -> Result<u32, Rr3HdrError> {
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(Rr3HdrError::PayloadTooLarge { len: payload_len });
    }
    Ok(payload_len)
}

impl Rr3Header {
    /// 广播目标（dst_task = 0，标准不为其设独立标志位）
    pub fn rr3_hdr_broadcast(opcode: u16, payload_len: u32) -> Self {
        Self {
            opcode,
            flags: 0,
            trace_id: 0,
            timestamp_ns: 0,
            src_task: 0,
            dst_task: 0,
            payload_len,
            payload_crc32: 0,
        }
    }

    /// 直连 SEND 头（flags/trace=0）：载荷长与 CRC 从 payload 实算，出站帧
    /// 构造单点（rrd 应答/广播、面板 ctl、rr3-ctl、sim 观察者共用）。
    pub fn rr3_hdr_send(timestamp_ns: u64, src_task: u64, dst_task: u64, payload: &[u8]) -> Self {
        Self {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns,
            src_task,
            dst_task,
            payload_len: payload.len() as u32,
            payload_crc32: rr3_crc32(payload),
        }
    }

    /// 解析 128 字节头（小端）。IPC-T-001/002/010。**不校验 CRC**（此处的入参只有
    /// 头，CRC 覆盖载荷）——校验点在拿到 payload 的调用方（见 [`rr3_crc32`]）。
    pub fn from_bytes(buf: &[u8]) -> Result<Self, Rr3HdrError> {
        // 一次性收成 128 字节定长视图：后续字段下标全部编译期可判界，畸形输入
        // 在入口即 TooShort，解析体内不再有 unwrap/运行时越界。
        let h: &[u8; RR3_IPC_HDR_SIZE] = buf
            .get(..RR3_IPC_HDR_SIZE)
            .and_then(|s| s.try_into().ok())
            .ok_or(Rr3HdrError::TooShort { got: buf.len() })?;
        let payload_len = rr3_hdr_check(h)?;
        Ok(Self {
            opcode: u16::from_le_bytes(rr3_le(h, OFF_OPCODE)),
            // 未知 flags 位原样保留、不报错：AOS-STD-IPC-004 要求接收方忽略未知位
            flags: u16::from_le_bytes(rr3_le(h, OFF_FLAGS)),
            trace_id: u64::from_le_bytes(rr3_le(h, OFF_TRACE_ID)),
            timestamp_ns: u64::from_le_bytes(rr3_le(h, OFF_TIMESTAMP_NS)),
            src_task: u64::from_le_bytes(rr3_le(h, OFF_SRC_TASK)),
            dst_task: u64::from_le_bytes(rr3_le(h, OFF_DST_TASK)),
            payload_len,
            payload_crc32: u32::from_le_bytes(rr3_le(h, OFF_CRC32)),
        })
    }

    /// 编码为 128 字节（reserved 自动全 0）。const：`cargo check` 任意目标即求值，
    /// golden 对拍（本文件末尾 `const _`）因此在每个目标编译期成立——0.0.7 批B 第④路。
    ///
    /// 写出的 `payload_crc32` 取结构体字段值：**发送路径不得直接用本函数**（不知道
    /// 载荷就填不出 CRC），要用 [`rr3_header_encode`]。
    pub const fn to_bytes(&self) -> [u8; RR3_IPC_HDR_SIZE] {
        let mut buf = [0u8; RR3_IPC_HDR_SIZE];
        put_le(&mut buf, OFF_MAGIC, MAGIC as u64, LEN_MAGIC);
        put_le(&mut buf, OFF_OPCODE, self.opcode as u64, LEN_OPCODE);
        put_le(&mut buf, OFF_FLAGS, self.flags as u64, LEN_FLAGS);
        put_le(&mut buf, OFF_TRACE_ID, self.trace_id, LEN_TRACE_ID);
        put_le(
            &mut buf,
            OFF_TIMESTAMP_NS,
            self.timestamp_ns,
            LEN_TIMESTAMP_NS,
        );
        put_le(&mut buf, OFF_SRC_TASK, self.src_task, LEN_SRC_TASK);
        put_le(&mut buf, OFF_DST_TASK, self.dst_task, LEN_DST_TASK);
        put_le(
            &mut buf,
            OFF_PAYLOAD_LEN,
            self.payload_len as u64,
            LEN_PAYLOAD_LEN,
        );
        put_le(&mut buf, OFF_CRC32, self.payload_crc32 as u64, LEN_CRC32);
        buf
    }
}

/// 编出带正确 CRC 的 128B 头（**发送路径的唯一入口**）：CRC 覆盖整段 payload。
///
/// 头里的 `payload_len` 与载荷长度不一致时 CRC 仍会算出来，但长度门（
/// [`Rr3FrameError::LengthMismatch`](crate::protocol::wire::Rr3FrameError::LengthMismatch)）
/// 会先拒绝——两层各自独立，不互相代偿。
pub fn rr3_header_encode(hdr: &Rr3Header, payload: &[u8]) -> [u8; RR3_IPC_HDR_SIZE] {
    let mut h = *hdr;
    h.payload_crc32 = rr3_crc32(payload);
    h.to_bytes()
}

/// 小端写 `len` 字节进 `buf[off..]`（const fn：不依赖 `copy_from_slice` 的 const 稳定版本，
/// MSRV 面保持干净）。
const fn put_le(buf: &mut [u8], off: usize, v: u64, len: usize) {
    let mut i = 0;
    while i < len {
        buf[off + i] = (v >> (8 * i)) as u8;
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// IPC-T-003 第④路（0.0.7 批B）：golden 头编译期对拍。
//
// 编码器 `to_bytes` 已 const 化：`cargo +esp check`（xtensa 裸机 none-elf 目标，
// 具体写法见 ci/platform/rr-core-xtensa-check.sh——机制核源码不写板级目标名，批E 零策略门）
// 等**任意目标**编译 rr-ipc 时，下面的 `const _` 都会在该目标的编译器里重新求值——
// 求值通过即"该目标编译出的编码器产出与 golden 文件逐字节一致"，无需运行任何代码。
// 运行期 dump 对拍（x86 / aarch64 / arm64 容器）由 `ci/platform/ipct003.sh` 承担，
// xtensa 真机运行期 dump 归批C UART 夹具（同一判据的第二重证据）。
// golden 路径以 CARGO_MANIFEST_DIR 构建期注入（基-32：契约根不靠手写跨仓层数，
// 目录动一层不再炸机制核）——"路径无关"须注入后才成立（裁-12）。
const GOLDEN_HEADER_HEX: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../rock3-contracts/wire/golden/event-header-128.hex"
));

/// golden 文件前 256 hex 字符（文件 257 字节含尾换行，运行期测试另有全文校验）。
const fn rr3_golden_hdr_hex() -> [u8; 256] {
    let raw: &[u8] = GOLDEN_HEADER_HEX.as_bytes();
    let mut out = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        out[i] = raw[i];
        i += 1;
    }
    out
}

/// 与 `ipct003_dump` 的 `header` 行同一条头（payload_len=96）：字段真值单点在
/// [`crate::protocol::golden::RR3_GOLDEN_HDR`]，此处只做 hex 编码挂进契约对拍链。
const fn golden_header_bytes() -> [u8; 256] {
    let bytes = crate::protocol::golden::RR3_GOLDEN_HDR.to_bytes();
    let mut out = [0u8; 256];
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut i = 0;
    while i < bytes.len() {
        out[i * 2] = HEX[(bytes[i] >> 4) as usize];
        out[i * 2 + 1] = HEX[(bytes[i] & 0x0f) as usize];
        i += 1;
    }
    out
}

/// const 可用的逐字节相等（数组 `==` 在 const 求值里是 nightly 面，手写保持稳定版可编译）。
const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(
    bytes_eq(&golden_header_bytes(), &rr3_golden_hdr_hex()),
    "rr-ipc 编码器输出与 rock3-contracts/wire/golden/event-header-128.hex 不一致——契约字节冻结被破坏（改动编码器或头布局必须同步重出 golden）"
);

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! BLE GATT 配网控制面线协议（no_std）：分片、整帧校验、请求/应答载荷编解码。
//!
//! 传输：客户端向控制特征写分片，每片 8 字节头（版本/首尾标志/序号/整帧长/
//! 偏移）+ 数据；服务端重组为完整帧，帧头 8 字节 + 载荷 + CRC16(Trailer)。
//! 一次请求一个序号；应答为单帧（上限 512 字节），由回复特征整帧读回。

use crate::err::{Rr3ErrText, Rr3HalError};
use crate::link::Rr3WifiScan;

/// 控制请求特征：write-only，载荷为分片流。
pub const RR3_BLE_CTRL_UUID: &str = "52524b33-0004-4b33-8000-000000000004";
/// 应答特征：read，保存最近一次完整应答帧。
pub const RR3_BLE_REPLY_UUID: &str = "52524b33-0005-4b33-8000-000000000005";

/// 整帧最大字节数（含头与 CRC）。
pub const RR3_BLE_FRAME_MAX: usize = 512;
/// 整帧头长度（魔数/版本/类型/序号/载荷长/CRC 固定槽位）；载荷自偏移 8 起。
pub const RR3_BLE_FRAME_HDR: usize = 10;
/// 分片头长度。
pub const RR3_BLE_CHUNK_HDR: usize = 8;

pub const RR3_BLE_PROTO_VER: u8 = 1;

pub const RR3_BLE_REQ_SCAN: u8 = 0x01;
pub const RR3_BLE_REQ_CONNECT: u8 = 0x02;
pub const RR3_BLE_REQ_FORGET: u8 = 0x03;

pub const RR3_BLE_RSP_ACK: u8 = 0x81;
pub const RR3_BLE_RSP_SCAN: u8 = 0x82;
pub const RR3_BLE_RSP_ERR: u8 = 0x83;

pub const RR3_BLE_CODE_OK: u8 = 0;
pub const RR3_BLE_CODE_ARG: u8 = 1;
pub const RR3_BLE_CODE_BACKEND: u8 = 2;

pub const RR3_BLE_CHUNK_FIRST: u8 = 0x01;
pub const RR3_BLE_CHUNK_LAST: u8 = 0x02;

pub const RR3_BLE_SSID_MAX: usize = 32;
pub const RR3_BLE_PASS_MAX: usize = 64;
pub const RR3_BLE_TEXT_MAX: usize = 160;
pub const RR3_BLE_SCAN_MAX: usize = 12;
pub const RR3_BLE_RSSI_NONE: i8 = -128;

fn rr3_ble_bad(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

/// 完整帧视图（已通过魔数、版本、长度与 CRC16 校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3BleFrame<'a> {
    pub kind: u8,
    pub seq: u16,
    pub payload: &'a [u8],
}

/// 分片视图（已通过版本/标志/长度/偏移形制校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3BleChunk<'a> {
    pub flags: u8,
    pub seq: u16,
    pub total: u16,
    pub offset: u16,
    pub data: &'a [u8],
}

/// CRC-16/CCITT-FALSE（多项式 0x1021，初值 0xFFFF）。
pub fn rr3_ble_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 组装整帧（头 8 + 载荷 + CRC16）。
pub fn rr3_ble_frame_encode(
    kind: u8,
    seq: u16,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, Rr3HalError> {
    let total = RR3_BLE_FRAME_HDR + payload.len();
    let ok_len = payload.len() <= RR3_BLE_FRAME_MAX - RR3_BLE_FRAME_HDR;
    if !ok_len {
        return Err(rr3_ble_bad("BLE 帧载荷超上限（512 字节）"));
    }
    let Some(buf) = out.get_mut(..total) else {
        return Err(rr3_ble_bad("BLE 帧输出缓冲不足"));
    };
    let mut head = [0u8; 8];
    head[..2].copy_from_slice(b"RR");
    head[2] = RR3_BLE_PROTO_VER;
    head[3] = kind;
    head[4..6].copy_from_slice(&seq.to_be_bytes());
    head[6..8].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    let body_end = 8 + payload.len();
    buf[..8].copy_from_slice(&head);
    buf[8..body_end].copy_from_slice(payload);
    let crc = rr3_ble_crc16(&buf[..body_end]);
    buf[body_end..total].copy_from_slice(&crc.to_be_bytes());
    Ok(total)
}

/// 解析并校验整帧。
pub fn rr3_ble_frame_parse(raw: &[u8]) -> Result<Rr3BleFrame<'_>, Rr3HalError> {
    let Some(head) = raw.get(..8) else {
        return Err(rr3_ble_bad("BLE 帧过短"));
    };
    let ok_magic = matches!((&head[..2], head[2]), (b"RR", RR3_BLE_PROTO_VER));
    let plen = usize::from(u16::from_be_bytes([head[6], head[7]]));
    let body_end = 8 + plen;
    let total = body_end + 2;
    let ok_len = matches!(
        (
            (RR3_BLE_FRAME_HDR..=RR3_BLE_FRAME_MAX).contains(&raw.len()),
            total == raw.len()
        ),
        (true, true)
    );
    if !ok_magic || !ok_len {
        return Err(rr3_ble_bad("BLE 帧头/长度非法"));
    }
    let Some(crc_slot) = raw.get(body_end..total) else {
        return Err(rr3_ble_bad("BLE 帧 CRC 缺失"));
    };
    let want = u16::from_be_bytes([crc_slot[0], crc_slot[1]]);
    if rr3_ble_crc16(&raw[..body_end]) != want {
        return Err(rr3_ble_bad("BLE 帧 CRC 校验失败"));
    }
    let Some(payload) = raw.get(8..body_end) else {
        return Err(rr3_ble_bad("BLE 帧载荷缺失"));
    };
    Ok(Rr3BleFrame {
        kind: head[3],
        seq: u16::from_be_bytes([head[4], head[5]]),
        payload,
    })
}

/// 解析并校验分片。
pub fn rr3_ble_chunk_parse(raw: &[u8]) -> Result<Rr3BleChunk<'_>, Rr3HalError> {
    let Some(head) = raw.get(..RR3_BLE_CHUNK_HDR) else {
        return Err(rr3_ble_bad("BLE 分片过短"));
    };
    let Some(data) = raw.get(RR3_BLE_CHUNK_HDR..) else {
        return Err(rr3_ble_bad("BLE 分片无数据"));
    };
    let flags = head[1];
    let total = usize::from(u16::from_be_bytes([head[4], head[5]]));
    let offset = usize::from(u16::from_be_bytes([head[6], head[7]]));
    let end = offset + data.len();
    let ok_len = matches!(
        (
            !data.is_empty(),
            (RR3_BLE_FRAME_HDR..=RR3_BLE_FRAME_MAX).contains(&total),
            end <= total
        ),
        (true, true, true)
    );
    let first_ok = matches!(
        (flags & RR3_BLE_CHUNK_FIRST == 0, offset == 0),
        (true, _) | (_, true)
    );
    let last_ok = matches!(
        (flags & RR3_BLE_CHUNK_LAST == 0, end == total),
        (true, _) | (_, true)
    );
    let no_extra = flags & !(RR3_BLE_CHUNK_FIRST | RR3_BLE_CHUNK_LAST) == 0;
    let ok = matches!(
        (
            head[0] == RR3_BLE_PROTO_VER,
            flags != 0,
            no_extra,
            ok_len,
            first_ok,
            last_ok
        ),
        (true, true, true, true, true, true)
    );
    if !ok {
        return Err(rr3_ble_bad("BLE 分片形制非法"));
    }
    Ok(Rr3BleChunk {
        flags,
        seq: u16::from_be_bytes([head[2], head[3]]),
        total: total as u16,
        offset: offset as u16,
        data,
    })
}

/// 连接请求载荷：`ssid_len u8 + ssid + pass_len u8 + pass`（pass 可空）。
pub fn rr3_ble_conn_encode(ssid: &str, pass: &str, out: &mut [u8]) -> Result<usize, Rr3HalError> {
    let sb = ssid.as_bytes();
    let pb = pass.as_bytes();
    let ok_len = !sb.is_empty() && sb.len() <= RR3_BLE_SSID_MAX && pb.len() <= RR3_BLE_PASS_MAX;
    let total = 2 + sb.len() + pb.len();
    let Some(buf) = out.get_mut(..total) else {
        return Err(rr3_ble_bad("BLE 连接载荷输出缓冲不足"));
    };
    if !ok_len {
        return Err(rr3_ble_bad("BLE 连接载荷形制非法"));
    }
    buf[0] = sb.len() as u8;
    buf[1..1 + sb.len()].copy_from_slice(sb);
    let p_at = 1 + sb.len();
    buf[p_at] = pb.len() as u8;
    buf[p_at + 1..total].copy_from_slice(pb);
    Ok(total)
}

/// 解析连接请求载荷，返回 `(ssid_len, pass_len)`；两段原样拷入定长缓冲。
pub fn rr3_ble_conn_parse(
    payload: &[u8],
    ssid_out: &mut [u8; RR3_BLE_SSID_MAX],
    pass_out: &mut [u8; RR3_BLE_PASS_MAX],
) -> Result<(usize, usize), Rr3HalError> {
    let Some(&sl) = payload.first() else {
        return Err(rr3_ble_bad("BLE 连接载荷缺 SSID 长度"));
    };
    let sl = usize::from(sl);
    let p_len_at = 1 + sl;
    let Some(&pl_byte) = payload.get(p_len_at) else {
        return Err(rr3_ble_bad("BLE 连接载荷截断"));
    };
    let pl = usize::from(pl_byte);
    let pass_at = p_len_at + 1;
    let ok_len =
        sl > 0 && sl <= RR3_BLE_SSID_MAX && pl <= RR3_BLE_PASS_MAX && payload.len() == pass_at + pl;
    if !ok_len {
        return Err(rr3_ble_bad("BLE 连接载荷长度非法"));
    }
    let Some(ssid_b) = payload.get(1..1 + sl) else {
        return Err(rr3_ble_bad("BLE 连接载荷截断"));
    };
    let Some(pass_b) = payload.get(pass_at..pass_at + pl) else {
        return Err(rr3_ble_bad("BLE 连接载荷截断"));
    };
    ssid_out[..sl].copy_from_slice(ssid_b);
    pass_out[..pl].copy_from_slice(pass_b);
    Ok((sl, pl))
}

/// 扫描应答载荷：`total u8 + kept u8 + kept * [ssid_len, ssid, rssi, auth]`。
/// 超出条数或输出缓冲时保留前若干条并置 `kept < total`（不静默谎报完整）。
pub fn rr3_ble_scan_encode(scan: &Rr3WifiScan, out: &mut [u8]) -> Result<usize, Rr3HalError> {
    let Some(head) = out.get_mut(..2) else {
        return Err(rr3_ble_bad("BLE 扫描载荷缓冲不足"));
    };
    let total = scan.rr3_wifi_scan_len();
    head[0] = total as u8;
    head[1] = 0;
    let mut pos = 2usize;
    let mut kept = 0u8;
    for ap in scan.rr3_wifi_scan_aps() {
        let ssid = ap.ssid.rr3_ssid_text_as_str().as_bytes();
        let need = 3 + ssid.len();
        let room = (kept as usize) < RR3_BLE_SCAN_MAX && pos + need <= out.len();
        if !room {
            break;
        }
        let Some(slot) = out.get_mut(pos..pos + need) else {
            break;
        };
        slot[0] = ssid.len() as u8;
        slot[1..1 + ssid.len()].copy_from_slice(ssid);
        slot[1 + ssid.len()] = ap.rssi_dbm.unwrap_or(RR3_BLE_RSSI_NONE) as u8;
        slot[2 + ssid.len()] = u8::from(ap.auth);
        pos += need;
        kept = kept.saturating_add(1);
    }
    out[1] = kept;
    Ok(pos)
}

/// 应答载荷（成功/错误共用）：`req u8 + code u8 + text_len u8 + text`。
pub fn rr3_ble_ack_encode(
    req: u8,
    code: u8,
    text: &str,
    out: &mut [u8],
) -> Result<usize, Rr3HalError> {
    let tb = text.as_bytes();
    let total = 3 + tb.len();
    let ok_len = tb.len() <= RR3_BLE_TEXT_MAX;
    let Some(buf) = out.get_mut(..total) else {
        return Err(rr3_ble_bad("BLE 应答载荷缓冲不足"));
    };
    if !ok_len {
        return Err(rr3_ble_bad("BLE 应答文案超上限"));
    }
    buf[0] = req;
    buf[1] = code;
    buf[2] = tb.len() as u8;
    buf[3..].copy_from_slice(tb);
    Ok(total)
}

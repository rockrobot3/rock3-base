// SPDX-License-Identifier: Apache-2.0
//! 网关应用层帧头编解码：magic/版本/类型/seq/负载边界与文本负载 UTF-8 校验。

pub const RR3_GW_MAGIC: [u8; 4] = *b"RRGW";
pub const RR3_GW_VERSION: u8 = 1;
pub const RR3_GW_HEADER_LEN: usize = 8;
pub const RR3_GW_MAX_PAYLOAD: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3GwType {
    Hello = 1,
    Ready = 2,
    AudioUp = 3,
    AudioDown = 4,
    UtterEnd = 5,
    Action = 6,
    Ping = 7,
    Pong = 8,
    Error = 9,
    TurnEnd = 10,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3GwErr {
    TooShort,
    BadMagic,
    BadVersion,
    UnknownType,
    TooLong,
    OutSmall,
    BadPayload,
    OddPcm,
    BadUtf8,
}

impl Rr3GwErr {
    pub fn rr3_as_str(&self) -> &'static str {
        const MSG: [&str; 9] = [
            "帧长不足 8B",
            "帧 magic 非 RRGW",
            "帧版本非 1",
            "未知消息类型",
            "负载超上限",
            "编码输出缓冲不足",
            "负载形状非法",
            "PCM 长度须为非零偶数",
            "文本负载非 UTF-8",
        ];
        MSG.get(*self as usize).copied().unwrap_or("未知错误")
    }
}

impl Rr3GwType {
    pub fn rr3_as_u8(&self) -> u8 {
        *self as u8
    }

    pub fn rr3_from_u8(v: u8) -> Result<Self, Rr3GwErr> {
        const TYPES: [Rr3GwType; 10] = [
            Rr3GwType::Hello,
            Rr3GwType::Ready,
            Rr3GwType::AudioUp,
            Rr3GwType::AudioDown,
            Rr3GwType::UtterEnd,
            Rr3GwType::Action,
            Rr3GwType::Ping,
            Rr3GwType::Pong,
            Rr3GwType::Error,
            Rr3GwType::TurnEnd,
        ];
        v.checked_sub(1)
            .and_then(|i| TYPES.get(usize::from(i)).copied())
            .ok_or(Rr3GwErr::UnknownType)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3GwFrame<'a> {
    pub kind: Rr3GwType,
    pub seq: u16,
    pub payload: &'a [u8],
}

pub(crate) fn rr3_gw_head(
    kind: Rr3GwType,
    seq: u16,
    payload_len: usize,
    out: &mut [u8],
) -> Result<usize, Rr3GwErr> {
    if payload_len > RR3_GW_MAX_PAYLOAD {
        return Err(Rr3GwErr::TooLong);
    }
    let need = RR3_GW_HEADER_LEN + payload_len;
    if out.len() < need {
        return Err(Rr3GwErr::OutSmall);
    }
    out[..4].copy_from_slice(&RR3_GW_MAGIC);
    out[4] = RR3_GW_VERSION;
    out[5] = kind.rr3_as_u8();
    out[6..8].copy_from_slice(&seq.to_be_bytes());
    Ok(need)
}

pub fn rr3_gw_encode(
    kind: Rr3GwType,
    seq: u16,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, Rr3GwErr> {
    let need = rr3_gw_head(kind, seq, payload.len(), out)?;
    out[RR3_GW_HEADER_LEN..need].copy_from_slice(payload);
    Ok(need)
}

pub fn rr3_gw_decode(buf: &[u8]) -> Result<Rr3GwFrame<'_>, Rr3GwErr> {
    if buf.len() < RR3_GW_HEADER_LEN {
        return Err(Rr3GwErr::TooShort);
    }
    if buf[..4] != RR3_GW_MAGIC {
        return Err(Rr3GwErr::BadMagic);
    }
    if buf[4] != RR3_GW_VERSION {
        return Err(Rr3GwErr::BadVersion);
    }
    let kind = Rr3GwType::rr3_from_u8(buf[5])?;
    let payload = &buf[RR3_GW_HEADER_LEN..];
    if payload.len() > RR3_GW_MAX_PAYLOAD {
        return Err(Rr3GwErr::TooLong);
    }
    let seq = u16::from_be_bytes([buf[6], buf[7]]);
    Ok(Rr3GwFrame { kind, seq, payload })
}

pub fn rr3_gw_text(payload: &[u8]) -> Result<&str, Rr3GwErr> {
    core::str::from_utf8(payload).map_err(|_| Rr3GwErr::BadUtf8)
}

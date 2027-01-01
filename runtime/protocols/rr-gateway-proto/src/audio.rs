// SPDX-License-Identifier: Apache-2.0
//! 音频帧与断句帧：16kHz 单声道 s16le 20ms 分片、DoA 档位与时长编解码。

use crate::frame::{
    rr3_gw_encode, rr3_gw_head, Rr3GwErr, Rr3GwFrame, Rr3GwType, RR3_GW_HEADER_LEN,
};

pub const RR3_GW_PCM_CHUNK: usize = 640;
pub const RR3_GW_PCM_MAX: usize = RR3_GW_PCM_CHUNK;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3GwDoa {
    Unknown = 0,
    Left = 1,
    Center = 2,
    Right = 3,
}

impl Rr3GwDoa {
    pub fn rr3_as_u8(&self) -> u8 {
        *self as u8
    }

    pub fn rr3_from_u8(v: u8) -> Result<Self, Rr3GwErr> {
        match v {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::Left),
            2 => Ok(Self::Center),
            3 => Ok(Self::Right),
            _ => Err(Rr3GwErr::BadPayload),
        }
    }
}

fn rr3_pcm_ok(pcm: &[u8]) -> Result<(), Rr3GwErr> {
    if pcm.is_empty() || pcm.len() > RR3_GW_PCM_MAX {
        return Err(Rr3GwErr::BadPayload);
    }
    if pcm.len() % 2 != 0 {
        return Err(Rr3GwErr::OddPcm);
    }
    Ok(())
}

pub fn rr3_gw_audio_up(
    seq: u16,
    doa: Rr3GwDoa,
    pcm: &[u8],
    out: &mut [u8],
) -> Result<usize, Rr3GwErr> {
    rr3_pcm_ok(pcm)?;
    let need = rr3_gw_head(Rr3GwType::AudioUp, seq, 1 + pcm.len(), out)?;
    out[RR3_GW_HEADER_LEN] = doa.rr3_as_u8();
    out[RR3_GW_HEADER_LEN + 1..need].copy_from_slice(pcm);
    Ok(need)
}

pub fn rr3_gw_audio_down(seq: u16, pcm: &[u8], out: &mut [u8]) -> Result<usize, Rr3GwErr> {
    rr3_pcm_ok(pcm)?;
    rr3_gw_encode(Rr3GwType::AudioDown, seq, pcm, out)
}

pub fn rr3_gw_audio_split<'a>(frame: &Rr3GwFrame<'a>) -> Result<(Rr3GwDoa, &'a [u8]), Rr3GwErr> {
    if frame.kind != Rr3GwType::AudioUp || frame.payload.is_empty() {
        return Err(Rr3GwErr::BadPayload);
    }
    let doa = Rr3GwDoa::rr3_from_u8(frame.payload[0])?;
    let pcm = &frame.payload[1..];
    rr3_pcm_ok(pcm)?;
    Ok((doa, pcm))
}

pub fn rr3_gw_audio_pcm<'a>(frame: &Rr3GwFrame<'a>) -> Result<&'a [u8], Rr3GwErr> {
    if frame.kind != Rr3GwType::AudioDown {
        return Err(Rr3GwErr::BadPayload);
    }
    let pcm = frame.payload;
    rr3_pcm_ok(pcm)?;
    Ok(pcm)
}

pub fn rr3_gw_utter_end(seq: u16, dur_ms: u32, out: &mut [u8]) -> Result<usize, Rr3GwErr> {
    rr3_gw_encode(Rr3GwType::UtterEnd, seq, &dur_ms.to_be_bytes(), out)
}

pub fn rr3_gw_utter_ms(payload: &[u8]) -> Result<u32, Rr3GwErr> {
    if payload.len() != 4 {
        return Err(Rr3GwErr::BadPayload);
    }
    Ok(u32::from_be_bytes([
        payload[0], payload[1], payload[2], payload[3],
    ]))
}

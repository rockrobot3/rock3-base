// SPDX-License-Identifier: Apache-2.0
// 网关协议单测：帧头编解码、边界拒收、音频/断句/文本负载往返。

use super::*;

#[test]
fn frame_roundtrip() {
    let mut out = [0u8; 64];
    let n = rr3_gw_encode(Rr3GwType::Hello, 7, b"{\"dev\":\"c1\"}", &mut out).unwrap();
    assert_eq!(n, 8 + 12);
    assert_eq!(&out[..4], b"RRGW");
    assert_eq!(out[4], 1);
    assert_eq!(out[5], 1);
    assert_eq!(&out[6..8], &[0, 7]);
    let f = rr3_gw_decode(&out[..n]).unwrap();
    assert_eq!(f.kind, Rr3GwType::Hello);
    assert_eq!(f.seq, 7);
    assert_eq!(rr3_gw_text(f.payload).unwrap(), "{\"dev\":\"c1\"}");
}

#[test]
fn frame_rejects_bad() {
    let mut out = [0u8; 32];
    let n = rr3_gw_encode(Rr3GwType::Ping, 1, b"x", &mut out).unwrap();
    assert_eq!(rr3_gw_decode(&out[..7]), Err(Rr3GwErr::TooShort));
    out[0] = b'X';
    assert_eq!(rr3_gw_decode(&out[..n]), Err(Rr3GwErr::BadMagic));
    out[0] = b'R';
    out[4] = 2;
    assert_eq!(rr3_gw_decode(&out[..n]), Err(Rr3GwErr::BadVersion));
    out[4] = 1;
    out[5] = 99;
    assert_eq!(rr3_gw_decode(&out[..n]), Err(Rr3GwErr::UnknownType));
    assert_eq!(
        rr3_gw_encode(Rr3GwType::Hello, 0, &[0u8; 1025], &mut out),
        Err(Rr3GwErr::TooLong)
    );
    assert_eq!(
        rr3_gw_encode(Rr3GwType::Hello, 0, &[0u8; 32], &mut out),
        Err(Rr3GwErr::OutSmall)
    );
    assert_eq!(rr3_gw_text(&[0xff]), Err(Rr3GwErr::BadUtf8));
    assert_eq!(Rr3GwType::rr3_from_u8(0), Err(Rr3GwErr::UnknownType));

    let m = rr3_gw_encode(Rr3GwType::TurnEnd, 8, b"{\"status\":\"ok\"}", &mut out).unwrap();
    let f = rr3_gw_decode(&out[..m]).unwrap();
    assert_eq!(f.kind, Rr3GwType::TurnEnd);
    assert_eq!(f.seq, 8);
}

#[test]
fn audio_up_roundtrip() {
    let mut pcm = [0u8; RR3_GW_PCM_CHUNK];
    for (i, b) in pcm.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let mut out = [0u8; 700];
    let n = rr3_gw_audio_up(3, Rr3GwDoa::Left, &pcm, &mut out).unwrap();
    assert_eq!(n, 8 + 1 + RR3_GW_PCM_CHUNK);
    let f = rr3_gw_decode(&out[..n]).unwrap();
    assert_eq!(f.kind, Rr3GwType::AudioUp);
    assert_eq!(f.seq, 3);
    let (doa, got) = rr3_gw_audio_split(&f).unwrap();
    assert_eq!(doa, Rr3GwDoa::Left);
    assert_eq!(got, &pcm[..]);
}

#[test]
fn audio_down_roundtrip() {
    let pcm = [1u8; 320];
    let mut out = [0u8; 400];
    let n = rr3_gw_audio_down(9, &pcm, &mut out).unwrap();
    let f = rr3_gw_decode(&out[..n]).unwrap();
    assert_eq!(f.seq, 9);
    assert_eq!(rr3_gw_audio_pcm(&f).unwrap(), &pcm[..]);
    let mut bad = f;
    bad.kind = Rr3GwType::Ready;
    assert_eq!(rr3_gw_audio_pcm(&bad), Err(Rr3GwErr::BadPayload));
}

#[test]
fn audio_rejects_bad_shape() {
    let mut out = [0u8; 800];
    assert_eq!(
        rr3_gw_audio_up(0, Rr3GwDoa::Center, &[], &mut out),
        Err(Rr3GwErr::BadPayload)
    );
    assert_eq!(
        rr3_gw_audio_up(0, Rr3GwDoa::Center, &[0u8; 3], &mut out),
        Err(Rr3GwErr::OddPcm)
    );
    assert_eq!(
        rr3_gw_audio_down(0, &[0u8; 642], &mut out),
        Err(Rr3GwErr::BadPayload)
    );
    assert_eq!(Rr3GwDoa::rr3_from_u8(4), Err(Rr3GwErr::BadPayload));
}

#[test]
fn utter_end_roundtrip() {
    let mut out = [0u8; 16];
    let n = rr3_gw_utter_end(55, 1234, &mut out).unwrap();
    let f = rr3_gw_decode(&out[..n]).unwrap();
    assert_eq!(f.kind, Rr3GwType::UtterEnd);
    assert_eq!(f.seq, 55);
    assert_eq!(rr3_gw_utter_ms(f.payload).unwrap(), 1234);
    assert_eq!(rr3_gw_utter_ms(&[0, 0]), Err(Rr3GwErr::BadPayload));
    assert_eq!(Rr3GwErr::OddPcm.rr3_as_str(), "PCM 长度须为非零偶数");
}

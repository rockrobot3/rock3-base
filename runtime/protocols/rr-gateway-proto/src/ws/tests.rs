// SPDX-License-Identifier: Apache-2.0
// 局域网 WebSocket 线协议单测：SHA1/Base64 黄金向量、握手请求/应答与单帧往返拒收。

use super::*;

fn rr3_sha1(data: &[u8]) -> [u8; 20] {
    let mut h = Rr3Sha1::rr3_new();
    h.rr3_push(data);
    h.rr3_final()
}

#[test]
fn sha1_b64_vectors() {
    assert_eq!(
        rr3_sha1(b"abc"),
        [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
            0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
        ]
    );
    let mut out = [0u8; 32];
    let n = rr3_b64(&rr3_sha1(b"abc"), &mut out).unwrap();
    assert_eq!(&out[..n], b"qZk+NkcGgWq6PiVxeFDCbJzQ2J0=");
    for (src, want) in [
        (&b""[..], &b""[..]),
        (b"f", b"Zg=="),
        (b"fo", b"Zm8="),
        (b"foo", b"Zm9v"),
    ] {
        let n = rr3_b64(src, &mut out).unwrap();
        assert_eq!(&out[..n], want);
    }
    assert_eq!(rr3_b64(b"f", &mut [0u8; 3]), Err(Rr3WsErr::OutSmall));
}

#[test]
fn accept_vector() {
    let mut out = [0u8; RR3_WS_ACCEPT_LEN];
    let n = rr3_ws_accept("dGhlIHNhbXBsZSBub25jZQ==", &mut out).unwrap();
    assert_eq!(n, RR3_WS_ACCEPT_LEN);
    assert_eq!(&out[..n], b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    assert_eq!(rr3_ws_accept("k", &mut [0u8; 8]), Err(Rr3WsErr::OutSmall));
}

#[test]
fn req_and_ok() {
    let mut out = [0u8; 256];
    let n = rr3_ws_req(
        "192.168.1.9",
        8765,
        "/ws",
        "dGhlIHNhbXBsZSBub25jZQ==",
        &mut out,
    )
    .unwrap();
    let req = core::str::from_utf8(&out[..n]).unwrap();
    assert!(req.starts_with("GET /ws HTTP/1.1\r\nHost: 192.168.1.9:8765\r\n"));
    assert!(req.contains("Upgrade: websocket\r\nConnection: Upgrade\r\n"));
    assert!(req.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
    assert!(req.ends_with("Sec-WebSocket-Version: 13\r\n\r\n"));
    let n = rr3_ws_req("fe80::1", 8765, "/ws", "k", &mut out).unwrap();
    let v6 = core::str::from_utf8(&out[..n]).unwrap();
    assert!(v6.starts_with("GET /ws HTTP/1.1\r\nHost: [fe80::1]:8765\r\n"));
    let n = rr3_ws_req("[::1]", 1, "/", "k", &mut out).unwrap();
    let br = core::str::from_utf8(&out[..n]).unwrap();
    assert!(br.contains("\r\nHost: [::1]:1\r\n"));
    assert_eq!(
        rr3_ws_req("h", 1, "/", "k", &mut [0u8; 16]),
        Err(Rr3WsErr::OutSmall)
    );

    let resp = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    assert!(rr3_ws_ok(resp, "dGhlIHNhbXBsZSBub25jZQ=="));
    assert!(!rr3_ws_ok(resp, "other"));
    assert!(!rr3_ws_ok(
        b"HTTP/1.1 400 Bad\r\n\r\n",
        "dGhlIHNhbXBsZSBub25jZQ=="
    ));
}

#[test]
fn frame_roundtrip_both_ways() {
    let payload = [0x5Au8; 200];
    let mask = [1u8, 2, 3, 4];
    let mut wire = [0u8; 256];
    let n = rr3_ws_frame_put(0x2, &payload, Some(mask), &mut wire).unwrap();
    assert_eq!(wire[1], 0x80 | 126);
    let f = rr3_ws_frame_dec(&mut wire[..n], true).unwrap();
    assert_eq!(f.op, 0x2);
    assert_eq!(f.payload, &payload[..]);
    assert_eq!(
        rr3_ws_frame_dec(&mut wire[..n], false),
        Err(Rr3WsErr::BadMask)
    );

    let mut srv = [0u8; 64];
    let m = rr3_ws_frame_put(0x1, b"hi", None, &mut srv).unwrap();
    assert_eq!(&srv[..m], b"\x81\x02hi");
    let f = rr3_ws_frame_dec(&mut srv[..m], false).unwrap();
    assert_eq!(f.op, 0x1);
    assert_eq!(f.payload, b"hi");
    assert_eq!(
        rr3_ws_frame_dec(&mut srv[..m], true),
        Err(Rr3WsErr::BadMask)
    );
    assert_eq!(
        rr3_ws_frame_put(0x2, &payload, None, &mut [0u8; 8]),
        Err(Rr3WsErr::OutSmall)
    );
    assert_eq!(
        rr3_ws_frame_put(0x9, &[0u8; 126], None, &mut srv),
        Err(Rr3WsErr::BadOp)
    );
}

#[test]
fn frame_rejects_bad() {
    let mut out = [0u8; 16];
    let n = rr3_ws_frame_put(0x2, b"ab", None, &mut out).unwrap();
    assert_eq!(
        rr3_ws_frame_dec(&mut out[..1], false),
        Err(Rr3WsErr::BadFrame)
    );

    let mut frag = out;
    frag[0] = 0x02;
    assert_eq!(
        rr3_ws_frame_dec(&mut frag[..n], false),
        Err(Rr3WsErr::Fragmented)
    );
    let mut rsv = out;
    rsv[0] = 0xC2;
    assert_eq!(
        rr3_ws_frame_dec(&mut rsv[..n], false),
        Err(Rr3WsErr::BadFrame)
    );
    let mut op = out;
    op[0] = 0x83;
    assert_eq!(rr3_ws_frame_dec(&mut op[..n], false), Err(Rr3WsErr::BadOp));
    assert_eq!(
        rr3_ws_frame_dec(&mut out[..n - 1], false),
        Err(Rr3WsErr::BadFrame)
    );

    assert_eq!(rr3_ws_ext_n(126), 2);
    assert_eq!(rr3_ws_ext_n(127), 8);
    assert_eq!(rr3_ws_ext_n(12), 0);
    assert_eq!(rr3_ws_len(126, &[0, 5]), Err(Rr3WsErr::BadFrame));
    assert_eq!(rr3_ws_len(126, &[0x10, 0x00]), Err(Rr3WsErr::TooLong));
    assert_eq!(rr3_ws_len(126, &[0, 126]), Ok(126));
    assert_eq!(
        rr3_ws_len(127, &[0, 0, 0, 0, 0, 0, 0, 0]),
        Err(Rr3WsErr::BadFrame)
    );
    assert_eq!(
        rr3_ws_len(127, &[0, 0, 0, 0, 0, 0, 0x08, 0x01]),
        Err(Rr3WsErr::BadFrame)
    );
    assert_eq!(
        rr3_ws_len(127, &[0, 0, 0, 0, 0, 1, 0, 0]),
        Err(Rr3WsErr::TooLong)
    );
    assert!(rr3_ws_h2(0x81, 0x00).unwrap().fin);
    assert_eq!(Rr3WsErr::BadMask.rr3_as_str(), "Ws 掩码方向非法");
}

// SPDX-License-Identifier: Apache-2.0
//! BLE 控制面线协议单元测试（从 tests.rs 拆出，保持单文件 <400 行）。

use crate::*;

/// BLE 线协议：整帧 CRC16 往返与坏帧拒绝（魔数/长度/CRC 各断一例）。
#[test]
fn ble_frame_crc_roundtrip() {
    assert_eq!(rr3_ble_crc16(b"123456789"), 0x29B1);
    let payload = [9u8, 8, 7, 6];
    let mut raw = [0u8; 32];
    let n = rr3_ble_frame_encode(RR3_BLE_REQ_SCAN, 0x1234, &payload, &mut raw).unwrap();
    assert_eq!(n, RR3_BLE_FRAME_HDR + payload.len());
    let f = rr3_ble_frame_parse(&raw[..n]).unwrap();
    assert_eq!(f.kind, RR3_BLE_REQ_SCAN);
    assert_eq!(f.seq, 0x1234);
    assert_eq!(f.payload, &payload);
    assert!(rr3_ble_frame_parse(&raw[..n - 1]).is_err());
    let mut bad = raw;
    bad[2] = 2;
    assert!(rr3_ble_frame_parse(&bad[..n]).is_err());
    let mut bad_crc = raw;
    bad_crc[n - 1] ^= 0x01;
    assert!(rr3_ble_frame_parse(&bad_crc[..n]).is_err());
}

/// BLE 分片头形制：合法首片/末片通过，版本/标志/偏移越界均拒。
#[test]
fn ble_chunk_shape() {
    let mut raw = [0u8; 16];
    raw[0] = RR3_BLE_PROTO_VER;
    raw[1] = RR3_BLE_CHUNK_FIRST;
    raw[2..4].copy_from_slice(&7u16.to_be_bytes());
    raw[4..6].copy_from_slice(&30u16.to_be_bytes());
    raw[6..8].copy_from_slice(&0u16.to_be_bytes());
    raw[8..].copy_from_slice(b"12345678");
    let c = rr3_ble_chunk_parse(&raw).unwrap();
    assert_eq!(c.seq, 7);
    assert_eq!(c.total, 30);
    assert_eq!(c.data, b"12345678");
    assert!(rr3_ble_chunk_parse(&raw[..7]).is_err());
    let mut tail = raw;
    tail[1] = RR3_BLE_CHUNK_LAST;
    tail[6..8].copy_from_slice(&22u16.to_be_bytes());
    assert!(rr3_ble_chunk_parse(&tail).is_ok());
    assert!(rr3_ble_chunk_parse(&tail[..8]).is_err(), "分片不得无数据");
    let mut bad = raw;
    bad[0] = 2;
    assert!(rr3_ble_chunk_parse(&bad).is_err());
    let mut bad_first = raw;
    bad_first[6..8].copy_from_slice(&4u16.to_be_bytes());
    assert!(rr3_ble_chunk_parse(&bad_first).is_err());
    let mut bad_len = raw;
    bad_len[4..6].copy_from_slice(&9u16.to_be_bytes());
    assert!(rr3_ble_chunk_parse(&bad_len).is_err());
}

/// 连接载荷：SSID/口令往返，截断与超限拒绝。
#[test]
fn ble_conn_payload_roundtrip() {
    let mut buf = [0u8; 128];
    let n = rr3_ble_conn_encode("RR3-TEST", "pass-1234", &mut buf).unwrap();
    let mut ssid = [0u8; RR3_BLE_SSID_MAX];
    let mut pass = [0u8; RR3_BLE_PASS_MAX];
    let (sl, pl) = rr3_ble_conn_parse(&buf[..n], &mut ssid, &mut pass).unwrap();
    assert_eq!(&ssid[..sl], b"RR3-TEST");
    assert_eq!(&pass[..pl], b"pass-1234");
    assert!(rr3_ble_conn_parse(&buf[..n - 1], &mut ssid, &mut pass).is_err());
    let long = "x".repeat(RR3_BLE_SSID_MAX + 1);
    assert!(rr3_ble_conn_encode(&long, "pass-1234", &mut buf).is_err());
}

/// 扫描与应答载荷：条数/截断标记/字段往返，应答文案长度受控。
#[test]
fn ble_scan_and_ack_payload() {
    let mut scan = Rr3WifiScan::rr3_wifi_scan_new();
    for (i, rssi) in [(-40i8), -70].iter().enumerate() {
        let name = format!("AP-{i}");
        let ap = Rr3WifiAp {
            ssid: Rr3SsidText::rr3_ssid_text_new(&name),
            rssi_dbm: Some(*rssi),
            auth: i == 0,
        };
        assert!(scan.rr3_wifi_scan_push(ap));
    }
    let mut buf = [0u8; 502];
    let n = rr3_ble_scan_encode(&scan, &mut buf).unwrap();
    assert_eq!(buf[0], 2);
    assert_eq!(buf[1], 2);
    assert_eq!(buf[2], 4);
    assert_eq!(&buf[3..7], b"AP-0");
    assert_eq!(buf[7] as i8, -40);
    assert_eq!(buf[8], 1);
    assert_eq!(n, 2 + 3 + 4 + 3 + 4);
    let ack = rr3_ble_ack_encode(RR3_BLE_REQ_CONNECT, RR3_BLE_CODE_OK, "ok", &mut buf).unwrap();
    assert_eq!(&buf[..ack], b"\x02\x00\x02ok");
    let long = "x".repeat(RR3_BLE_TEXT_MAX + 1);
    assert!(rr3_ble_ack_encode(RR3_BLE_REQ_CONNECT, RR3_BLE_CODE_ARG, &long, &mut buf).is_err());
    let mut tiny = [0u8; 1];
    assert!(rr3_ble_scan_encode(&scan, &mut tiny).is_err());
}

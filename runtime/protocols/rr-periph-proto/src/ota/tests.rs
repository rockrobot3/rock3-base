// SPDX-License-Identifier: Apache-2.0
// OTA 行协议单测：解析/拼接/状态机/CRC 正反例。

use super::*;

#[test]
fn parse_all_lines() {
    assert_eq!(
        rr3_ota_parse("OTA BEGIN 1024 0x1a2B3c4d").unwrap(),
        Rr3OtaReq::Begin {
            total: 1024,
            crc32: 0x1a2b3c4d
        }
    );
    let d = rr3_ota_parse("OTA DATA 7 00ff10").unwrap();
    assert_eq!(
        d,
        Rr3OtaReq::Data {
            seq: 7,
            data: vec![0x00, 0xff, 0x10]
        }
    );
    assert_eq!(rr3_ota_parse("OTA END").unwrap(), Rr3OtaReq::End);
    assert_eq!(rr3_ota_parse("OTA ABORT").unwrap(), Rr3OtaReq::Abort);
    assert_eq!(rr3_ota_parse("OTA STATUS").unwrap(), Rr3OtaReq::Status);
    assert_eq!(rr3_ota_parse("OTA REBOOT").unwrap(), Rr3OtaReq::Reboot);
}

#[test]
fn parse_rejects_bad() {
    for bad in [
        "OTA",
        "OTA NOPE",
        "OTA BEGIN 10",
        "OTA BEGIN 0 00000000 x",
        "OTA BEGIN -1 00000000",
        "OTA DATA 1 abc",
        "OTA DATA 1 zz",
        "OTA DATA x 00",
        "OTA DATA 4294967296 00",
        "OTA END extra",
    ] {
        assert!(rr3_ota_parse(bad).is_err(), "应拒: {bad}");
    }
    let big = format!("OTA DATA 0 {}", "00".repeat(RR3_OTA_CHUNK + 1));
    assert!(rr3_ota_parse(&big).is_err(), "超限单片应拒");
}

#[test]
fn rx_roundtrip_and_idempotent() {
    let img: Vec<u8> = (0..600u32).map(|i| (i * 37 % 251) as u8).collect();
    let crc = rr3_ota_crc(&img);
    let mut rx = Rr3OtaRx::rr3_begin(img.len(), crc).unwrap();
    let mut got = Vec::new();
    let mut seq = 0u32;
    for chunk in img.chunks(RR3_OTA_CHUNK) {
        let mut w = |b: &[u8]| {
            got.extend_from_slice(b);
            Ok(())
        };
        rx.rr3_data(seq, chunk, &mut w).unwrap();
        seq += 1;
        // 模拟 ACK 丢失：重发上一片必须幂等且不重复写入。
        if seq == 2 {
            let mut dup = |b: &[u8]| {
                got.extend_from_slice(b);
                Ok(())
            };
            let n = rx.rr3_data(seq - 1, chunk, &mut dup).unwrap();
            assert_eq!(n, got.len());
        }
    }
    assert_eq!(rx.rr3_end().unwrap(), img.len());
    assert_eq!(got, img);
    assert!(rx.rr3_done());
    assert_eq!(rx.rr3_seq(), 3);
    assert_eq!(rx.rr3_progress(), (img.len(), img.len()));
}

#[test]
fn rx_rejects_bad_sequences_and_crc() {
    let img = vec![7u8; 300];
    let mut rx = Rr3OtaRx::rr3_begin(img.len(), rr3_ota_crc(&img)).unwrap();
    let mut noop = |_: &[u8]| Ok(());
    assert!(rx.rr3_data(1, &img[..10], &mut noop).is_err());
    assert!(rx.rr3_data(0, &img[..257], &mut noop).is_err());
    rx.rr3_data(0, &img[..256], &mut noop).unwrap();
    assert!(rx.rr3_data(1, &img[..256], &mut noop).is_err());
    rx.rr3_data(1, &img[256..], &mut noop).unwrap();
    let mut bad = Rr3OtaRx::rr3_begin(img.len(), 0).unwrap();
    bad.rr3_data(0, &img[..256], &mut noop).unwrap();
    bad.rr3_data(1, &img[256..], &mut noop).unwrap();
    assert!(bad.rr3_end().is_err(), "CRC 不符必须拒");
    assert!(Rr3OtaRx::rr3_begin(0, 0).is_err());
    assert!(Rr3OtaRx::rr3_begin(RR3_OTA_MAX_BYTES + 1, 0).is_err());
    assert!(rr3_ota_crc(&[]) == 0);
}

#[test]
fn line_roundtrip() {
    let data = vec![0xde, 0xad, 0xbe, 0xef];
    let line = rr3_ota_line_data(3, &data);
    assert_eq!(
        rr3_ota_parse(&line).unwrap(),
        Rr3OtaReq::Data { seq: 3, data }
    );
    let b = rr3_ota_line_begin(4096, 0x00c0ffee);
    assert_eq!(
        rr3_ota_parse(&b).unwrap(),
        Rr3OtaReq::Begin {
            total: 4096,
            crc32: 0x00c0ffee
        }
    );
}

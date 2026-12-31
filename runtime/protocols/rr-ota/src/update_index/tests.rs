// SPDX-License-Identifier: Apache-2.0
//! update_index 主机自测：文法、分节顺序、受信主机、验签与 serial 防回滚。

use super::*;
use crate::sign::{rr3_hex_encode, rr3_key_id, rr3_pubkey};

const KID: &str = "0102030405060708";
const HOSTS: [&str; 3] = RR3_INDEX_HOSTS;

fn sample(kid: &str) -> String {
    format!(
        "{RR3_INDEX_HEADER}\n\
channel stable\n\
serial 7\n\
generated_unix 1798600000\n\
min_supported 0.0.1\n\
key_id {kid}\n\
target rk3566 radxa-zero3 0.0.8 https://rockrobot3.spharx.cn/updates/rk3566/\n\
target host-distro host-distro 0.0.8 https://rockrobot3.spharx.cn/updates/host/\n\
mirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\n\
mirror rk3566 radxa-zero3 https://cdn.rockrobot3.spharx.cn/rk3566/\n\
pause host-distro host-distro manual\n\
withdraw pi4b pi4b-board 0.0.7\n"
    )
}

fn parse_err(lines: &str) -> String {
    rr3_index_parse(lines.as_bytes(), "stable", &HOSTS).unwrap_err()
}

#[test]
fn state_roundtrip_and_parse_errors() {
    use crate::update_index::{rr3_state_parse, rr3_state_render};
    let st = Rr3IndexState {
        serial: 7,
        sha256: [0xab; 32],
    };
    let text = rr3_state_render("stable", &st);
    assert_eq!(rr3_state_parse(text.as_bytes(), "stable").unwrap(), st);
    assert!(rr3_state_parse(text.as_bytes(), "beta").is_err());
    assert!(rr3_state_parse(b"rock3-index-state v1\nchannel stable\n", "stable").is_err());
    assert!(rr3_state_parse(text.replace("sha256", "sha").as_bytes(), "stable").is_err());
}

#[test]
fn parse_and_render_roundtrip() {
    let text = sample(KID);
    let idx = rr3_index_parse(text.as_bytes(), "stable", &HOSTS).unwrap();
    assert_eq!(idx.serial, 7);
    assert_eq!(idx.targets.len(), 2);
    assert_eq!(idx.mirrors.len(), 2);
    assert_eq!(idx.pauses.len(), 1);
    assert_eq!(idx.withdraws.len(), 1);
    assert_eq!(rr3_index_render(&idx), text);
    let hit = rr3_index_find(&idx, "rk3566", "radxa-zero3").unwrap();
    assert_eq!(hit.version, "0.0.8");
    assert_eq!(hit.base_url, "https://rockrobot3.spharx.cn/updates/rk3566/");
}

#[test]
fn reject_malformed_lines() {
    let bads: Vec<String> = vec![
        sample(KID).replacen(RR3_INDEX_HEADER, "rock3-update-index v2", 1),
        sample(KID).replace("channel stable", "channel beta"),
        sample(KID).replace("serial 7", "serial 07"),
        sample(KID).replace("serial 7", "serial -1"),
        sample(KID).replace("min_supported 0.0.1", "min_supported v1"),
        sample(KID).replace(KID, "ABCDEF0123456789"),
        format!("{}\nunknown a b\n", sample(KID).trim_end()),
        sample(KID).replace("target rk3566 radxa-zero3", "target RK3566 radxa-zero3"),
        sample(KID).replace("target rk3566 radxa-zero3 ", ""),
        sample(KID).replace("channel stable", "channel stable=1"),
        sample(KID).replace("generated_unix 1798600000\n", ""),
        sample(KID).replace('\n', "\r\n"),
        sample(KID).replace("pause host-distro host-distro manual\n", "pause host-distro host-distro manual\ntarget pi4b pi4b-board 0.0.8 https://rockrobot3.spharx.cn/\n"),
        sample(KID).replace("mirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\n", "mirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\nmirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\n"),
        sample(KID).replace("https://rockrobot3.spharx.cn/updates/rk3566/", "http://rockrobot3.spharx.cn/updates/rk3566/"),
        sample(KID).replace("https://rockrobot3.spharx.cn/updates/rk3566/", "https://user@rockrobot3.spharx.cn/updates/"),
        sample(KID).replace("https://rockrobot3.spharx.cn/updates/rk3566/", "https://evil.example/updates/"),
    ];
    for text in bads {
        assert!(
            rr3_index_parse(text.as_bytes(), "stable", &HOSTS).is_err(),
            "应拒非法索引:\n{text}"
        );
    }
    assert_eq!(
        parse_err(&sample(KID).replace("channel stable", "channel beta")),
        "索引 channel 不匹配或非法: \"beta\""
    );
}

#[test]
fn reject_withdrawn_target_and_dups() {
    let base = sample(KID);
    let text = base.replace(
        "withdraw pi4b pi4b-board 0.0.7\n",
        "withdraw rk3566 radxa-zero3 0.0.8\n",
    );
    let err = rh(&text);
    assert!(err.contains("已被 withdraw 撤版"), "{err}");
    let dup = base.replace(
        "withdraw pi4b pi4b-board 0.0.7\n",
        "withdraw pi4b pi4b-board 0.0.7\nwithdraw pi4b pi4b-board 0.0.7\n",
    );
    assert!(rh(&dup).contains("重复 withdraw"));
    let dup_m = base.replace(
        "mirror rk3566 radxa-zero3 https://cdn.rockrobot3.spharx.cn/rk3566/\n",
        "mirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\n",
    );
    assert!(rh(&dup_m).contains("重复 mirror"));
    let dup_p = base.replace(
        "pause host-distro host-distro manual\n",
        "pause host-distro host-distro manual\npause host-distro host-distro manual\n",
    );
    assert!(rh(&dup_p).contains("重复 pause"));
    let dup_t = base.replace(
        "target host-distro host-distro 0.0.8 https://rockrobot3.spharx.cn/updates/host/\n",
        "target rk3566 radxa-zero3 0.0.8 https://github.com/spharx/rock3-releases/v0.0.8/\n",
    );
    assert!(rh(&dup_t).contains("重复 target"));
}

fn rh(text: &str) -> String {
    rr3_index_parse(text.as_bytes(), "stable", &HOSTS).unwrap_err()
}

#[test]
fn sign_verify_and_tamper() {
    let seed = [7u8; 32];
    let pubkey = rr3_pubkey(&seed);
    let kid = rr3_key_id(&pubkey);
    let text = sample(&rr3_hex_encode(&kid));
    let bytes = text.as_bytes();
    let sig = rr3_index_sign(bytes, &seed);
    let sig_hex = rr3_hex_encode(&sig);
    let pk_hex = rr3_hex_encode(&pubkey);
    let idx = rr3_index_verify(bytes, &sig_hex, &pk_hex, "stable", &HOSTS).unwrap();
    assert_eq!(idx.key_id, kid);

    assert!(rr3_index_verify(bytes, &sig_hex, &pk_hex, "beta", &HOSTS).is_err());
    let other = [8u8; 32];
    let other_pk = rr3_hex_encode(&rr3_pubkey(&other));
    let err = rr3_index_verify(bytes, &sig_hex, &other_pk, "stable", &HOSTS).unwrap_err();
    assert!(err.contains("key_id 不匹配"), "{err}");

    let mut tampered = bytes.to_vec();
    tampered[0] ^= 1;
    assert!(rr3_index_verify(&tampered, &sig_hex, &pk_hex, "stable", &HOSTS).is_err());

    let bad_sig = rr3_hex_encode(&[0u8; 64]);
    assert!(rr3_index_verify(bytes, &bad_sig, &pk_hex, "stable", &HOSTS).is_err());
}

#[test]
fn serial_state_guards() {
    let d1 = rr3_index_digest(b"one");
    let d2 = rr3_index_digest(b"two");
    assert_ne!(d1, d2);
    let s = rr3_index_accept(None, 5, d1).unwrap();
    assert_eq!(s.serial, 5);
    assert_eq!(rr3_index_accept(Some(&s), 5, d1).unwrap(), s);
    assert!(rr3_index_accept(Some(&s), 4, d2)
        .unwrap_err()
        .contains("回退"));
    assert!(rr3_index_accept(Some(&s), 5, d2)
        .unwrap_err()
        .contains("不同摘要"));
    let s2 = rr3_index_accept(Some(&s), 6, d2).unwrap();
    assert_eq!(s2.serial, 6);
}

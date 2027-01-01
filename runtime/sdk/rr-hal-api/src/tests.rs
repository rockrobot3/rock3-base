// SPDX-License-Identifier: Apache-2.0
//! 契约面单元测试（原 lib.rs 内联测试整体搬出）。

use crate::*;

struct DummyGpio(bool);

impl Rr3GpioOut for DummyGpio {
    fn set(&mut self, level: bool) -> Result<(), Rr3HalError> {
        self.0 = level;
        Ok(())
    }
    fn level(&self) -> Result<bool, Rr3HalError> {
        Ok(self.0)
    }
}

/// dyn 兼容校验：trait 对象必须能装箱/借用（承载层要持有异构设备集合）。
/// 同步 trait 无 `Send + Sync` 约束——单所有者语义，承载层主循环独占。
#[test]
fn hal_object_safe() {
    let mut boxed: Box<dyn Rr3GpioOut> = Box::new(DummyGpio(false));
    assert!(boxed.set(true).is_ok());
    assert!(boxed.level().unwrap());
    let _: Box<dyn Rr3AudioSource> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3AudioSink> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3Power> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3Rail> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3Link> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3PwmServo> = Box::new(Rr3UnavailableSource);
    let _: Box<dyn Rr3Display> = Box::new(Rr3UnavailableSource);
}

#[test]
fn audio_def_cfg_pcm() {
    let cfg = RR3_AUDIO_CFG_16K_MONO16;
    assert_eq!(
        (cfg.sample_rate_hz, cfg.channels, cfg.bit_depth),
        (16000, 1, 16)
    );
}

#[test]
fn hal_error_name() {
    let e = Rr3HalError::Unsupported("linux/iio");
    assert_eq!(e.to_string(), "HAL 后端不支持: linux/iio");
    let e = Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new("行程 [0, 180]"));
    assert_eq!(e.to_string(), "HAL 参数非法: 行程 [0, 180]");
}

/// 定长缓冲：容量内逐字保留；超长按 char 边界截断（多字节字符不劈半），
/// `as_str` 恒合法。
#[test]
fn err_char_boundary() {
    let t = Rr3ErrText::rr3_err_text_new("行程 [0, 180] 越域");
    assert_eq!(t.rr3_err_text_as_str(), "行程 [0, 180] 越域");
    let long = "汉".repeat(200);
    let t = Rr3ErrText::rr3_err_text_new(&long);
    // char 边界截断后字节数不必顶满容量（42×3=126 ≤ 128），只须不超且不劈字符
    assert!(t.rr3_err_text_as_str().len() <= Rr3ErrText::rr3_err_text_cap());
    assert_eq!(t.rr3_err_text_as_str().chars().count(), 42); // 42×3=126 ≤ 128
}

#[test]
fn ssid_text_trunc() {
    let t = Rr3SsidText::rr3_ssid_text_new("home-5g");
    assert_eq!(t.rr3_ssid_text_as_str(), "home-5g");
    let long = "s".repeat(40);
    let t = Rr3SsidText::rr3_ssid_text_new(&long);
    assert_eq!(
        t.rr3_ssid_text_as_str().len(),
        Rr3SsidText::rr3_ssid_text_cap()
    );
}

/// 占位后端回错（能力缺失显式回错，不静默退化）
#[test]
fn placehold_unsupport() {
    let mut p = Rr3UnavailableSource;
    assert!(matches!(
        p.set(true),
        Err(Rr3HalError::Unsupported("placeholder/gpio"))
    ));
    assert!(matches!(
        p.battery(),
        Err(Rr3HalError::Unsupported("placeholder/power"))
    ));
    assert!(matches!(
        p.rr3_read("rail5v"),
        Err(Rr3HalError::Unsupported("placeholder/rail"))
    ));
    assert!(matches!(
        p.rr3_current_ma("rail5v"),
        Err(Rr3HalError::Unsupported("placeholder/rail"))
    ));
    assert!(matches!(
        p.rr3_switch("rail5v", false),
        Err(Rr3HalError::Unsupported("placeholder/rail"))
    ));
}

/// P-15（T-6）：档位词表四态在册——`Unknown` 与三电平档在接口上可区分，
/// 档名串与板侧守护行同源（三档同 `RailTier::name`，第四态补 `unknown`）。
#[test]
fn rail_has_four_names() {
    assert_eq!(Rr3RailTier::Ok.rr3_rail_tier_name(), "ok");
    assert_eq!(Rr3RailTier::Mild.rr3_rail_tier_name(), "mild");
    assert_eq!(Rr3RailTier::Severe.rr3_rail_tier_name(), "severe");
    assert_eq!(Rr3RailTier::Unknown.rr3_rail_tier_name(), "unknown");
    // 读数形状：mv/tier/age_ms 同帧（T-6 断头清单的闭合形状——龄期与档位
    // 不可拆着给，消费者判龄判的是同一帧）
    let s = Rr3RailState {
        mv: 4400,
        tier: Rr3RailTier::Unknown,
        age_ms: 9_999,
    };
    assert_eq!(s.tier, Rr3RailTier::Unknown);
    assert_ne!(
        Rr3RailState {
            mv: 4400,
            tier: Rr3RailTier::Severe,
            age_ms: 0
        },
        s,
        "陈旧的 Severe 与新鲜的 Severe 在接口上必须可区分（age_ms 入等值面）"
    );
}

/// ⑥-c2 判据红例组（批N2 件三，全案 §6）：超龄与无基准折 Unknown、新鲜原样、
/// 边界不折、陈旧 Severe 不许冒充新鲜（T-6 立项理由——没有 Unknown 第四态，
/// 面板/brain 拿着不敢信的数据照样判定）。
#[test]
fn rail_tier_unknown() {
    // 新鲜读数原样（三电平档都不折）
    assert_eq!(
        rr3_rail_tier_fold(Rr3RailTier::Ok, Some(100), 1_000),
        Rr3RailTier::Ok
    );
    assert_eq!(
        rr3_rail_tier_fold(Rr3RailTier::Severe, Some(1_000), 1_000),
        Rr3RailTier::Severe,
        "边界 age == max_age_ms 不折（判据是严格 >，新鲜度上界闭区间内）"
    );
    // 超龄 Ok ⇒ Unknown（陈旧的 Ok 不许冒充新鲜）
    assert_eq!(
        rr3_rail_tier_fold(Rr3RailTier::Ok, Some(1_001), 1_000),
        Rr3RailTier::Unknown
    );
    // 超龄 Severe ⇒ Unknown（陈旧的 Severe 与"新鲜的 Severe"在执行面等处置，
    // 但在可信度上必须可区分——冒充新鲜即 T-6 红例）
    assert_eq!(
        rr3_rail_tier_fold(Rr3RailTier::Severe, Some(u32::MAX), 1_000),
        Rr3RailTier::Unknown
    );
    // 时基取不到基准（None）⇒ Unknown（Y-4：编造龄期不许冒充新鲜）
    assert_eq!(
        rr3_rail_tier_fold(Rr3RailTier::Ok, None, 1_000),
        Rr3RailTier::Unknown
    );
}

/// 拒动判据红例组（批N3，全案 §6 硬约束——"未标定不得自动"与 hard_stop
/// 护栏都是代码拒动）：四形态 × 三挡块事实 × 标定位的全组合关键臂。
#[test]
fn act_refuses_hardstop() {
    use Rr3ActHardStop as Hs;
    use Rr3ActMotion as Mo;
    // 点动永远放行（未标定轴的唯一合法动作面）
    for hs in [Hs::Unknown, Hs::Yes, Hs::No] {
        for cal in [false, true] {
            assert!(rr3_motion_allowed(hs, cal, Mo::Jog).is_ok());
        }
    }
    // 硬约束一：calibrated=false ⇒ Auto 一律拒（判据文案点名判据名）
    let e = rr3_motion_allowed(Hs::Yes, false, Mo::Auto).unwrap_err();
    assert!(e.to_string().contains("未标定轴不得自动"), "{e}");
    // 标定过 ⇒ Auto 放行
    assert!(rr3_motion_allowed(Hs::Yes, true, Mo::Auto).is_ok());
    // 硬约束二：hard_stop=unknown ⇒ C 自动段 / B 找挡块都拒
    let e = rr3_motion_allowed(Hs::Unknown, true, Mo::CalibOpenLoop).unwrap_err();
    assert!(e.to_string().contains("hard_stop=unknown"), "{e}");
    assert!(rr3_motion_allowed(Hs::Unknown, false, Mo::CalibStallSearch).is_err());
    // hard_stop=yes ⇒ C 自动段 / B 找挡块放行（标定动作，与 calibrated 无关）
    assert!(rr3_motion_allowed(Hs::Yes, false, Mo::CalibOpenLoop).is_ok());
    assert!(rr3_motion_allowed(Hs::Yes, false, Mo::CalibStallSearch).is_ok());
    // hard_stop=no ⇒ B 拒（无硬挡块可找）、C 自动段放行（软挡块路线不依赖该事实）
    assert!(rr3_motion_allowed(Hs::No, true, Mo::CalibStallSearch).is_err());
    assert!(rr3_motion_allowed(Hs::No, true, Mo::CalibOpenLoop).is_ok());
}

/// 档案字段词表形状 pin（批N3，§4.4 档案十五键）：键名唯一、只回显项
/// 如实标注（F-25 读者三态——settle_ms/warmup_ms 是 §4.4 点名的已知候选）。
#[test]
fn act_annotations() {
    assert_eq!(RR3_ACT_PROFILE_FIELDS.len(), 15);
    for (i, a) in RR3_ACT_PROFILE_FIELDS.iter().enumerate() {
        for b in RR3_ACT_PROFILE_FIELDS.iter().skip(i + 1) {
            assert_ne!(a.key, b.key, "档案键名重复：{}", a.key);
        }
    }
    let echo_keys: Vec<_> = RR3_ACT_PROFILE_FIELDS
        .iter()
        .filter(|f| f.reader == Rr3ActFieldReader::Echo)
        .map(|f| f.key)
        .collect();
    assert_eq!(echo_keys, ["settle_ms", "warmup_ms", "source"]);
    // 装载域键与判据输入键都属裁决侧（读者三态标注与实际读者集合一致）
    for k in [
        "schema",
        "pin",
        "lo_deg",
        "hi_deg",
        "hard_stop",
        "calibrated",
    ] {
        let f = RR3_ACT_PROFILE_FIELDS.iter().find(|f| f.key == k).unwrap();
        assert_eq!(f.reader, Rr3ActFieldReader::Adjudicate, "{k}");
    }
    // 挡块事实档名与档案取值串同源
    assert_eq!(Rr3ActHardStop::Unknown.rr3_hard_stop_name(), "unknown");
    // 规范角映射单源：pan 偏置 24、tilt 零点在中位 raw，越界 fail-closed
    let pan = Rr3ActProfile {
        center_deg: 114,
        lo_deg: 84,
        hi_deg: 144,
        ui_at_rlo: 60,
        ui_at_rhi: 120,
        slew_deg_s: 100,
        settle_ms: 200,
        hold: Rr3ActHold::Release,
        current_ceil_ma: 750,
        warmup_ms: 0,
        hard_stop: Rr3ActHardStop::Yes,
        calibrated: true,
        source: Rr3ActSource::Manual,
    };
    assert_eq!(pan.rr3_act_ui_span(), (60, 120));
    assert_eq!(pan.rr3_act_ui_center(), 90);
    assert_eq!(pan.rr3_act_ui_of_raw(84), 60);
    assert_eq!(pan.rr3_act_ui_of_raw(144), 120);
    assert_eq!(pan.rr3_act_raw_of_ui(90), Some(114));
    assert_eq!(pan.rr3_act_raw_of_ui(59), None);
    let tilt = Rr3ActProfile {
        center_deg: 115,
        lo_deg: 90,
        hi_deg: 140,
        ui_at_rlo: -25,
        ui_at_rhi: 25,
        ..pan
    };
    assert_eq!(tilt.rr3_act_ui_span(), (-25, 25));
    assert_eq!(tilt.rr3_act_ui_center(), 0);
    assert_eq!(tilt.rr3_act_ui_of_raw(115), 0);
    assert_eq!(tilt.rr3_act_ui_of_raw(90), -25);
    assert_eq!(tilt.rr3_act_raw_of_ui(-8), Some(107));
    assert_eq!(tilt.rr3_act_ui_of_raw(107), -8);
    assert_eq!(tilt.rr3_act_raw_of_ui(26), None);
    // 挡块事实档名与档案取值串同源
    assert_eq!(Rr3ActHardStop::Unknown.rr3_hard_stop_name(), "unknown");
    assert_eq!(Rr3ActHardStop::Yes.rr3_hard_stop_name(), "yes");
    assert_eq!(Rr3ActHardStop::No.rr3_hard_stop_name(), "no");
}

/// 三档案词枚举（hold / hard_stop / source）name ↔ parse 同源 round-trip：
/// 词形改动只许落各 enum 的 impl 一处，档案文本串漂移即红。
#[test]
fn act_word_name_trip() {
    for (h, w) in [(Rr3ActHold::Hold, "hold"), (Rr3ActHold::Release, "release")] {
        assert_eq!(h.rr3_act_hold_name(), w);
        assert_eq!(Rr3ActHold::rr3_act_hold_parse(w), Some(h));
    }
    assert_eq!(Rr3ActHold::rr3_act_hold_parse("auto"), None);
    for (hs, w) in [
        (Rr3ActHardStop::Unknown, "unknown"),
        (Rr3ActHardStop::Yes, "yes"),
        (Rr3ActHardStop::No, "no"),
    ] {
        assert_eq!(Rr3ActHardStop::rr3_hard_stop_parse(w), Some(hs));
    }
    assert_eq!(Rr3ActHardStop::rr3_hard_stop_parse("maybe"), None);
    for (s, w) in [
        (Rr3ActSource::Manual, "manual"),
        (Rr3ActSource::Fixture, "fixture"),
        (Rr3ActSource::OpenLoopRecover, "openloop-recover"),
        (Rr3ActSource::StallSearch, "stall-search"),
    ] {
        assert_eq!(s.rr3_act_source_name(), w);
        assert_eq!(Rr3ActSource::rr3_act_source_parse(w), Some(s));
    }
    assert_eq!(Rr3ActSource::rr3_act_source_parse("unknown"), None);
    for (m, w) in [
        (Rr3ActMotion::Jog, "jog"),
        (Rr3ActMotion::Auto, "auto"),
        (Rr3ActMotion::CalibOpenLoop, "calib-openloop"),
        (Rr3ActMotion::CalibStallSearch, "calib-stall-search"),
    ] {
        assert_eq!(m.rr3_act_motion_name(), w);
        assert_eq!(Rr3ActMotion::rr3_act_motion_parse(w), Some(m));
    }
    assert_eq!(Rr3ActMotion::rr3_act_motion_parse("walk"), None);
}

/// 位置读数来源在册（坑 11：开环回显与闭环测量在接口上可区分——来源缺席的
/// 裸角度不许冒充测量）；占位后端对执行件/载体缝回错（能力缺失显式回错）。
#[test]
fn position_act_pinned() {
    let p = Rr3Position {
        deg: 90,
        source: Rr3PositionSource::Commanded,
    };
    assert_eq!(p.source, Rr3PositionSource::Commanded);
    let _ = Rr3PositionSource::Encoder; // 预留格位（路线 D）在册不撤名
    let mut boxed: Box<dyn Rr3Actuator> = Box::new(Rr3UnavailableSource);
    assert!(matches!(
        boxed.rr3_jog(90, 800),
        Err(Rr3HalError::Unsupported("placeholder/actuator"))
    ));
    assert!(matches!(
        boxed.rr3_goto(90, 800),
        Err(Rr3HalError::Unsupported("placeholder/actuator"))
    ));
    let mut store: Box<dyn Rr3Store> = Box::new(Rr3UnavailableSource);
    assert!(matches!(
        store.rr3_store_write("calibrated", b"true"),
        Err(Rr3HalError::Unsupported("placeholder/store"))
    ));
}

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

// SPDX-License-Identifier: Apache-2.0
//! linux_ble 单测与真板 BlueZ D-Bus 集成用例（忽略测试需 Pi4 系统总线）。

use std::time::{Duration, Instant};

use super::peer::{rr3_peer_drop, RR3_BLE_PAIR_TIMEOUT};
use super::*;
use rr_hal_api::{
    rr3_ble_frame_encode, RR3_BLE_CHUNK_FIRST, RR3_BLE_CHUNK_LAST, RR3_BLE_PROTO_VER,
    RR3_BLE_REQ_SCAN, RR3_BLE_RSP_ACK,
};

#[test]
fn unreg_ignores_released_objects() {
    assert!(rr3_unreg_gone(None, "x").is_none());
    assert!(
        rr3_unreg_gone(Some("org.bluez.Error.DoesNotExist: unknown".into()), "x").is_none(),
        "BlueZ 已释放须按注销完成"
    );
    let e = rr3_unreg_gone(Some("org.freedesktop.DBus.Error.Failed".into()), "x");
    assert_eq!(e.as_deref(), Some("org.freedesktop.DBus.Error.Failed"));
}

#[test]
fn peer_drop_policy() {
    let t0 = Instant::now();
    let before = t0 + RR3_BLE_PAIR_TIMEOUT - Duration::from_millis(1);
    assert!(rr3_peer_drop(true, false, t0, t0 + Duration::from_secs(3600)).is_none());
    assert!(rr3_peer_drop(false, false, t0, before).is_none());
    assert_eq!(
        rr3_peer_drop(false, false, t0, t0 + RR3_BLE_PAIR_TIMEOUT),
        Some("配对超时")
    );
    assert_eq!(rr3_peer_drop(false, true, t0, t0), Some("配对失败锁定"));
}

fn one_chunk(seq: u16, data: &[u8]) -> Vec<u8> {
    let mut c = vec![0u8; 8];
    c[0] = RR3_BLE_PROTO_VER;
    c[1] = RR3_BLE_CHUNK_FIRST | RR3_BLE_CHUNK_LAST;
    c[2..4].copy_from_slice(&seq.to_be_bytes());
    c[4..6].copy_from_slice(&(data.len() as u16).to_be_bytes());
    c.extend_from_slice(data);
    c
}

#[test]
fn adv_flag_tracks_bluez_release() {
    let shared = Arc::new(BleShared::rr3_new("RR3-TEST", "123456"));
    assert!(!shared.rr3_adv());
    shared.rr3_adv_set(true);
    assert!(shared.rr3_adv());
    shared.rr3_adv_set(false);
    assert!(!shared.rr3_adv());
}

#[test]
fn ctrl_requires_pair_and_roundtrips() {
    let shared = BleShared::rr3_new("RR3-TEST", "123456");
    let mut raw = [0u8; 128];
    let n = rr3_ble_frame_encode(RR3_BLE_REQ_SCAN, 7, &[], &mut raw).unwrap();
    let chunk = one_chunk(7, &raw[..n]);
    assert!(shared.rr3_ctrl(&chunk).is_err(), "未配对控制写必须拒绝");
    let _ = shared.rr3_pair(b"000000");
    assert!(!shared
        .status_dirty
        .load(std::sync::atomic::Ordering::SeqCst));
    shared.rr3_pair(b"123456").unwrap();
    assert!(shared
        .status_dirty
        .load(std::sync::atomic::Ordering::SeqCst));
    shared.rr3_ctrl(&chunk).unwrap();
    let mut out = [0u8; 128];
    let got = shared.rr3_req(&mut out).unwrap().unwrap();
    assert_eq!(&out[..got], &raw[..n]);
    let rn = rr3_ble_frame_encode(RR3_BLE_RSP_ACK, 7, &[1, 0, 2, b'o', b'k'], &mut raw).unwrap();
    shared.rr3_reply_set(&raw[..rn]).unwrap();
    assert_eq!(shared.rr3_reply(), raw[..rn].to_vec());
    shared.rr3_reset();
    assert!(!shared.gate.lock().unwrap().paired, "离链复位清配对态");
    assert!(shared.rr3_ctrl(&chunk).is_err(), "复位后控制写须重新配对");
    assert!(shared.rr3_reply().is_empty(), "复位清应答槽");
    let locked = BleShared::rr3_new("RR3-TEST", "123456");
    for _ in 0..3 {
        let _ = locked.rr3_pair(b"000000");
    }
    locked.rr3_reset();
    assert_eq!(locked.rr3_status(), b"2".to_vec(), "锁定跨离链保持");
    assert!(locked.rr3_pair(b"123456").is_err(), "锁定后重启会话前仍拒");
}

#[test]
fn shape_rejects_before_bus() {
    let ble = Rr3LinuxBle::rr3_default();
    assert!(ble.rr3_ble_start("-bad", "123456").is_err());
    assert!(ble.rr3_ble_start("RR3-TEST", "12345").is_err());
    assert!(ble.rr3_ble_start("RR3-TEST", "12345x").is_err());
    ble.rr3_ble_stop().unwrap();
}

#[test]
#[ignore = "需系统总线 + BlueZ 适配器（真板运行）"]
fn bluez_gatt_register_real() {
    let ble = Rr3LinuxBle::rr3_default();
    assert_eq!(ble.rr3_bt_capability(), Rr3BleBackend::BlueZ);
    ble.rr3_ble_start("RR3-TEST", "123456").unwrap();
    let st = ble.rr3_ble_state().unwrap();
    assert!(st.active && st.advertising && !st.paired && !st.connected);
    assert_eq!(
        st.name.map(|s| s.rr3_ssid_text_as_str().to_string()),
        Some("RR3-TEST".to_string())
    );
    let sys = Connection::system().unwrap();
    let advm = Proxy::new(
        &sys,
        "org.bluez",
        ADAPTER_DEFAULT,
        "org.bluez.LEAdvertisingManager1",
    )
    .unwrap();
    let active: u8 = advm.get_property("ActiveInstances").unwrap();
    assert!(active >= 1, "BlueZ ActiveInstances={active}");

    let dest = ble
        .sess
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .conn
        .unique_name()
        .unwrap()
        .to_string();
    let pair = Proxy::new(
        &sys,
        dest.as_str(),
        PAIR_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let status = Proxy::new(
        &sys,
        dest.as_str(),
        STATUS_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let sn: Result<(), zbus::Error> = status.call("StartNotify", &());
    assert!(sn.is_ok(), "状态特征 StartNotify 须通过: {sn:?}");
    let sa: bool = status.get_property("NotifyAcquired").unwrap();
    assert!(sa, "状态特征通知开启后 NotifyAcquired=true");
    let s_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(dest.as_str())
        .unwrap()
        .interface("org.freedesktop.DBus.Properties")
        .unwrap()
        .member("PropertiesChanged")
        .unwrap()
        .path(STATUS_PATH)
        .unwrap()
        .build();
    let mut s_signals =
        zbus::blocking::MessageIterator::for_match_rule(s_rule, &sys, Some(8)).unwrap();
    let wrong: Result<(), zbus::Error> = pair.call(
        "WriteValue",
        &(b"000000".to_vec(), HashMap::<String, OwnedValue>::new()),
    );
    assert!(wrong.is_err(), "错误配对码必须拒绝");
    let right: Result<(), zbus::Error> = pair.call(
        "WriteValue",
        &(b"123456".to_vec(), HashMap::<String, OwnedValue>::new()),
    );
    assert!(right.is_ok(), "正确配对码须通过: {right:?}");
    assert!(ble.rr3_ble_poll_req(&mut [0u8; 128]).unwrap().is_none());
    let s_sig = s_signals.next().expect("配对后应收到状态变更通知").unwrap();
    let (s_iface, s_changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) =
        s_sig.body().deserialize().unwrap();
    assert_eq!(s_iface, "org.bluez.GattCharacteristic1");
    assert!(s_changed.contains_key("Value"), "状态通知须含 Value");
    let ss: Result<(), zbus::Error> = status.call("StopNotify", &());
    assert!(ss.is_ok(), "状态特征 StopNotify 须通过: {ss:?}");
    let again: Result<(), zbus::Error> = pair.call(
        "WriteValue",
        &(b"123456".to_vec(), HashMap::<String, OwnedValue>::new()),
    );
    assert!(again.is_err(), "配对码一次性");
    let val: Vec<u8> = status
        .call("ReadValue", &(HashMap::<String, OwnedValue>::new(),))
        .unwrap();
    assert_eq!(val, b"1".to_vec(), "配对成功后状态特征读回 1");
    assert!(ble.rr3_ble_state().unwrap().paired);

    let mut raw = [0u8; 128];
    let n = rr3_ble_frame_encode(RR3_BLE_REQ_SCAN, 7, &[], &mut raw).unwrap();
    let ctrl = Proxy::new(
        &sys,
        dest.as_str(),
        CTRL_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let wrote: Result<(), zbus::Error> = ctrl.call(
        "WriteValue",
        &(
            one_chunk(7, &raw[..n]),
            HashMap::<String, OwnedValue>::new(),
        ),
    );
    assert!(wrote.is_ok(), "控制分片写入须通过: {wrote:?}");
    let mut req = [0u8; 128];
    let got = ble.rr3_ble_poll_req(&mut req).unwrap().unwrap();
    assert_eq!(&req[..got], &raw[..n], "请求整帧往返一致");
    let rn = rr3_ble_frame_encode(RR3_BLE_RSP_ACK, 7, &[1, 0, 2, b'o', b'k'], &mut raw).unwrap();
    ble.rr3_ble_post_reply(&raw[..rn]).unwrap();
    let reply = Proxy::new(
        &sys,
        dest.as_str(),
        REPLY_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let back: Vec<u8> = reply
        .call("ReadValue", &(HashMap::<String, OwnedValue>::new(),))
        .unwrap();
    assert_eq!(back, raw[..rn].to_vec(), "应答特征整帧读返回");

    let started: Result<(), zbus::Error> = reply.call("StartNotify", &());
    assert!(started.is_ok(), "StartNotify 须通过: {started:?}");
    let acquired: bool = reply.get_property("NotifyAcquired").unwrap();
    assert!(acquired, "StartNotify 后 NotifyAcquired=true");
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(dest.as_str())
        .unwrap()
        .interface("org.freedesktop.DBus.Properties")
        .unwrap()
        .member("PropertiesChanged")
        .unwrap()
        .path(REPLY_PATH)
        .unwrap()
        .build();
    let mut signals = zbus::blocking::MessageIterator::for_match_rule(rule, &sys, Some(8)).unwrap();
    let rn2 = rr3_ble_frame_encode(RR3_BLE_RSP_ACK, 8, &[1, 0, 2, b'o', b'k'], &mut raw).unwrap();
    ble.rr3_ble_post_reply(&raw[..rn2]).unwrap();
    let sig = signals.next().expect("应收到 PropertiesChanged").unwrap();
    let (iface, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) =
        sig.body().deserialize().unwrap();
    assert_eq!(iface, "org.bluez.GattCharacteristic1");
    assert!(
        changed.contains_key("Value"),
        "PropertiesChanged 须含 Value"
    );
    let stopped: Result<(), zbus::Error> = reply.call("StopNotify", &());
    assert!(stopped.is_ok(), "StopNotify 须通过: {stopped:?}");
    let fresh = Proxy::new(
        &sys,
        dest.as_str(),
        REPLY_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let acquired2: bool = fresh.get_property("NotifyAcquired").unwrap();
    assert!(!acquired2, "StopNotify 后 NotifyAcquired=false");

    ble.rr3_ble_stop().unwrap();
    assert!(!ble.rr3_ble_state().unwrap().active);
}

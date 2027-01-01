// SPDX-License-Identifier: Apache-2.0
//! linux_ble 单测与真板 BlueZ D-Bus 集成用例（忽略测试需 Pi4 系统总线）。

use super::*;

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
    assert!(st.active && st.advertising && !st.paired);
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
    let again: Result<(), zbus::Error> = pair.call(
        "WriteValue",
        &(b"123456".to_vec(), HashMap::<String, OwnedValue>::new()),
    );
    assert!(again.is_err(), "配对码一次性");
    let status = Proxy::new(
        &sys,
        dest.as_str(),
        STATUS_PATH,
        "org.bluez.GattCharacteristic1",
    )
    .unwrap();
    let val: Vec<u8> = status
        .call("ReadValue", &(HashMap::<String, OwnedValue>::new(),))
        .unwrap();
    assert_eq!(val, b"1".to_vec(), "配对成功后状态特征读回 1");
    assert!(ble.rr3_ble_state().unwrap().paired);

    ble.rr3_ble_stop().unwrap();
    assert!(!ble.rr3_ble_state().unwrap().active);
}

// SPDX-License-Identifier: Apache-2.0
//! Linux BlueZ BLE GATT 配网外设（U5/U14）：经系统 D-Bus 注册 GATT 应用与
//! LE 广播（BlueZ 5.82 实测），暴露配网服务、配对码特征与状态特征；配对码
//! 一次性、错 3 次锁死，口令/配对码不进日志。后端不可用/注册失败显式回错。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use zbus::blocking::{connection, Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue};
use zbus::{fdo, interface};

use crate::{Rr3BleBackend, Rr3BleState, Rr3ErrText, Rr3HalError, Rr3LinkState, Rr3SsidText};

use rr_hal_api::{RR3_BLE_PAIR_UUID, RR3_BLE_STATUS_UUID, RR3_BLE_SVC_UUID};

const APP_PATH: &str = "/org/rockrobot3/ble/app";
const SVC_PATH: &str = "/org/rockrobot3/ble/app/service0";
const PAIR_PATH: &str = "/org/rockrobot3/ble/app/service0/pair";
const STATUS_PATH: &str = "/org/rockrobot3/ble/app/service0/status";
const ADV_PATH: &str = "/org/rockrobot3/ble/adv0";
const ADAPTER_DEFAULT: &str = "/org/bluez/hci0";
const PAIR_MAX_FAILS: u8 = 3;

fn rr3_ble_err(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

struct PairGate {
    attempts: u8,
    paired: bool,
    locked: bool,
}

impl PairGate {
    fn rr3_new() -> Self {
        Self {
            attempts: 0,
            paired: false,
            locked: false,
        }
    }

    fn rr3_try(&mut self, expected: &str, got: &str) -> bool {
        if self.paired || self.locked {
            return false;
        }
        if got == expected {
            self.paired = true;
            return true;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.locked = self.attempts >= PAIR_MAX_FAILS;
        false
    }

    fn rr3_status(&self) -> Vec<u8> {
        let b = if self.locked {
            b'2'
        } else if self.paired {
            b'1'
        } else {
            b'0'
        };
        vec![b]
    }
}

struct BleShared {
    name: String,
    expected: String,
    gate: Mutex<PairGate>,
}

impl BleShared {
    fn rr3_new(name: &str, pin: &str) -> Self {
        Self {
            name: name.to_string(),
            expected: pin.to_string(),
            gate: Mutex::new(PairGate::rr3_new()),
        }
    }

    fn rr3_status(&self) -> Vec<u8> {
        self.gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_status()
    }

    fn rr3_pair(&self, raw: &[u8]) -> Result<(), &'static str> {
        let got = std::str::from_utf8(raw).map_err(|_| "BLE 配对码非 UTF-8")?;
        crate::ble_cred::rr3_ble_pin_check(got).map_err(|_| "BLE 配对码形制非法")?;
        let mut g = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        if g.rr3_try(&self.expected, got) {
            Ok(())
        } else {
            Err("BLE 配对码拒绝")
        }
    }
}

#[derive(Clone)]
struct PairChar {
    shared: Arc<BleShared>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl PairChar {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        RR3_BLE_PAIR_UUID.to_string()
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(SVC_PATH)
    }

    #[zbus(property, name = "Value")]
    fn value(&self) -> Vec<u8> {
        Vec::new()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        vec!["write".to_string()]
    }

    fn write_value(
        &self,
        value: Vec<u8>,
        _options: HashMap<String, OwnedValue>,
    ) -> fdo::Result<()> {
        self.shared
            .rr3_pair(&value)
            .map_err(|m| fdo::Error::Failed(m.to_string()))
    }
}

#[derive(Clone)]
struct StatusChar {
    shared: Arc<BleShared>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl StatusChar {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        RR3_BLE_STATUS_UUID.to_string()
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(SVC_PATH)
    }

    #[zbus(property, name = "Value")]
    fn value(&self) -> Vec<u8> {
        self.shared.rr3_status()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        vec!["read".to_string()]
    }

    fn read_value(&self, _options: HashMap<String, OwnedValue>) -> fdo::Result<Vec<u8>> {
        Ok(self.shared.rr3_status())
    }
}

struct GattSvc;

#[interface(name = "org.bluez.GattService1")]
impl GattSvc {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        RR3_BLE_SVC_UUID.to_string()
    }

    #[zbus(property, name = "Primary")]
    fn primary(&self) -> bool {
        true
    }

    #[zbus(property, name = "Characteristics")]
    fn characteristics(&self) -> Vec<ObjectPath<'static>> {
        vec![
            ObjectPath::from_static_str_unchecked(PAIR_PATH),
            ObjectPath::from_static_str_unchecked(STATUS_PATH),
        ]
    }
}

struct BleAdv {
    name: String,
}

#[interface(name = "org.bluez.LEAdvertisement1")]
impl BleAdv {
    #[zbus(property, name = "Type")]
    fn adv_type(&self) -> String {
        "peripheral".to_string()
    }

    #[zbus(property, name = "LocalName")]
    fn local_name(&self) -> String {
        self.name.clone()
    }

    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<String> {
        vec![RR3_BLE_SVC_UUID.to_string()]
    }

    fn release(&self) {}
}

struct BleSession {
    conn: Connection,
    shared: Arc<BleShared>,
}

/// Linux BlueZ BLE GATT 外设后端（`ble_start/stop/state` 全部走系统总线真件）。
pub struct Rr3LinuxBle {
    adapter: String,
    sess: Mutex<Option<BleSession>>,
}

impl Rr3LinuxBle {
    pub fn rr3_new(adapter: impl Into<String>) -> Self {
        Self {
            adapter: adapter.into(),
            sess: Mutex::new(None),
        }
    }

    pub fn rr3_default() -> Self {
        Self::rr3_new(ADAPTER_DEFAULT)
    }

    fn rr3_serve(shared: Arc<BleShared>, name: &str) -> zbus::Result<Connection> {
        connection::Builder::system()?
            .serve_at(APP_PATH, zbus::fdo::ObjectManager)?
            .serve_at(SVC_PATH, GattSvc)?
            .serve_at(
                PAIR_PATH,
                PairChar {
                    shared: shared.clone(),
                },
            )?
            .serve_at(STATUS_PATH, StatusChar { shared })?
            .serve_at(
                ADV_PATH,
                BleAdv {
                    name: name.to_string(),
                },
            )?
            .build()
    }

    /// 适配器在位 + 具备 GattManager1/LEAdvertisingManager1 才判 BlueZ 能力。
    pub(crate) fn rr3_bt_capability(&self) -> Rr3BleBackend {
        match self.rr3_bluez_probe() {
            Ok(()) => Rr3BleBackend::BlueZ,
            Err(_) => Rr3BleBackend::Unsupported,
        }
    }

    fn rr3_bluez_probe(&self) -> zbus::Result<()> {
        let conn = Connection::system()?;
        let prop = Proxy::new(
            &conn,
            "org.bluez",
            self.adapter.as_str(),
            "org.bluez.Adapter1",
        )?;
        let _addr: String = prop.get_property("Address")?;
        let intro = Proxy::new(
            &conn,
            "org.bluez",
            self.adapter.as_str(),
            "org.freedesktop.DBus.Introspectable",
        )?;
        let xml: String = intro.call("Introspect", &())?;
        if xml.contains("org.bluez.GattManager1") && xml.contains("org.bluez.LEAdvertisingManager1")
        {
            Ok(())
        } else {
            Err(zbus::Error::Failure(
                "BlueZ 适配器缺 GATT/广播管理接口".into(),
            ))
        }
    }

    fn rr3_register(conn: &Connection, adapter: &str) -> zbus::Result<()> {
        let app = ObjectPath::try_from(APP_PATH)?;
        let adv = ObjectPath::try_from(ADV_PATH)?;
        let gatt = Proxy::new(conn, "org.bluez", adapter, "org.bluez.GattManager1")?;
        gatt.call::<_, _, ()>(
            "RegisterApplication",
            &(app.clone(), HashMap::<String, OwnedValue>::new()),
        )?;
        let advm = Proxy::new(
            conn,
            "org.bluez",
            adapter,
            "org.bluez.LEAdvertisingManager1",
        )?;
        let res = advm.call::<_, _, ()>(
            "RegisterAdvertisement",
            &(adv, HashMap::<String, OwnedValue>::new()),
        );
        if res.is_err() {
            let _ = gatt.call::<_, _, ()>("UnregisterApplication", &(app,));
        }
        res
    }

    fn rr3_unreg(
        conn: &Connection,
        adapter: &str,
        iface: &str,
        method: &str,
        path: &str,
    ) -> Option<String> {
        let res = ObjectPath::try_from(path)
            .map_err(|e| e.to_string())
            .and_then(|p| {
                Proxy::new(conn, "org.bluez", adapter, iface)
                    .and_then(|pr| pr.call::<_, _, ()>(method, &(p,)))
                    .map_err(|e| e.to_string())
            });
        res.err()
    }

    pub fn rr3_ble_start(&self, name: &str, pin: &str) -> Result<(), Rr3HalError> {
        crate::ble_cred::rr3_ble_name_check(name)?;
        crate::ble_cred::rr3_ble_pin_check(pin)?;
        let mut guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            return Err(Rr3HalError::Busy);
        }
        let shared = Arc::new(BleShared::rr3_new(name, pin));
        let conn = Self::rr3_serve(shared.clone(), name)
            .map_err(|e| rr3_ble_err(&format!("BLE GATT 服务连接失败: {e}")))?;
        Self::rr3_register(&conn, &self.adapter)
            .map_err(|e| rr3_ble_err(&format!("BLE GATT 注册失败: {e}")))?;
        *guard = Some(BleSession { conn, shared });
        Ok(())
    }

    pub fn rr3_ble_stop(&self) -> Result<(), Rr3HalError> {
        let mut guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sess) = guard.take() else {
            return Ok(());
        };
        let e1 = Self::rr3_unreg(
            &sess.conn,
            &self.adapter,
            "org.bluez.LEAdvertisingManager1",
            "UnregisterAdvertisement",
            ADV_PATH,
        );
        let e2 = Self::rr3_unreg(
            &sess.conn,
            &self.adapter,
            "org.bluez.GattManager1",
            "UnregisterApplication",
            APP_PATH,
        );
        if let Some(e) = e1.or(e2) {
            return Err(rr3_ble_err(&format!("注销 BLE GATT 失败: {e}")));
        }
        Ok(())
    }

    pub fn rr3_ble_state(&self) -> Result<Rr3BleState, Rr3HalError> {
        let guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.as_ref() {
            let paired = s
                .shared
                .gate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .paired;
            let name = Rr3SsidText::rr3_ssid_text_new(&s.shared.name);
            return Ok(Rr3BleState::rr3_ble_state_new(
                true,
                true,
                paired,
                Some(name),
                Rr3BleBackend::BlueZ,
            ));
        }
        if self.rr3_bt_capability() == Rr3BleBackend::Unsupported {
            return Err(Rr3HalError::Unsupported("ble-gatt"));
        }
        Ok(Rr3BleState::rr3_ble_state_new(
            false,
            false,
            false,
            None,
            Rr3BleBackend::BlueZ,
        ))
    }
}

impl crate::Rr3Link for Rr3LinuxBle {
    fn state(&self) -> Result<Rr3LinkState, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-standalone-link"))
    }

    fn scan(&self) -> Result<crate::Rr3WifiScan, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-standalone-link"))
    }

    fn bt_capability(&self) -> Rr3BleBackend {
        self.rr3_bt_capability()
    }

    fn ble_start(&self, name: &str, pin: &str) -> Result<(), Rr3HalError> {
        self.rr3_ble_start(name, pin)
    }

    fn ble_stop(&self) -> Result<(), Rr3HalError> {
        self.rr3_ble_stop()
    }

    fn ble_state(&self) -> Result<Rr3BleState, Rr3HalError> {
        self.rr3_ble_state()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_gate_locks_after_three_fails() {
        let mut g = PairGate::rr3_new();
        assert_eq!(g.rr3_status(), b"0".to_vec());
        assert!(!g.rr3_try("123456", "000000"));
        assert!(!g.rr3_try("123456", "000001"));
        assert_eq!(g.rr3_status(), b"0".to_vec());
        assert!(!g.rr3_try("123456", "000002"));
        assert_eq!(g.rr3_status(), b"2".to_vec());
        assert!(!g.rr3_try("123456", "123456"), "锁定后正确码也拒");
    }

    #[test]
    fn pair_gate_one_time() {
        let mut g = PairGate::rr3_new();
        assert!(g.rr3_try("123456", "123456"));
        assert_eq!(g.rr3_status(), b"1".to_vec());
        assert!(!g.rr3_try("123456", "123456"), "已配对不可二次使用");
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
}

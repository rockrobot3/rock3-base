// SPDX-License-Identifier: Apache-2.0
//! BLE GATT 配网服务 D-Bus 对象面：GattService/Characteristic 与 LE 广播对象，
//! 由 BlueZ 经 system bus 反射调用；配对门一次性、错三次锁定。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use zbus::blocking::connection;
use zbus::zvariant::{ObjectPath, OwnedValue};
use zbus::{fdo, interface};

use rr_hal_api::{RR3_BLE_PAIR_UUID, RR3_BLE_STATUS_UUID, RR3_BLE_SVC_UUID};

use super::{ADV_PATH, APP_PATH, PAIR_PATH, STATUS_PATH, SVC_PATH};

const PAIR_MAX_FAILS: u8 = 3;

pub(super) struct PairGate {
    attempts: u8,
    pub(super) paired: bool,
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
        if rr3_pin_eq(expected, got) {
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

/// 定长配对码比较（无短路，避免按匹配前缀泄漏时序）。
fn rr3_pin_eq(a: &str, b: &str) -> bool {
    let mut diff = a.len() ^ b.len();
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

pub(super) struct BleShared {
    pub(super) name: String,
    expected: String,
    pub(super) gate: Mutex<PairGate>,
    adv: AtomicBool,
}

impl BleShared {
    pub(super) fn rr3_new(name: &str, pin: &str) -> Self {
        Self {
            name: name.to_string(),
            expected: pin.to_string(),
            gate: Mutex::new(PairGate::rr3_new()),
            adv: AtomicBool::new(false),
        }
    }

    pub(super) fn rr3_adv_set(&self, on: bool) {
        self.adv.store(on, Ordering::SeqCst);
    }

    pub(super) fn rr3_adv(&self) -> bool {
        self.adv.load(Ordering::SeqCst)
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
        let ok = g.rr3_try(&self.expected, got);
        let locked = g.locked;
        drop(g);
        if ok {
            eprintln!("[ble] 配对成功：一次性配对码已作废");
            Ok(())
        } else {
            if locked {
                eprintln!("[ble] 配对失败达 {PAIR_MAX_FAILS} 次，已锁定（需重启/重新广播）");
            }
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
    shared: Arc<BleShared>,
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

    fn release(&self) {
        self.shared.rr3_adv_set(false);
        eprintln!("[ble] BlueZ 已释放 LE 广播（advertising=false）");
    }
}

pub(super) fn rr3_build(
    shared: Arc<BleShared>,
    name: &str,
) -> zbus::Result<zbus::blocking::Connection> {
    connection::Builder::system()?
        .serve_at(APP_PATH, zbus::fdo::ObjectManager)?
        .serve_at(SVC_PATH, GattSvc)?
        .serve_at(
            PAIR_PATH,
            PairChar {
                shared: shared.clone(),
            },
        )?
        .serve_at(
            STATUS_PATH,
            StatusChar {
                shared: shared.clone(),
            },
        )?
        .serve_at(
            ADV_PATH,
            BleAdv {
                name: name.to_string(),
                shared: shared.clone(),
            },
        )?
        .build()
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
}

// SPDX-License-Identifier: Apache-2.0
//! Linux BlueZ BLE GATT 配网外设（U5/U14）：经系统 D-Bus 注册 GATT 应用与
//! LE 广播（BlueZ 5.82 实测），暴露配网服务、配对码特征与状态特征；配对码
//! 一次性、错 3 次锁死，口令/配对码不进日志。后端不可用/注册失败显式回错。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue};

use crate::{Rr3BleBackend, Rr3BleState, Rr3ErrText, Rr3HalError, Rr3LinkState, Rr3SsidText};

mod chars;
mod ctl;
mod gatt;
use chars::rr3_build;
use gatt::BleShared;
#[cfg(test)]
mod tests;

pub(super) const APP_PATH: &str = "/org/rockrobot3/ble/app";
pub(super) const SVC_PATH: &str = "/org/rockrobot3/ble/app/service0";
pub(super) const PAIR_PATH: &str = "/org/rockrobot3/ble/app/service0/pair";
pub(super) const STATUS_PATH: &str = "/org/rockrobot3/ble/app/service0/status";
pub(super) const CTRL_PATH: &str = "/org/rockrobot3/ble/app/service0/ctrl";
pub(super) const REPLY_PATH: &str = "/org/rockrobot3/ble/app/service0/reply";
pub(super) const ADV_PATH: &str = "/org/rockrobot3/ble/adv0";
pub(super) const ADAPTER_DEFAULT: &str = "/org/bluez/hci0";

fn rr3_ble_err(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

struct BleConnCache {
    at: Option<Instant>,
    connected: bool,
    adv_retry: Option<Instant>,
    adv_err: bool,
}

struct BleSession {
    conn: Connection,
    shared: Arc<BleShared>,
    cache: Mutex<BleConnCache>,
}

impl BleSession {
    fn rr3_conn_refresh(&self, adapter: &str) -> bool {
        let now = Instant::now();
        let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let due =
            c.at.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500));
        if due {
            c.at = Some(now);
            if let Some(conn) = rr3_conn_query(&self.conn, adapter) {
                self.rr3_conn_edge(&mut c, conn);
            }
        }
        if !c.connected && !self.shared.rr3_adv() {
            let retry = c.adv_retry.is_none_or(|t| now >= t);
            if retry {
                self.rr3_adv_once(adapter, &mut c, now);
            }
        }
        c.connected
    }

    fn rr3_conn_edge(&self, c: &mut BleConnCache, conn: bool) {
        if c.connected && !conn {
            self.shared.rr3_reset();
            c.adv_retry = None;
            eprintln!("[ble] 中心断开：配对门/控制队列/通知旗标已复位");
        }
        if !c.connected && conn {
            eprintln!("[ble] 中心已连接");
        }
        c.connected = conn;
    }

    fn rr3_adv_once(&self, adapter: &str, c: &mut BleConnCache, now: Instant) {
        let res = rr3_adv_register(&self.conn, adapter);
        if let Err(e) = res {
            let s = e.to_string();
            if !s.contains("AlreadyExists") {
                if !c.adv_err {
                    eprintln!("[ble] LE 广播恢复失败（2s 后重试）: {s}");
                    c.adv_err = true;
                }
                c.adv_retry = Some(now + Duration::from_secs(2));
                return;
            }
            eprintln!("[ble] LE 广播仍由 BlueZ 在册，已同步标志");
        } else {
            eprintln!("[ble] LE 广播已恢复");
        }
        self.shared.rr3_adv_set(true);
        c.adv_err = false;
        c.adv_retry = Some(now + Duration::from_secs(2));
    }
}

fn rr3_conn_query(conn: &Connection, adapter: &str) -> Option<bool> {
    let om = Proxy::new(conn, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager").ok()?;
    let objs: HashMap<
        zbus::zvariant::OwnedObjectPath,
        HashMap<String, HashMap<String, OwnedValue>>,
    > = om.call("GetManagedObjects", &()).ok()?;
    let prefix = format!("{adapter}/dev_");
    for (p, mut ifaces) in objs {
        if !p.as_str().starts_with(&prefix) {
            continue;
        }
        let Some(mut pr) = ifaces.remove("org.bluez.Device1") else {
            continue;
        };
        if pr
            .remove("Connected")
            .is_some_and(|v| bool::try_from(v).unwrap_or(false))
        {
            return Some(true);
        }
    }
    Some(false)
}

fn rr3_adv_register(conn: &Connection, adapter: &str) -> zbus::Result<()> {
    let adv = ObjectPath::try_from(ADV_PATH)?;
    let advm = Proxy::new(
        conn,
        "org.bluez",
        adapter,
        "org.bluez.LEAdvertisingManager1",
    )?;
    advm.call(
        "RegisterAdvertisement",
        &(adv, HashMap::<String, OwnedValue>::new()),
    )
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

    /// 适配器在位 + 具备 GattManager1/LEAdvertisingManager1 才判 BlueZ 能力。
    pub(crate) fn rr3_bt_capability(&self) -> Rr3BleBackend {
        if self.rr3_bluez_probe().is_ok() {
            Rr3BleBackend::BlueZ
        } else {
            Rr3BleBackend::Unsupported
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
        if ["org.bluez.GattManager1", "org.bluez.LEAdvertisingManager1"]
            .iter()
            .all(|iface| xml.contains(iface))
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
        let gatt = Proxy::new(conn, "org.bluez", adapter, "org.bluez.GattManager1")?;
        gatt.call::<_, _, ()>(
            "RegisterApplication",
            &(app.clone(), HashMap::<String, OwnedValue>::new()),
        )?;
        let res = rr3_adv_register(conn, adapter);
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
        let conn = rr3_build(shared.clone(), name)
            .map_err(|e| rr3_ble_err(&format!("BLE GATT 服务连接失败: {e}")))?;
        shared.rr3_conn_set(conn.clone());
        Self::rr3_register(&conn, &self.adapter)
            .map_err(|e| rr3_ble_err(&format!("BLE GATT 注册失败: {e}")))?;
        shared.rr3_adv_set(true);
        *guard = Some(BleSession {
            conn,
            shared,
            cache: Mutex::new(BleConnCache {
                at: None,
                connected: false,
                adv_retry: None,
                adv_err: false,
            }),
        });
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
            let connected = s.rr3_conn_refresh(&self.adapter);
            let name = Rr3SsidText::rr3_ssid_text_new(&s.shared.name);
            let paired = s
                .shared
                .gate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .paired;
            return Ok(Rr3BleState::rr3_ble_state_new(
                true,
                s.shared.rr3_adv(),
                paired,
                connected,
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
            false,
            None,
            Rr3BleBackend::BlueZ,
        ))
    }

    pub fn rr3_ble_poll_req(&self, out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        let guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sess) = guard.as_ref() else {
            return Ok(None);
        };
        let res = sess.shared.rr3_req(out);
        let conn = sess.shared.rr3_status_take();
        drop(guard);
        if let Some(conn) = conn {
            if let Err(e) = chars::rr3_status_emit(&conn) {
                eprintln!("[ble] 状态通知发射失败（状态特征仍可读）: {e}");
            }
        }
        res
    }

    pub fn rr3_ble_post_reply(&self, frame: &[u8]) -> Result<(), Rr3HalError> {
        let guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sess) = guard.as_ref() else {
            return Err(rr3_ble_err("BLE 会话未启动（应答无归属）"));
        };
        sess.shared.rr3_reply_set(frame)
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

    fn ble_poll_req(&self, out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        self.rr3_ble_poll_req(out)
    }

    fn ble_post_reply(&self, frame: &[u8]) -> Result<(), Rr3HalError> {
        self.rr3_ble_post_reply(frame)
    }
}

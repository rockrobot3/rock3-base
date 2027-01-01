// SPDX-License-Identifier: Apache-2.0
//! Linux BlueZ BLE GATT 配网外设（U5/U14）：经系统 D-Bus 注册 GATT 应用与
//! LE 广播（BlueZ 5.82 实测），暴露配网服务、配对码特征与状态特征；配对码
//! 一次性、错 3 次锁死，口令/配对码不进日志。后端不可用/注册失败显式回错。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue};

use crate::{Rr3BleBackend, Rr3BleState, Rr3ErrText, Rr3HalError, Rr3LinkState, Rr3SsidText};

mod chars;
mod ctl;
mod gatt;
mod peer;
use chars::rr3_build;
use gatt::BleShared;
use peer::{BleConnCache, BleSession};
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

/// 注销时 BlueZ 已释放对象（DoesNotExist）按幂等成功处理并留痕，避免中心
/// 连接触发广播释放后的正常停链被误判成致命失败；其余错误原样上抛。
fn rr3_unreg_gone(e: Option<String>, what: &str) -> Option<String> {
    let why = e?;
    if why.contains("DoesNotExist") {
        eprintln!("[ble] {what} 已不在册（BlueZ 已释放），按注销完成处理");
        return None;
    }
    Some(why)
}

pub(super) fn rr3_adv_register(conn: &Connection, adapter: &str) -> zbus::Result<()> {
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
    cap: Mutex<Option<Rr3BleBackend>>,
}

impl Rr3LinuxBle {
    pub fn rr3_new(adapter: impl Into<String>) -> Self {
        Self {
            adapter: adapter.into(),
            sess: Mutex::new(None),
            cap: Mutex::new(None),
        }
    }

    pub fn rr3_default() -> Self {
        Self::rr3_new(ADAPTER_DEFAULT)
    }

    /// 适配器在位 + 具备 GattManager1/LEAdvertisingManager1 才判 BlueZ 能力。
    /// 探测结果进程内缓存：无会话时 `ble_state` 每拍调用，重复 D-Bus 连接 +
    /// Introspect 会制造持续总线/CPU 开销；能力由 boot 首次探测落定。
    pub(crate) fn rr3_bt_capability(&self) -> Rr3BleBackend {
        let mut cap = self.cap.lock().unwrap_or_else(|p| p.into_inner());
        *cap.get_or_insert_with(|| {
            if self.rr3_bluez_probe().is_ok() {
                Rr3BleBackend::BlueZ
            } else {
                Rr3BleBackend::Unsupported
            }
        })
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
        if let Some(uniq) = conn.unique_name() {
            eprintln!(
                "BLE GATT 对象已接线: bus={uniq} adapter={} app={APP_PATH}",
                self.adapter
            );
        }
        shared.rr3_conn_set(conn.clone());
        Self::rr3_register(&conn, &self.adapter)
            .map_err(|e| rr3_ble_err(&format!("BLE GATT 注册失败: {e}")))?;
        shared.rr3_adv_set(true);
        *guard = Some(BleSession {
            conn,
            shared,
            cache: Mutex::new(BleConnCache::rr3_new()),
        });
        Ok(())
    }

    pub fn rr3_ble_stop(&self) -> Result<(), Rr3HalError> {
        let mut guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sess) = guard.take() else {
            return Ok(());
        };
        sess.rr3_drop_peer();
        let e1 = rr3_unreg_gone(
            Self::rr3_unreg(
                &sess.conn,
                &self.adapter,
                "org.bluez.LEAdvertisingManager1",
                "UnregisterAdvertisement",
                ADV_PATH,
            ),
            "LE 广播对象",
        );
        let e2 = rr3_unreg_gone(
            Self::rr3_unreg(
                &sess.conn,
                &self.adapter,
                "org.bluez.GattManager1",
                "UnregisterApplication",
                APP_PATH,
            ),
            "GATT 应用",
        );
        let errs: Vec<String> = [e1, e2].into_iter().flatten().collect();
        if !errs.is_empty() {
            return Err(rr3_ble_err(&format!(
                "注销 BLE GATT 失败: {}",
                errs.join("; ")
            )));
        }
        Ok(())
    }

    pub fn rr3_ble_state(&self) -> Result<Rr3BleState, Rr3HalError> {
        let guard = self.sess.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.as_ref() {
            let connected = s.rr3_conn_refresh(&self.adapter);
            let name = Rr3SsidText::rr3_ssid_text_new(&s.shared.name);
            let (paired, locked) = s.shared.rr3_gate_flags();
            return Ok(Rr3BleState::rr3_ble_state_new(
                true,
                s.shared.rr3_adv(),
                paired,
                connected,
                locked,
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

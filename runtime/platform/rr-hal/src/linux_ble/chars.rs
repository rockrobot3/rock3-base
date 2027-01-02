// SPDX-License-Identifier: Apache-2.0
//! BLE GATT 配网服务 D-Bus 对象面：服务/特征/LE 广播对象与对象树装配。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use zbus::blocking::connection;
use zbus::zvariant::{ObjectPath, OwnedValue};
use zbus::{fdo, interface};

use rr_hal_api::{
    RR3_BLE_CTRL_UUID, RR3_BLE_PAIR_UUID, RR3_BLE_REPLY_UUID, RR3_BLE_STATUS_UUID, RR3_BLE_SVC_UUID,
};

use super::gatt::BleShared;
use super::{ADV_PATH, APP_PATH, CTRL_PATH, PAIR_PATH, REPLY_PATH, STATUS_PATH, SVC_PATH};

fn rr3_svc() -> ObjectPath<'static> {
    ObjectPath::from_static_str_unchecked(SVC_PATH)
}

fn rr3_flag(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

fn rr3_rd_notify() -> Vec<String> {
    vec!["read".to_string(), "notify".to_string()]
}

fn rr3_empty() -> Vec<u8> {
    Vec::new()
}

#[derive(Clone, Copy)]
enum Rr3WriteKind {
    Pair,
    Ctrl,
}

#[derive(Clone)]
struct WriteChar {
    shared: Arc<BleShared>,
    uuid: &'static str,
    kind: Rr3WriteKind,
}

impl WriteChar {
    fn rr3_new(shared: Arc<BleShared>, uuid: &'static str, kind: Rr3WriteKind) -> Self {
        Self { shared, uuid, kind }
    }
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl WriteChar {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        self.uuid.to_string()
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> ObjectPath<'static> {
        rr3_svc()
    }

    #[zbus(property, name = "Value")]
    fn value(&self) -> Vec<u8> {
        rr3_empty()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        rr3_flag("write")
    }

    fn write_value(
        &self,
        value: Vec<u8>,
        _options: HashMap<String, OwnedValue>,
    ) -> fdo::Result<()> {
        let res = match self.kind {
            Rr3WriteKind::Pair => self.shared.rr3_pair(&value).map_err(str::to_string),
            Rr3WriteKind::Ctrl => self.shared.rr3_ctrl(&value).map_err(|e| e.to_string()),
        };
        res.map_err(fdo::Error::Failed)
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
        rr3_svc()
    }

    #[zbus(property, name = "Value")]
    fn value(&self) -> Vec<u8> {
        self.shared.rr3_status()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        rr3_rd_notify()
    }

    #[zbus(property, name = "NotifyAcquired")]
    fn notify_acquired(&self) -> bool {
        self.shared.status_notify.load(Ordering::SeqCst)
    }

    #[zbus(property, name = "Notifying")]
    fn notifying(&self) -> bool {
        self.shared.status_notify.load(Ordering::SeqCst)
    }

    fn read_value(&self, _options: HashMap<String, OwnedValue>) -> fdo::Result<Vec<u8>> {
        Ok(self.shared.rr3_status())
    }

    fn start_notify(&mut self) -> fdo::Result<()> {
        self.shared.status_notify.store(true, Ordering::SeqCst);
        eprintln!("[ble] 状态特征通知已开启（StartNotify）");
        Ok(())
    }

    fn stop_notify(&mut self) -> fdo::Result<()> {
        self.shared.status_notify.store(false, Ordering::SeqCst);
        eprintln!("[ble] 状态特征通知已关闭（StopNotify）");
        Ok(())
    }
}

#[derive(Clone)]
struct ReplyChar {
    shared: Arc<BleShared>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl ReplyChar {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> String {
        RR3_BLE_REPLY_UUID.to_string()
    }

    #[zbus(property, name = "Service")]
    fn service(&self) -> ObjectPath<'static> {
        rr3_svc()
    }

    #[zbus(property, name = "Value")]
    fn value(&self) -> Vec<u8> {
        self.shared.rr3_reply()
    }

    #[zbus(property, name = "Flags")]
    fn flags(&self) -> Vec<String> {
        rr3_rd_notify()
    }

    #[zbus(property, name = "NotifyAcquired")]
    fn notify_acquired(&self) -> bool {
        self.shared.reply_notify.load(Ordering::SeqCst)
    }

    #[zbus(property, name = "Notifying")]
    fn notifying(&self) -> bool {
        self.shared.reply_notify.load(Ordering::SeqCst)
    }

    fn read_value(&self, _options: HashMap<String, OwnedValue>) -> fdo::Result<Vec<u8>> {
        Ok(self.shared.rr3_reply())
    }

    fn start_notify(&mut self) -> fdo::Result<()> {
        self.shared.reply_notify.store(true, Ordering::SeqCst);
        eprintln!("[ble] 应答特征通知已开启（StartNotify）");
        Ok(())
    }

    fn stop_notify(&mut self) -> fdo::Result<()> {
        self.shared.reply_notify.store(false, Ordering::SeqCst);
        eprintln!("[ble] 应答特征通知已关闭（StopNotify）");
        Ok(())
    }
}

pub(super) fn rr3_reply_emit(conn: &connection::Connection) -> zbus::Result<()> {
    let iface_ref = conn.object_server().interface::<_, ReplyChar>(REPLY_PATH)?;
    let iface = iface_ref.get();
    zbus::block_on(ReplyChar::value_changed(&iface, iface_ref.signal_context()))
}

pub(super) fn rr3_status_emit(conn: &connection::Connection) -> zbus::Result<()> {
    let iface_ref = conn
        .object_server()
        .interface::<_, StatusChar>(STATUS_PATH)?;
    let iface = iface_ref.get();
    zbus::block_on(StatusChar::value_changed(
        &iface,
        iface_ref.signal_context(),
    ))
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
            ObjectPath::from_static_str_unchecked(CTRL_PATH),
            ObjectPath::from_static_str_unchecked(REPLY_PATH),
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

fn rr3_chars<'a>(
    b: connection::Builder<'a>,
    shared: Arc<BleShared>,
) -> zbus::Result<connection::Builder<'a>> {
    b.serve_at(
        PAIR_PATH,
        WriteChar::rr3_new(shared.clone(), RR3_BLE_PAIR_UUID, Rr3WriteKind::Pair),
    )?
    .serve_at(
        STATUS_PATH,
        StatusChar {
            shared: shared.clone(),
        },
    )?
    .serve_at(
        CTRL_PATH,
        WriteChar::rr3_new(shared.clone(), RR3_BLE_CTRL_UUID, Rr3WriteKind::Ctrl),
    )?
    .serve_at(REPLY_PATH, ReplyChar { shared })
}

pub(super) fn rr3_build(
    shared: Arc<BleShared>,
    name: &str,
) -> zbus::Result<zbus::blocking::Connection> {
    let b = connection::Builder::system()?
        .serve_at(APP_PATH, zbus::fdo::ObjectManager)?
        .serve_at(SVC_PATH, GattSvc)?;
    rr3_chars(b, shared.clone())?
        .serve_at(
            ADV_PATH,
            BleAdv {
                name: name.to_string(),
                shared,
            },
        )?
        .build()
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! BLE 中心连接监视与广播恢复：BlueZ ObjectManager 轮询聚合 Device1.Connected，
//! 未配对中心超时/锁定断开，广播释放后节流重注册。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

use super::gatt::BleShared;
use super::rr3_adv_register;

pub(super) const RR3_BLE_PAIR_TIMEOUT: Duration = Duration::from_secs(60);
const RR3_DROP_RETRY: Duration = Duration::from_secs(2);

pub(super) struct Rr3Peer {
    pub(super) connected: bool,
    pub(super) path: Option<String>,
}

pub(super) struct BleConnCache {
    at: Option<Instant>,
    connected: bool,
    conn_at: Option<Instant>,
    dev_path: Option<String>,
    drop_retry: Option<Instant>,
    drop_err: bool,
    adv_retry: Option<Instant>,
    adv_err: bool,
}

impl BleConnCache {
    pub(super) fn rr3_new() -> Self {
        Self {
            at: None,
            connected: false,
            conn_at: None,
            dev_path: None,
            drop_retry: None,
            drop_err: false,
            adv_retry: None,
            adv_err: false,
        }
    }
}

pub(super) struct BleSession {
    pub(super) conn: Connection,
    pub(super) shared: Arc<BleShared>,
    pub(super) cache: std::sync::Mutex<BleConnCache>,
}

impl BleSession {
    pub(super) fn rr3_conn_refresh(&self, adapter: &str) -> bool {
        let now = Instant::now();
        let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let due =
            c.at.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500));
        if due {
            c.at = Some(now);
            if let Some(peer) = rr3_conn_query(&self.conn, adapter) {
                self.rr3_conn_edge(&mut c, now, peer);
            }
        }
        self.rr3_drop_check(&mut c, now);
        if !c.connected && !self.shared.rr3_adv() {
            let retry = c.adv_retry.is_none_or(|t| now >= t);
            if retry {
                self.rr3_adv_once(adapter, &mut c, now);
            }
        }
        c.connected
    }

    pub(super) fn rr3_drop_peer(&self) {
        let path = {
            let c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            c.dev_path.clone().filter(|_| c.connected)
        };
        if let Some(path) = path {
            if let Err(e) = rr3_disconnect(&self.conn, &path) {
                eprintln!("[ble] 停链前断开中心失败（继续注销 GATT）: {e}");
                return;
            }
            eprintln!("[ble] 停链前已主动断开中心: {path}");
        }
    }

    fn rr3_conn_edge(&self, c: &mut BleConnCache, now: Instant, peer: Rr3Peer) {
        if c.connected && !peer.connected {
            let old = c.dev_path.clone().unwrap_or_else(|| "?".to_string());
            self.shared.rr3_reset();
            c.conn_at = None;
            c.dev_path = None;
            c.drop_retry = None;
            c.drop_err = false;
            c.adv_retry = None;
            c.adv_err = false;
            eprintln!("[ble] 中心断开: path={old} 配对门/控制队列/通知旗标已复位");
        }
        if !c.connected && peer.connected {
            c.conn_at = Some(now);
            c.drop_retry = None;
            c.drop_err = false;
            eprintln!(
                "[ble] 中心已连接: path={}（{}s 内须完成配对）",
                peer.path.as_deref().unwrap_or("?"),
                RR3_BLE_PAIR_TIMEOUT.as_secs()
            );
        }
        c.dev_path = peer.path;
        c.connected = peer.connected;
    }

    fn rr3_drop_check(&self, c: &mut BleConnCache, now: Instant) {
        if !c.connected {
            return;
        }
        let (paired, locked) = self.shared.rr3_gate_flags();
        let Some(at) = c.conn_at else {
            c.conn_at = Some(now);
            return;
        };
        let Some(why) = rr3_peer_drop(paired, locked, at, now) else {
            return;
        };
        if c.drop_retry.is_some_and(|t| now < t) {
            return;
        }
        c.drop_retry = Some(now + RR3_DROP_RETRY);
        let Some(path) = c.dev_path.clone() else {
            return;
        };
        match rr3_disconnect(&self.conn, &path) {
            Ok(()) => {
                c.drop_err = false;
                eprintln!("[ble] 未配对中心断开（{why}）");
            }
            Err(e) => {
                if !c.drop_err {
                    eprintln!("[ble] 未配对中心断开失败（{why}，2s 后重试）: {e}");
                    c.drop_err = true;
                }
            }
        }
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

/// 未配对中心处置判据（纯函数）：已配对保持，锁定立即断开，超时断开。
pub(super) fn rr3_peer_drop(
    paired: bool,
    locked: bool,
    at: Instant,
    now: Instant,
) -> Option<&'static str> {
    if paired {
        return None;
    }
    if locked {
        return Some("配对失败锁定");
    }
    (now.duration_since(at) >= RR3_BLE_PAIR_TIMEOUT).then_some("配对超时")
}

fn rr3_conn_query(conn: &Connection, adapter: &str) -> Option<Rr3Peer> {
    let om = Proxy::new(conn, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager").ok()?;
    let objs: HashMap<
        zbus::zvariant::OwnedObjectPath,
        HashMap<String, HashMap<String, OwnedValue>>,
    > = om.call("GetManagedObjects", &()).ok()?;
    let prefix = format!("{adapter}/dev_");
    let mut path = None;
    let mut connected = false;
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
            connected = true;
            path = Some(p.as_str().to_string());
            break;
        }
    }
    Some(Rr3Peer { connected, path })
}

fn rr3_disconnect(conn: &Connection, dev_path: &str) -> zbus::Result<()> {
    let dev = Proxy::new(conn, "org.bluez", dev_path, "org.bluez.Device1")?;
    dev.call::<_, _, ()>("Disconnect", &())
}

// SPDX-License-Identifier: Apache-2.0
//! BLE 配对门与共享会话态：配对码一次性/错三次锁定、广告释放记账、控制面
//! 请求/应答桥（控制面逻辑在 [`super::ctl::Rr3BleCtl`]）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use zbus::blocking::Connection;

use crate::{Rr3ErrText, Rr3HalError};

use super::ctl::Rr3BleCtl;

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
    pub(super) ctl: Mutex<Rr3BleCtl>,
    adv: AtomicBool,
    pub(super) reply_notify: Arc<AtomicBool>,
    pub(super) status_notify: AtomicBool,
    pub(super) status_dirty: AtomicBool,
    conn: Mutex<Option<Connection>>,
}

impl BleShared {
    pub(super) fn rr3_new(name: &str, pin: &str) -> Self {
        Self {
            name: name.to_string(),
            expected: pin.to_string(),
            gate: Mutex::new(PairGate::rr3_new()),
            ctl: Mutex::new(Rr3BleCtl::rr3_new()),
            adv: AtomicBool::new(false),
            reply_notify: Arc::new(AtomicBool::new(false)),
            status_notify: AtomicBool::new(false),
            status_dirty: AtomicBool::new(false),
            conn: Mutex::new(None),
        }
    }

    pub(super) fn rr3_conn_set(&self, conn: Connection) {
        *self.conn.lock().unwrap_or_else(|p| p.into_inner()) = Some(conn);
    }

    /// 中心离链后的会话复位：配对态/控制队列/应答槽/通知旗标回初始态，避免
    /// 前一中心配对态被新中心继承；错 3 次锁定跨离链保持（防重连绕过锁）。
    pub(super) fn rr3_reset(&self) {
        let mut g = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        let locked = g.locked;
        *g = PairGate::rr3_new();
        g.locked = locked;
        drop(g);
        *self.ctl.lock().unwrap_or_else(|p| p.into_inner()) = Rr3BleCtl::rr3_new();
        self.reply_notify.store(false, Ordering::SeqCst);
        self.status_notify.store(false, Ordering::SeqCst);
        self.status_dirty.store(false, Ordering::SeqCst);
    }

    pub(super) fn rr3_adv_set(&self, on: bool) {
        self.adv.store(on, Ordering::SeqCst);
    }

    pub(super) fn rr3_adv(&self) -> bool {
        self.adv.load(Ordering::SeqCst)
    }

    pub(super) fn rr3_ctrl(&self, raw: &[u8]) -> Result<(), Rr3HalError> {
        let paired = self.gate.lock().unwrap_or_else(|p| p.into_inner()).paired;
        if !paired {
            return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
                "BLE 未配对或已锁定",
            )));
        }
        self.ctl
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_chunk(raw, Instant::now())
    }

    pub(super) fn rr3_req(&self, out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        self.ctl
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_req(out)
    }

    pub(super) fn rr3_reply(&self) -> Vec<u8> {
        self.ctl
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_reply()
    }

    pub(super) fn rr3_status_take(&self) -> Option<Connection> {
        if !self.status_dirty.swap(false, Ordering::SeqCst) {
            return None;
        }
        if !self.status_notify.load(Ordering::SeqCst) {
            return None;
        }
        self.conn.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(super) fn rr3_reply_set(&self, frame: &[u8]) -> Result<(), Rr3HalError> {
        self.ctl
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_reply_set(frame)?;
        if self.reply_notify.load(Ordering::SeqCst) {
            let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if let Some(conn) = conn {
                if let Err(e) = super::chars::rr3_reply_emit(&conn) {
                    eprintln!("[ble] 应答通知发射失败（回复槽仍可读）: {e}");
                }
            }
        }
        Ok(())
    }

    pub(super) fn rr3_gate_flags(&self) -> (bool, bool) {
        let g = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        (g.paired, g.locked)
    }

    pub(super) fn rr3_status(&self) -> Vec<u8> {
        self.gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rr3_status()
    }

    pub(super) fn rr3_pair(&self, raw: &[u8]) -> Result<(), &'static str> {
        let got = std::str::from_utf8(raw).map_err(|_| "BLE 配对码非 UTF-8")?;
        crate::ble_cred::rr3_ble_pin_check(got).map_err(|_| "BLE 配对码形制非法")?;
        let mut g = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        let ok = g.rr3_try(&self.expected, got);
        let locked = g.locked;
        drop(g);
        if ok || locked {
            self.status_dirty.store(true, Ordering::SeqCst);
        }
        if ok {
            eprintln!("[ble] 配对成功：一次性配对码已作废");
            Ok(())
        } else {
            if locked {
                eprintln!("[ble] 配对失败达 {PAIR_MAX_FAILS} 次，已锁定（需重新开启 BLE 会话）");
            }
            Err("BLE 配对码拒绝")
        }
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
}

// SPDX-License-Identifier: Apache-2.0
//! BLE GATT 对象面单测（无 D-Bus 依赖）：属性/特征/广播对象的属性面与
//! 写口分流（Pair/Ctrl、配对门前后、非法负载）；D-Bus 连接侧走真板集成。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rr_hal_api::{
    RR3_BLE_CTRL_UUID, RR3_BLE_PAIR_UUID, RR3_BLE_REPLY_UUID, RR3_BLE_STATUS_UUID, RR3_BLE_SVC_UUID,
};

use super::*;

fn rr3_shared() -> Arc<BleShared> {
    Arc::new(BleShared::rr3_new("RK3-TEST", "123456"))
}

#[test]
fn helper_shapes_and_paths() {
    assert_eq!(rr3_svc().as_str(), SVC_PATH);
    assert_eq!(rr3_flag("write"), vec!["write".to_string()]);
    assert_eq!(
        rr3_rd_notify(),
        vec!["read".to_string(), "notify".to_string()]
    );
    assert!(rr3_empty().is_empty());
}

#[test]
fn write_char_pair_and_ctrl_arms() {
    let shared = rr3_shared();
    let pair = WriteChar::rr3_new(shared.clone(), RR3_BLE_PAIR_UUID, Rr3WriteKind::Pair);
    assert_eq!(pair.uuid(), RR3_BLE_PAIR_UUID);
    assert_eq!(pair.service().as_str(), SVC_PATH);
    assert!(pair.value().is_empty());
    assert_eq!(pair.flags(), vec!["write".to_string()]);
    assert!(
        pair.write_value(b"bad".to_vec(), HashMap::new()).is_err(),
        "非 UTF-8/坏形配对码拒"
    );
    let ctrl = WriteChar::rr3_new(shared.clone(), RR3_BLE_CTRL_UUID, Rr3WriteKind::Ctrl);
    assert_eq!(ctrl.uuid(), RR3_BLE_CTRL_UUID);
    assert!(
        ctrl.write_value(vec![0], HashMap::new()).is_err(),
        "未配对控制面拒"
    );
    assert!(
        pair.write_value(b"123456".to_vec(), HashMap::new()).is_ok(),
        "正确配对码放行"
    );
    assert!(
        ctrl.write_value(vec![0], HashMap::new()).is_err(),
        "已配对但分片非法仍拒"
    );
}

#[test]
fn status_char_properties_and_notify() {
    let shared = rr3_shared();
    let mut st = StatusChar {
        shared: shared.clone(),
    };
    assert_eq!(st.uuid(), RR3_BLE_STATUS_UUID);
    assert_eq!(st.service().as_str(), SVC_PATH);
    assert_eq!(st.value(), shared.rr3_status());
    assert_eq!(st.flags(), vec!["read".to_string(), "notify".to_string()]);
    assert!(!st.notify_acquired());
    assert!(!st.notifying());
    assert_eq!(st.read_value(HashMap::new()).unwrap(), shared.rr3_status());
    st.start_notify().unwrap();
    assert!(st.notifying());
    assert!(shared.status_notify.load(Ordering::SeqCst));
    st.stop_notify().unwrap();
    assert!(!st.notifying());
}

#[test]
fn reply_char_properties_and_notify() {
    let shared = rr3_shared();
    let mut rp = ReplyChar {
        shared: shared.clone(),
    };
    assert_eq!(rp.uuid(), RR3_BLE_REPLY_UUID);
    assert_eq!(rp.service().as_str(), SVC_PATH);
    assert_eq!(rp.value(), shared.rr3_reply());
    assert_eq!(rp.flags(), vec!["read".to_string(), "notify".to_string()]);
    assert!(!rp.notify_acquired());
    assert!(!rp.notifying());
    assert_eq!(rp.read_value(HashMap::new()).unwrap(), shared.rr3_reply());
    rp.start_notify().unwrap();
    assert!(rp.notifying());
    assert!(shared.reply_notify.load(Ordering::SeqCst));
    rp.stop_notify().unwrap();
    assert!(!rp.notifying());
}

#[test]
fn service_and_adv_properties() {
    let svc = GattSvc;
    assert_eq!(svc.uuid(), RR3_BLE_SVC_UUID);
    assert!(svc.primary());
    let chars: Vec<String> = svc
        .characteristics()
        .into_iter()
        .map(|p| p.as_str().to_string())
        .collect();
    assert_eq!(
        chars,
        vec![
            PAIR_PATH.to_string(),
            STATUS_PATH.to_string(),
            CTRL_PATH.to_string(),
            REPLY_PATH.to_string()
        ]
    );
    let shared = rr3_shared();
    shared.rr3_adv_set(true);
    let adv = BleAdv {
        name: "RK3-TEST".to_string(),
        shared: shared.clone(),
    };
    assert_eq!(adv.adv_type(), "peripheral");
    assert_eq!(adv.local_name(), "RK3-TEST");
    assert_eq!(adv.service_uuids(), vec![RR3_BLE_SVC_UUID.to_string()]);
    adv.release();
    assert!(!shared.rr3_adv(), "BlueZ 释放广播须置 adv=false");
}

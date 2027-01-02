// SPDX-License-Identifier: Apache-2.0
//! 后端选择面补充单测（覆盖批次）：电源/轨压、链路/凭据、INA219 校准与显示取档。

use super::*;

/// 电源/轨压选择面：后端名合法，sim 档探活读数可用，轨压面当前恒占位且
/// 使用时显式回 Unsupported（能力缺失不静默退化）。
#[test]
fn power_rail_select() {
    let legal = [RR3_BACKEND_SIM, RR3_BACKEND_LINUX, RR3_BACKEND_PLACEHOLDER];
    let (pwr, backend) = rr3_hal_power();
    assert!(legal.contains(&backend), "电源后端名合法: {backend}");
    if backend == RR3_BACKEND_SIM {
        let st = pwr.battery().expect("sim 电池读数可用");
        assert_eq!(st.percent, 80, "sim 缺省电量 80%");
        assert!(!st.charging, "sim 缺省未充电");
    }
    let (rail, rail_backend) = rr3_hal_rail();
    assert_eq!(rail_backend, RR3_BACKEND_PLACEHOLDER);
    let err = rail.rr3_read("main").unwrap_err();
    assert!(matches!(err, crate::Rr3HalError::Unsupported(_)), "{err}");
    assert!(rail.rr3_current_ma("main").is_err());
}

/// 链路/配网凭据选择面：三角色后端名合法；sim 档配网存储探活可读（空 SSID）。
#[test]
fn link_store_select() {
    let legal = [RR3_BACKEND_SIM, RR3_BACKEND_LINUX, RR3_BACKEND_PLACEHOLDER];
    let timeout = std::time::Duration::from_secs(1);
    let (store, store_backend) = rr3_hal_wifi_store(timeout);
    assert!(
        legal.contains(&store_backend),
        "配网存储后端名合法: {store_backend}"
    );
    let (ap, ap_backend) = rr3_hal_ap_cred();
    assert!(
        legal.contains(&ap_backend),
        "热点凭据后端名合法: {ap_backend}"
    );
    let (ble, ble_backend) = rr3_hal_ble_cred();
    assert!(
        legal.contains(&ble_backend),
        "BLE 凭据后端名合法: {ble_backend}"
    );
    if store_backend == RR3_BACKEND_SIM {
        let ssid = store.rr3_wifi_ssid().expect("sim 存储可读");
        assert!(ssid.is_none(), "sim 初始无已存 SSID");
    }
    let _ = (ap, ble); // 构造不触设备，读面归使用方探活
}

/// INA219 分流校准两键齐备才给校准参数；只给一半点名并保持不校准（不拿半个
/// 配置去校准——"没校过"与"没在充"不混）。
#[cfg(target_os = "linux")]
#[test]
fn ina_cal_pairs() {
    use crate::descriptor::Rr3HalBindings;
    use crate::linux_power::Rr3InaCal;
    let mut b = Rr3HalBindings::default();
    assert_eq!(super::super::power::rr3_ina_cal(&b), None, "两键全缺不校准");
    b.ina219_shunt_mohm = Some(100);
    b.ina219_ilsb_ua = Some(100);
    assert_eq!(
        super::super::power::rr3_ina_cal(&b),
        Some(Rr3InaCal {
            r_mohm: 100,
            i_lsb_ua: 100
        }),
        "两键齐备给校准参数"
    );
    b.ina219_ilsb_ua = None;
    assert_eq!(super::super::power::rr3_ina_cal(&b), None, "只给一半不校准");
}

/// 数字输出 role 白名单：led/relay 各取各的线偏移，白名单外或未给线 = None。
#[cfg(target_os = "linux")]
#[test]
fn gpio_line_whitelist() {
    use crate::descriptor::Rr3HalBindings;
    let mut b = Rr3HalBindings::default();
    assert_eq!(super::super::acts::rr3_gpio_line(&b, "led"), None);
    b.gpio_led_line = Some(4);
    b.gpio_relay_line = Some(17);
    assert_eq!(super::super::acts::rr3_gpio_line(&b, "led"), Some(4));
    assert_eq!(super::super::acts::rr3_gpio_line(&b, "relay"), Some(17));
    assert_eq!(
        super::super::acts::rr3_gpio_line(&b, "fan"),
        None,
        "白名单外不映射"
    );
}

/// 显示取档：OLED 两键齐备优先（同时给 spi 时也取 OLED 并留痕），否则 spi，
/// 都缺 = None 交占位。
#[cfg(target_os = "linux")]
#[test]
fn display_pick_order() {
    use crate::descriptor::Rr3HalBindings;
    let mut b = Rr3HalBindings::default();
    assert!(super::super::acts::rr3_display_pick(&b).is_none());
    b.spi_device = Some("/dev/spidev0.0".into());
    let (_, backend) = super::super::acts::rr3_display_pick(&b).expect("spi 档");
    assert_eq!(backend, RR3_BACKEND_LINUX);
    b.i2c_bus = Some(1);
    b.oled_addr = Some(0x3c);
    let (_, backend) = super::super::acts::rr3_display_pick(&b).expect("OLED 优先");
    assert_eq!(backend, RR3_BACKEND_LINUX, "两键齐备走 OLED 档");
    let only_oled = Rr3HalBindings {
        i2c_bus: Some(1),
        ..Rr3HalBindings::default()
    };
    assert!(
        super::super::acts::rr3_display_pick(&only_oled).is_none(),
        "缺地址不猜"
    );
}

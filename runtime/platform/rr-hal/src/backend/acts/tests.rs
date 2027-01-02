// SPDX-License-Identifier: Apache-2.0
//! backend acts 选择面单测（自 acts.rs 内联迁出，覆盖率扫面排除测试面）。

#![cfg(any(target_os = "linux", target_os = "macos"))]

use super::*;
use crate::descriptor::Rr3HalBindings;

#[test]
fn display_pick_prefers_oled_then_spi() {
    let none = Rr3HalBindings::default();
    assert!(rr3_display_pick(&none).is_none());
    let spi = Rr3HalBindings {
        spi_device: Some("/dev/spidev0.0".into()),
        ..Default::default()
    };
    let (_, be) = rr3_display_pick(&spi).expect("spi_device 走 MAX7219");
    assert_eq!(be, RR3_BACKEND_LINUX);
    let oled = Rr3HalBindings {
        i2c_bus: Some(1),
        oled_addr: Some(0x3c),
        ..Default::default()
    };
    let (_, be) = rr3_display_pick(&oled).expect("两键齐备走 SSD1306");
    assert_eq!(be, RR3_BACKEND_LINUX);
    let both = Rr3HalBindings {
        spi_device: Some("/dev/spidev0.0".into()),
        ..oled.clone()
    };
    let (_, be) = rr3_display_pick(&both).expect("两路并存取 OLED 并点名");
    assert_eq!(be, RR3_BACKEND_LINUX);
    let half = Rr3HalBindings {
        i2c_bus: Some(1),
        ..Default::default()
    };
    assert!(rr3_display_pick(&half).is_none(), "OLED 半键回落无显示");
}

#[test]
fn periph_defaults_resolve_without_env() {
    assert!(rr3_periph_baud() > 0, "缺省波特率同板固件");
    let _ = rr3_periph_uart_path();
    let (_, be) = rr3_hal_gpio_out("led");
    assert!(
        [RR3_BACKEND_SIM, RR3_BACKEND_LINUX, RR3_BACKEND_PLACEHOLDER].contains(&be),
        "默认档数字输出必须落在法后端: {be}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn gpio_line_whitelist_only() {
    let b = Rr3HalBindings {
        gpio_led_line: Some(4),
        gpio_relay_line: Some(17),
        ..Default::default()
    };
    assert_eq!(rr3_gpio_line(&b, "led"), Some(4));
    assert_eq!(rr3_gpio_line(&b, "relay"), Some(17));
    assert_eq!(rr3_gpio_line(&b, "ghost"), None, "白名单外在选择面拒绝");
    assert_eq!(rr3_gpio_line(&Rr3HalBindings::default(), "led"), None);
}

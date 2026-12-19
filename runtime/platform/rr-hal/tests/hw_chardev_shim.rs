// SPDX-License-Identifier: Apache-2.0
//! 假 chardev 垫片集成用例（容器无板验证 GPIO chardev / I2C INA219 的完整
//! ioctl/IO 序列）：由 ci/platform/hw-shim-smoke.sh 注入 LD_PRELOAD 与
//! RR3_HW_SHIM=1 后运行；未注入时用例跳过并打印提示，不干扰常规 cargo test。

#![cfg(target_os = "linux")]

use std::path::PathBuf;

use rr_hal::linux_gpio::Rr3LinuxGpioOut;
use rr_hal::linux_power::{Rr3InaCal, Rr3LinuxIna219};
use rr_hal::{Rr3GpioOut, Rr3HalError, Rr3Power};

fn shim_on() -> bool {
    std::env::var("RR3_HW_SHIM").as_deref() == Ok("1")
}

fn temp_root(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rr3-hw-shim-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// GPIO 输出全链：请求 OUTPUT 句柄（初值 0）→ 写高 → 读高 → 写低 → 读低；
/// Drop 关闭句柄 fd 不炸。
#[test]
fn gpio_chardev_set_level() {
    if !shim_on() {
        eprintln!("skip: 未注入 hw-shim（走 ci/platform/hw-shim-smoke.sh）");
        return;
    }
    let root = temp_root("gpio-ok");
    std::fs::write(root.join("gpiochip0"), "").unwrap();
    let mut out = Rr3LinuxGpioOut::rr3_gpio_out_new(&root, 0, 17, "led");
    assert!(!out.level().unwrap(), "OUTPUT 句柄初值应为低");
    out.set(true).unwrap();
    assert!(out.level().unwrap(), "写高后读回应为高");
    out.set(false).unwrap();
    assert!(!out.level().unwrap(), "写低后读回应为低");
    drop(out);
    println!("SHIM-GPIO-OK");
    let _ = std::fs::remove_dir_all(&root);
}

/// GPIO 拒路：chip9 模拟 line 被占（EBUSY）→ 映射 Busy，不静默回落。
#[test]
fn gpio_chardev_busy() {
    if !shim_on() {
        return;
    }
    let root = temp_root("gpio-busy");
    std::fs::write(root.join("gpiochip9"), "").unwrap();
    let out = Rr3LinuxGpioOut::rr3_gpio_out_new(&root, 9, 4, "relay");
    let err = out.level().unwrap_err();
    assert!(matches!(err, Rr3HalError::Busy), "EBUSY 应映射 Busy: {err}");
    println!("SHIM-GPIO-BUSY-OK");
    let _ = std::fs::remove_dir_all(&root);
}

/// INA219 全链：ID 校验（0x399F）→ 写校准 0x05 → 读电压 4000mV/80%、
/// 电流 -100 → charging=true；无校准参数时 charging=false。
#[test]
fn ina219_calibrated_reading() {
    if !shim_on() {
        eprintln!("skip: 未注入 hw-shim（走 ci/platform/hw-shim-smoke.sh）");
        return;
    }
    let root = temp_root("ina-ok");
    std::fs::write(root.join("i2c-1"), "").unwrap();
    let cal = Rr3InaCal {
        r_mohm: 100,
        i_lsb_ua: 100,
    };
    let dev = Rr3LinuxIna219::rr3_linux_power_new(&root, 1, 0x40, Some(cal));
    let st = dev.battery().unwrap();
    assert_eq!(st.voltage_mv, 4000, "总线电压应换算为 4000mV");
    assert_eq!(st.percent, 80, "4000mV 对应 80%");
    assert!(st.charging, "已校准且电流为负应判 charging");
    let dev_no_cal = Rr3LinuxIna219::rr3_linux_power_new(&root, 1, 0x40, None);
    let st2 = dev_no_cal.battery().unwrap();
    assert!(!st2.charging, "未校准电流不可信，charging 必须 false");
    println!("SHIM-INA-OK");
    let _ = std::fs::remove_dir_all(&root);
}

/// INA219 拒路：坏器件 ID（i2c-9 读回 0x1234）点名拒；错从地址（0x41）在
/// I2C_SLAVE 处点名拒。
#[test]
fn ina219_rejects_bad_id_and_addr() {
    if !shim_on() {
        return;
    }
    let root = temp_root("ina-bad");
    std::fs::write(root.join("i2c-9"), "").unwrap();
    std::fs::write(root.join("i2c-1"), "").unwrap();
    let bad_id = Rr3LinuxIna219::rr3_linux_power_new(&root, 9, 0x40, None);
    let err = bad_id.battery().unwrap_err();
    assert!(
        matches!(err, Rr3HalError::InvalidParam(ref m)
            if m.rr3_err_text_as_str().contains("INA219 器件校验失败")),
        "坏 ID 要点名器件校验失败: {err}"
    );
    let bad_addr = Rr3LinuxIna219::rr3_linux_power_new(&root, 1, 0x41, None);
    let err = bad_addr.battery().unwrap_err();
    assert!(
        matches!(err, Rr3HalError::InvalidParam(ref m)
            if m.rr3_err_text_as_str().contains("设从地址")),
        "错从地址要点名: {err}"
    );
    println!("SHIM-INA-REJECT-OK");
    let _ = std::fs::remove_dir_all(&root);
}

// SPDX-License-Identifier: Apache-2.0
//! backend 选择面与环境变量裁决的单元测试。

use super::selector::{rr3_backend_parse, rr3_desc_fail_note};
use super::*;

/// 解析函数的平台默认分支：未设环境变量时回落平台默认（本机 macOS = sim）。
/// 环境变量支无法在本测试里安全置位（并发测试读同一进程环境，std::env::set_var
/// 是 unsafe 且有竞态），故三态自洽：未设 → 钉平台缺省；显式合法值 → 白名单；
/// 显式非法值 → Err 点名（fail-closed）。显式取值路径另由模块侧 e2e 以真实
/// 进程环境覆盖（如 `--audio-backend mac` 起的 rr3-sim 全环）。
/// 解析 Err 消费必须落占位（并点名）而非静默换后端。
#[test]
fn backend_pick_placeholder() {
    assert_eq!(
        rr3_backend_pick("测试", Ok(RR3_BACKEND_SIM)),
        RR3_BACKEND_SIM
    );
    assert_eq!(
        rr3_backend_pick("测试", Err("坏值".to_string())),
        RR3_BACKEND_PLACEHOLDER
    );
}

#[test]
fn def_sim_off_alsa() {
    let env_set = std::env::var_os(RR3_HAL_BACKEND_ENV).is_some();
    match rr3_backend_resolve() {
        Ok(resolved) => {
            assert!(
                [
                    RR3_BACKEND_SIM,
                    RR3_BACKEND_LINUX,
                    RR3_BACKEND_MAC,
                    RR3_BACKEND_PLACEHOLDER,
                ]
                .contains(&resolved),
                "解析结果必须是合法后端名: {resolved}"
            );
            if !env_set {
                if cfg!(all(target_os = "linux", feature = "alsa")) {
                    assert_eq!(resolved, RR3_BACKEND_LINUX);
                } else {
                    assert_eq!(resolved, RR3_BACKEND_SIM);
                }
            }
        }
        Err(e) => {
            assert!(env_set, "未设环境变量必须解析成功: {e}");
        }
    }
}

/// G5 收口（R3-D3）：描述符失败点名文案含面名与原因原文——"错误当场可见"
/// 的形状钉死（文案改动此处即红，防止退回无声吞错）。
#[test]
fn descriptor_reason() {
    let note = rr3_desc_fail_note(
        "音频采集",
        "描述符解析失败: 描述符键 gpio_led_line 取值不认: \"four\"",
    );
    assert!(note.contains("rr-hal:"), "{note}");
    assert!(note.contains("音频采集"), "{note}");
    assert!(note.contains("gpio_led_line"), "{note}");
    assert!(note.contains("Unsupported"), "{note}");
}

fn assert_sim_probes(
    servo: &dyn crate::Rr3PwmServo,
    gpio: &dyn crate::Rr3GpioOut,
    display: &dyn crate::Rr3Display,
    link: &dyn crate::Rr3Link,
    servo_backend: &str,
    display_backend: &str,
    link_backend: &str,
) {
    // sim 档（本机 macOS 默认）下探活必须成功——执行件从断电态起步
    // （探活全是读面 &self，无需可变绑定；写面 &mut self 的使用在模块侧）
    if servo_backend == RR3_BACKEND_SIM {
        assert_eq!(servo.angle().unwrap(), 90, "sim 舵机初始中位");
        assert!(!gpio.level().unwrap(), "sim 通道初始断电");
    }
    if display_backend == RR3_BACKEND_SIM || display_backend == RR3_BACKEND_MAC {
        assert_eq!(display.frame().unwrap(), [0; 8], "宿主虚拟点阵初始黑屏");
    }
    if link_backend == RR3_BACKEND_SIM {
        let st = link.state().unwrap();
        if st.up {
            assert!(
                st.ssid.is_some() && st.rssi_dbm.is_some(),
                "sim 在链必带 SSID/RSSI"
            );
        } else {
            assert!(
                st.ssid.is_none() && st.rssi_dbm.is_none(),
                "sim 断链必无 SSID/RSSI"
            );
        }
    }
}

/// 执行面（舵机/数字输出）选择：平台默认下拿到的后端名必须合法，且对象可用
/// （sim 上探活读回成功；占位件留给使用时的 Unsupported——选择函数本身不触设备）。
#[test]
fn act_legal_objects() {
    // linux 平台默认档：无 alsa feature 构建落 sim，带 alsa 构建落 linux
    // （舵机面在 linux 平台也可得 sysfs PWM 后端——构造不触设备，此处不探活）
    let mut legal = vec![RR3_BACKEND_SIM, RR3_BACKEND_PLACEHOLDER];
    if cfg!(target_os = "linux") {
        legal.push(RR3_BACKEND_LINUX);
    }
    if cfg!(target_os = "macos") {
        // mac 宿主档显示面 = sim 同款虚拟点阵（宿主无 LED 矩阵是平台事实）
        legal.push(RR3_BACKEND_MAC);
    }
    let (servo, servo_backend) = rr3_hal_servo();
    assert!(
        legal.contains(&servo_backend),
        "舵机后端名合法: {servo_backend}"
    );
    let (gpio, gpio_backend) = rr3_hal_gpio_out("led");
    assert!(
        legal.contains(&gpio_backend),
        "数字输出后端名合法: {gpio_backend}"
    );
    let (display, display_backend) = rr3_hal_display();
    assert!(
        legal.contains(&display_backend),
        "显示后端名合法: {display_backend}"
    );
    let (link, link_backend) = rr3_hal_link(std::time::Duration::from_secs(5));
    assert!(
        legal.contains(&link_backend),
        "链路后端名合法: {link_backend}"
    );
    assert_sim_probes(
        &*servo,
        &*gpio,
        &*display,
        &*link,
        servo_backend,
        display_backend,
        link_backend,
    );
}

/// 音频面选择（A 批 c3）：源/播两选择函数拿到的后端名必须合法；**播面
/// 永不落 esp32**（板无扬声器，fail-closed 显式档）。构造不触设备
/// （esp32 源 open 才真开 UART），环境变量缺席时本机缺省档合法即可。
#[test]
fn audio_legal_objects() {
    let (src, src_backend) = rr3_audio_source();
    assert!(
        [
            RR3_BACKEND_SIM,
            RR3_BACKEND_LINUX,
            RR3_BACKEND_MAC,
            RR3_BACKEND_ESP32,
            RR3_BACKEND_PLACEHOLDER,
        ]
        .contains(&src_backend),
        "音频源后端名合法: {src_backend}"
    );
    let (sink, sink_backend) = rr3_hal_audio_sink();
    assert!(
        [
            RR3_BACKEND_SIM,
            RR3_BACKEND_LINUX,
            RR3_BACKEND_MAC,
            RR3_BACKEND_PLACEHOLDER,
        ]
        .contains(&sink_backend),
        "音频播后端名合法: {sink_backend}"
    );
    assert_ne!(
        sink_backend, RR3_BACKEND_ESP32,
        "板无扬声器，播面永不落 esp32"
    );
    let _ = (src, sink); // 对象可用性归使用面（探活），选择面不触设备
}

/// GPIO 角色 → 应急 env 键拼装（R8 预算表 GPIO4/17 真值已迁 profiles
/// [hardware]，批D④ 后无代码缺省）：键拼装是通用机制（任意字母数字 role
/// 都拼得出键），**绑定白名单在选择面**（rr3_hal_gpio_out 只认 led/relay，
/// 白名单外 fail-closed 显式回错）；空串/怪字符不拼键。
#[test]
fn gpio_key_whitelist() {
    assert_eq!(
        rr3_gpio_line_key("led").as_deref(),
        Some("RR3_HAL_GPIO_LED_LINE")
    );
    assert_eq!(
        rr3_gpio_line_key("relay").as_deref(),
        Some("RR3_HAL_GPIO_RELAY_LINE")
    );
    assert_eq!(rr3_gpio_line_key(""), None, "空串不拼键");
    assert_eq!(rr3_gpio_line_key("led-1"), None, "怪字符不拼键");
    assert_eq!(
        rr3_gpio_line_key("fan").as_deref(),
        Some("RR3_HAL_GPIO_FAN_LINE"),
        "键拼装通用；fan 不在选择面白名单，无绑定 fail-closed"
    );
}

/// linux PWM 芯片/通道号键的取值裁决（应急覆盖与描述符共用）：十进制非负
/// 整数才收，负数/垃圾/空不认（真值 pwmchip0/pwm0 = GPIO12 在 profiles
/// [hardware]，批D④ 后代码不再持有缺省）。
#[test]
fn pwm_env_parse_def() {
    assert_eq!(rr3_pwm_index_parse("0"), Some(0));
    assert_eq!(rr3_pwm_index_parse("1"), Some(1));
    assert_eq!(rr3_pwm_index_parse(" 2 "), Some(2));
    for bad in ["", "-1", "3.5", "abc"] {
        assert_eq!(rr3_pwm_index_parse(bad), None, "{bad}");
    }
}

/// 后端白名单裁决（纯函数）：允许集全收、平台门落占位（linux 于非 linux、
/// mac 于非 macOS）、垃圾点名**所查 env 键**——全局键与音频能力面覆盖键
/// 共用本裁决，防两键各写一套白名单静默分叉。
#[test]
fn backend_key_naming() {
    assert_eq!(rr3_backend_parse("K", "sim").unwrap(), RR3_BACKEND_SIM);
    assert_eq!(rr3_backend_parse("K", "esp32").unwrap(), RR3_BACKEND_ESP32);
    assert_eq!(
        rr3_backend_parse("K", "placeholder").unwrap(),
        RR3_BACKEND_PLACEHOLDER
    );
    let linux = rr3_backend_parse("K", "linux").unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(linux, RR3_BACKEND_LINUX);
    } else {
        assert_eq!(
            linux, RR3_BACKEND_PLACEHOLDER,
            "非 linux 平台显式 linux 落占位（使用时 Unsupported）"
        );
    }
    let mac = rr3_backend_parse("K", "mac").unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(mac, RR3_BACKEND_MAC);
    } else {
        assert_eq!(
            mac, RR3_BACKEND_PLACEHOLDER,
            "非 macOS 平台显式 mac 落占位（使用时 Unsupported）"
        );
    }
    // 批643：取值先 trim——环境模板的尾随空白/换行不是另一个后端名；全空白
    // 仍是显式坏值（点名，不静默落平台缺省）
    assert_eq!(
        rr3_backend_parse("K", " sim\n").unwrap(),
        RR3_BACKEND_SIM,
        "尾随空白/换行按 trim 后裁决"
    );
    let e = rr3_backend_parse("K", "   ").unwrap_err();
    assert!(e.contains("取值不认"), "全空白必须点名: {e}");
    let e = rr3_backend_parse(RR3_HAL_AUDIO_BACKEND_ENV, "bogus").unwrap_err();
    assert!(e.contains(RR3_HAL_AUDIO_BACKEND_ENV), "错误点名所查键: {e}");
    assert!(e.contains("bogus"), "错误含入参: {e}");
}

/// INA219 从地址键的取值裁决：只认 `0x` 前缀十六进制（裸写有十进制歧义
/// 不收），7-bit 可寻址域 0x08..=0x77 外（含 0x00 广播、0x78+ 保留段）与
/// 垃圾不认。
#[test]
fn ina219_ok_hex_7bit() {
    assert_eq!(rr3_i2c_addr_parse("0x40"), Some(0x40), "BOM #5 定案档");
    assert_eq!(rr3_i2c_addr_parse("0X48"), Some(0x48), "大写前缀");
    assert_eq!(rr3_i2c_addr_parse(" 0x48 "), Some(0x48), "trim");
    for bad in ["0x00", "0x07", "0x78", "0xFF", "16", "40", "", "zz"] {
        assert_eq!(rr3_i2c_addr_parse(bad), None, "{bad}");
    }
}

/// sim 电池两个 env 键的取值裁决：合法档、越界/垃圾全点名。e2e 从 rrd 继承
/// 环境注入低电量的正门靠这两个裁决，取值不认一律落缺省（80% / 未充电）。
#[test]
fn sim_batt_env_def() {
    assert_eq!(rr3_sim_batt_parse("0"), Some(0));
    assert_eq!(rr3_sim_batt_parse("100"), Some(100));
    assert_eq!(rr3_sim_batt_parse(" 5 "), Some(5));
    assert_eq!(rr3_sim_batt_parse("101"), None, "越界不认");
    assert_eq!(rr3_sim_batt_parse("-1"), None, "u8 负数不认");
    assert_eq!(rr3_sim_batt_parse("abc"), None, "垃圾不认");
    assert_eq!(rr3_sim_chg_parse("1"), Some(true));
    assert_eq!(rr3_sim_chg_parse("0"), Some(false));
    for bad in ["", "true", "2", "01x"] {
        assert_eq!(rr3_sim_chg_parse(bad), None, "{bad}");
    }
}

/// sim 链路两个 env 键的取值裁决：在线态只认 1/0，rssi 只认 -100..=-1；
/// 0 与正值、越界、垃圾全点名。e2e 注入断链场景（RR3_HAL_SIM_LINK_UP=0）
/// 的正门靠这两个裁决，取值不认一律落缺省（在线 / -50）。
#[test]
fn sim_link_env_def() {
    assert_eq!(rr3_sim_up_parse("1"), Some(true));
    assert_eq!(rr3_sim_up_parse(" 0 "), Some(false));
    for bad in ["", "true", "2", "on"] {
        assert_eq!(rr3_sim_up_parse(bad), None, "{bad}");
    }
    assert_eq!(rr3_sim_rssi_parse("-50"), Some(-50));
    assert_eq!(rr3_sim_rssi_parse("-100"), Some(-100), "下界在域内");
    assert_eq!(rr3_sim_rssi_parse("-1"), Some(-1), "上界在域内");
    assert_eq!(rr3_sim_rssi_parse("0"), None, "0 dBm 不是合法读数");
    assert_eq!(rr3_sim_rssi_parse("-101"), None, "越下界不认");
    assert_eq!(rr3_sim_rssi_parse("abc"), None, "垃圾不认");
}

/// sim 方位角 env 键的取值裁决：±90 闭区间内的有限小数才收，越界/垃圾不认
/// （落"不注入"）。批F2 判向 e2e（RR3_HAL_SIM_DOA_DEG=-60）的正门靠它。
#[test]
fn sim_doa_deg_env_def() {
    assert_eq!(rr3_sim_doa_parse("-60"), Some(-60.0));
    assert_eq!(rr3_sim_doa_parse(" 45.5 "), Some(45.5));
    assert_eq!(rr3_sim_doa_parse("-90"), Some(-90.0), "下界在域内");
    assert_eq!(rr3_sim_doa_parse("90"), Some(90.0), "上界在域内");
    assert_eq!(rr3_sim_doa_parse("0"), Some(0.0));
    assert_eq!(rr3_sim_doa_parse("90.1"), None, "越上界不认");
    assert_eq!(rr3_sim_doa_parse("-90.5"), None, "越下界不认");
    assert_eq!(rr3_sim_doa_parse("abc"), None, "垃圾不认");
    assert_eq!(rr3_sim_doa_parse(""), None, "空串不认");
    assert_eq!(rr3_sim_doa_parse("nan"), None, "NaN 不认");
    assert_eq!(rr3_sim_doa_parse("inf"), None, "inf 不认");
}

/// sim 档统一 env 读口：未设/非 UTF-8 均落 `None`（坏值点名后按未注入），
/// 合法值原样透传给各面解析函数。
#[test]
fn sim_env_of_bad_named() {
    use std::ffi::OsString;
    assert!(rr3_sim_env_of("RR3_HAL_SIM_WAVE", None).is_none());
    assert_eq!(
        rr3_sim_env_of("RR3_HAL_SIM_WAVE", Some(OsString::from("noise"))).as_deref(),
        Some("noise")
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff]);
        assert!(rr3_sim_env_of("RR3_HAL_SIM_WAVE", Some(bad)).is_none());
    }
}

/// env 非 UTF-8 收口（S49-257）：全局后端名与能力面覆盖键经 `rr_ipc::rr3_env_utf8`
/// 点名拒，不静默按乱码值报"取值不认"或当未设；未设仍回平台默认/`None`。
#[cfg(unix)]
#[test]
fn backend_env_non_utf8_rej() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let bad = OsString::from_vec(vec![0xff]);
    let e = super::selector::rr3_backend_of(Some(bad.clone())).unwrap_err();
    assert!(
        e.contains(RR3_HAL_BACKEND_ENV) && e.contains("非 UTF-8"),
        "{e}"
    );
    let e = super::selector::rr3_backend_ovr_of(RR3_HAL_AUDIO_BACKEND_ENV, Some(bad)).unwrap_err();
    assert!(
        e.contains(RR3_HAL_AUDIO_BACKEND_ENV) && e.contains("非 UTF-8"),
        "{e}"
    );
    assert_eq!(
        super::selector::rr3_backend_of(None).unwrap(),
        rr3_backend_default()
    );
    assert_eq!(
        super::selector::rr3_backend_ovr_of("K", None).unwrap(),
        None
    );
    assert_eq!(
        super::selector::rr3_backend_ovr_of("K", Some(OsString::from("  "))).unwrap(),
        None,
        "空白覆盖按未设"
    );
}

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
    assert_eq!(super::power::rr3_ina_cal(&b), None, "两键全缺不校准");
    b.ina219_shunt_mohm = Some(100);
    b.ina219_ilsb_ua = Some(100);
    assert_eq!(
        super::power::rr3_ina_cal(&b),
        Some(Rr3InaCal {
            r_mohm: 100,
            i_lsb_ua: 100
        }),
        "两键齐备给校准参数"
    );
    b.ina219_ilsb_ua = None;
    assert_eq!(super::power::rr3_ina_cal(&b), None, "只给一半不校准");
}

/// 数字输出 role 白名单：led/relay 各取各的线偏移，白名单外或未给线 = None。
#[cfg(target_os = "linux")]
#[test]
fn gpio_line_whitelist() {
    use crate::descriptor::Rr3HalBindings;
    let mut b = Rr3HalBindings::default();
    assert_eq!(super::acts::rr3_gpio_line(&b, "led"), None);
    b.gpio_led_line = Some(4);
    b.gpio_relay_line = Some(17);
    assert_eq!(super::acts::rr3_gpio_line(&b, "led"), Some(4));
    assert_eq!(super::acts::rr3_gpio_line(&b, "relay"), Some(17));
    assert_eq!(
        super::acts::rr3_gpio_line(&b, "fan"),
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
    assert!(super::acts::rr3_display_pick(&b).is_none());
    b.spi_device = Some("/dev/spidev0.0".into());
    let (_, backend) = super::acts::rr3_display_pick(&b).expect("spi 档");
    assert_eq!(backend, RR3_BACKEND_LINUX);
    b.i2c_bus = Some(1);
    b.oled_addr = Some(0x3c);
    let (_, backend) = super::acts::rr3_display_pick(&b).expect("OLED 优先");
    assert_eq!(backend, RR3_BACKEND_LINUX, "两键齐备走 OLED 档");
    let only_oled = Rr3HalBindings {
        i2c_bus: Some(1),
        ..Rr3HalBindings::default()
    };
    assert!(
        super::acts::rr3_display_pick(&only_oled).is_none(),
        "缺地址不猜"
    );
}

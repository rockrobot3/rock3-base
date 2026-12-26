// SPDX-License-Identifier: Apache-2.0
//! 物理绑定描述符（ADR-0018 裁定 4）：**这块板是什么的唯一数据事实源**。
//!
//! 引脚 / 控制器编号 / 总线 / 设备名收在装配单 `[hardware]` 段，由 rrd 装配链序列化
//! 注入 `RR3_HAL_BINDINGS`；`RR3_HAL_*` 环境变量只是现场救场的**应急覆盖**（同键 env
//! 赢）。两者都没有的键一律 **fail-closed**：对应能力面落占位后端显式回错——"板 = 数据"。
//!
//! 分层：`rock3-profiles/<机型>.toml` 是人写数据源（rrd 点名形状错误）；本模块是运行期消费端，键义与取值域在此裁。
//!
//! 键集纪律：`[hardware]` **不扩键**，扩键/扩 role 走契约级评审——宿主域键必须
//! 本文件、`rr3_env_override_map`、`RR3_ASSEMBLE_DESC_KEYS` 与 `tests/contract.rs`
//! 四处同批；板侧十一键字段面真值单点在 rr-ipc [`Rr3BoardBindings`]（组合复用），
//! 扩批走 bindings.rs 与在册表同批（rr-registry 契约测试双面机判）。
//!
//! 键分两轨：**引脚派生键**由装配单 `[pins]` 派生；**板侧直给键**（`i2c_sda`/`uart2_*`/
//! `ledc_*`/`i2s_*`/`cred_store` 等）不进派生集、不设 `RR3_HAL_*` 覆盖位。

use std::collections::BTreeMap;
use std::ffi::OsString;

use rr_ipc::{rr3_cred_store_parse, rr3_gpio_num_parse, Rr3BoardBindings};

use crate::backend::{rr3_i2c_addr_parse, rr3_pwm_index_parse};

/// 描述符 env 键：rrd spawn 注入（装配单 `[hardware]` 的序列化文本，每行
/// `键 = "值"`）。未设 = 无描述符（`--manifest` 调试后门或纯 sim 形态）。
pub const RR3_HAL_BINDINGS_ENV: &str = "RR3_HAL_BINDINGS";

/// 一块板/形态的物理绑定（不可变快照）。宿主域键 `None` = 该键未给：对应能力面
/// 在选择时落占位后端（使用时以 `Unsupported` 显式回错），**没有**任何键的代码缺省；
/// 板侧十一键走 [`Rr3BoardBindings`] 同样的 `None` = 未注入 fail-closed 纪律。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rr3HalBindings {
    /// ALSA 设备名（音频采集/回放；如 `default`、`hw:0,0`）
    pub alsa_device: Option<String>,
    /// sysfs PWM 芯片号（舵机；R22 定案档参考机 = 0）
    pub pwm_chip: Option<u32>,
    /// sysfs PWM 通道号（参考机 pwm0 = GPIO12）
    pub pwm_channel: Option<u32>,
    /// chardev GPIO 芯片号（LED/继电器共挂 `/dev/gpiochipN`）
    pub gpio_chip: Option<u32>,
    /// LED 线偏移（BCM 编号；R8 预算表参考机 = 4）
    pub gpio_led_line: Option<u32>,
    /// 继电器线偏移（参考机 = 17）
    pub gpio_relay_line: Option<u32>,
    /// I2C 总线号（电池读数；参考机接线 3 = i2c1）
    pub i2c_bus: Option<u32>,
    /// INA219 从地址（7-bit，`0x` 前缀十六进制；BOM #5 参考机 = 0x40）
    pub ina219_addr: Option<u8>,
    /// INA219 分流电阻（毫欧，装配事实；缺 = 不校准、电流面不可信）
    pub ina219_shunt_mohm: Option<u32>,
    /// INA219 电流 LSB（微安/位，量程策略；与分流电阻两键齐备才校准）
    pub ina219_ilsb_ua: Option<u32>,
    /// NetworkManager 链路读数的接口名（参考机 runbook 件 4 = wlan0）
    pub link_ifname: Option<String>,
    /// spidev 设备路径（显示面 MAX7219；链④真件档，参考机 = /dev/spidev0.0）
    pub spi_device: Option<String>,
    /// I2C 显示面 SSD1306 从地址（7-bit，`0x` 前缀十六进制；Pi 真机 = 0x3C）。
    /// 与 `i2c_bus` 两键齐备 = 显示面走 OLED 档；缺一回落 `spi_device`。
    pub oled_addr: Option<u8>,
    /// 板侧绑定面：桥 `rr3.set_bindings` 载荷同形的十一键（字段集真值单点在
    /// rr-ipc [`Rr3BoardBindings`]——组合复用不复制字段，两侧漂移即编译断路；
    /// 逐键参考机值与取值域见 bindings.rs 字段档）。
    pub board: Rr3BoardBindings,
    /// ESP32 外设桥 UART 设备路径（组合档 Pi×ESP32 宿主侧真值；如 `/dev/ttyAMA0`）。
    /// P0-3/P0-4：后端选择是部署事实，必须进装配单显式数据，不靠隐式 env。
    /// 舵机/显示/音频采集面的 esp32 后端共用此路径（Rr3UartConn flock 单消费者
    /// 纪律下由音频面独占持有，其余面走桥命令帧）。None → 应急 env
    /// `RR3_HAL_PERIPH_UART` 仍可救场（fail-closed，不猜设备）。
    pub periph_uart: Option<String>,
}

/// 非空串裁决（trim 后空 = 不认）。
fn rr3_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 描述符键 → 落位函数（键位真值单点；`false` = 取值不认）。
type Rr3BindSet = fn(&mut Rr3HalBindings, &str) -> bool;

/// 在册键表：非空串域 4 + 索引数域 6 + GPIO 号域 10 + 两种特殊值域
/// + INA219 分流两键（正整数域）+ OLED 地址一键（7-bit 地址域）。
const RR3_BIND_SETS: [(&str, Rr3BindSet); 25] = [
    ("alsa_device", |b, s| {
        rr3_non_empty(s).map(|v| b.alsa_device = Some(v)).is_some()
    }),
    ("link_ifname", |b, s| {
        rr3_non_empty(s).map(|v| b.link_ifname = Some(v)).is_some()
    }),
    ("spi_device", |b, s| {
        rr3_non_empty(s).map(|v| b.spi_device = Some(v)).is_some()
    }),
    ("periph_uart", |b, s| {
        rr3_non_empty(s).map(|v| b.periph_uart = Some(v)).is_some()
    }),
    ("pwm_chip", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.pwm_chip = Some(v))
            .is_some()
    }),
    ("pwm_channel", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.pwm_channel = Some(v))
            .is_some()
    }),
    ("gpio_chip", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.gpio_chip = Some(v))
            .is_some()
    }),
    ("gpio_led_line", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.gpio_led_line = Some(v))
            .is_some()
    }),
    ("gpio_relay_line", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.gpio_relay_line = Some(v))
            .is_some()
    }),
    ("i2c_bus", |b, s| {
        rr3_pwm_index_parse(s)
            .map(|v| b.i2c_bus = Some(v))
            .is_some()
    }),
    ("i2c_sda", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.i2c_sda = Some(v))
            .is_some()
    }),
    ("i2c_scl", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.i2c_scl = Some(v))
            .is_some()
    }),
    ("adc_rail_pin", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.adc_rail_pin = Some(v))
            .is_some()
    }),
    ("uart2_tx", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.uart2_tx = Some(v))
            .is_some()
    }),
    ("uart2_rx", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.uart2_rx = Some(v))
            .is_some()
    }),
    ("ledc_pan", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.ledc_pan = Some(v))
            .is_some()
    }),
    ("ledc_tilt", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.ledc_tilt = Some(v))
            .is_some()
    }),
    ("i2s_bclk", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.i2s_bclk = Some(v))
            .is_some()
    }),
    ("i2s_sd", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.i2s_sd = Some(v))
            .is_some()
    }),
    ("i2s_ws", |b, s| {
        rr3_gpio_num_parse(s)
            .map(|v| b.board.i2s_ws = Some(v))
            .is_some()
    }),
    ("cred_store", |b, s| {
        let v = rr3_cred_store_parse(s);
        let ok = v.is_some();
        b.board.cred_store = v;
        ok
    }),
    ("ina219_addr", |b, s| {
        let v = rr3_i2c_addr_parse(s);
        let ok = v.is_some();
        b.ina219_addr = v;
        ok
    }),
    ("oled_addr", |b, s| {
        let v = rr3_i2c_addr_parse(s);
        let ok = v.is_some();
        b.oled_addr = v;
        ok
    }),
    ("ina219_shunt_mohm", |b, s| {
        rr3_pwm_index_parse(s)
            .filter(|v| *v > 0)
            .map(|v| b.ina219_shunt_mohm = Some(v))
            .is_some()
    }),
    ("ina219_ilsb_ua", |b, s| {
        rr3_pwm_index_parse(s)
            .filter(|v| *v > 0)
            .map(|v| b.ina219_ilsb_ua = Some(v))
            .is_some()
    }),
];

impl Rr3HalBindings {
    /// 单键写入：key 必须在册，raw 按该键取值域裁决。`from_text` 与
    /// [`rr3_bindings_compose`] 共用——同一套键位真值，两处不各说一套。
    fn rr3_binding_set(&mut self, key: &str, raw: &str) -> Result<(), String> {
        let Some((_, set)) = RR3_BIND_SETS.iter().find(|(k, _)| *k == key) else {
            return Err(format!(
                "描述符键 {key} 未在册（[hardware] 不得自造键位，在册键集见 descriptor.rs）"
            ));
        };
        if set(self, raw) {
            Ok(())
        } else {
            Err(format!("描述符键 {key} 取值不认: {raw:?}"))
        }
    }
}

/// 描述符文本解析（fail-closed：坏值/未知键/非字符串逐条点名，一条不静默放行）。
/// 输入形状 = rrd 注入器产物（TOML 平表、值全字符串）；空文本 = 空绑定（合法，
/// 对应装配单未给 `[hardware]` 段）。
pub fn rr3_bindings_parse(text: &str) -> Result<Rr3HalBindings, Vec<String>> {
    let v: toml::Value = match toml::from_str(text) {
        Ok(v) => v,
        Err(e) => return Err(vec![format!("描述符 TOML 解析失败: {e}")]),
    };
    let Some(t) = v.as_table() else {
        return Err(vec![format!("描述符顶层必须是 TOML 表，收到 {v:?}")]);
    };
    let mut b = Rr3HalBindings::default();
    let mut errs = Vec::new();
    rr3_bindings_each(t, &mut b, &mut errs);
    rr3_bindings_finish(b, errs)
}

/// 收尾：错误集空即交绑定，否则整册拒（收集式校验，文案次序不变）。
fn rr3_bindings_finish(
    b: Rr3HalBindings,
    errs: Vec<String>,
) -> Result<Rr3HalBindings, Vec<String>> {
    if errs.is_empty() {
        Ok(b)
    } else {
        Err(errs)
    }
}

/// 逐键收集：非字符串标量点名，键值合法性下沉到 `rr3_binding_set`。
fn rr3_bindings_each(t: &toml::Table, b: &mut Rr3HalBindings, errs: &mut Vec<String>) {
    for (k, val) in t {
        let Some(s) = val.as_str() else {
            errs.push(format!(
                "描述符键 {k} 应为字符串标量（注入器已字符串化），收到 {val:?}"
            ));
            continue;
        };
        if let Err(e) = b.rr3_binding_set(k, s) {
            errs.push(e);
        }
    }
}

/// 生效绑定合成（ADR-0018 裁定 4 的字面分层）：描述符为底，`overrides` 应急覆盖
/// （键 = 描述符键名、值 = 原始文本，同键覆盖赢）。覆盖键未在册或取值不认 →
/// `Err` 点名——应急写错必须当场听见，绝不静默落描述符值。描述符解析失败同败。
pub fn rr3_bindings_compose(
    descriptor: Option<&str>,
    overrides: &BTreeMap<String, String>,
) -> Result<Rr3HalBindings, String> {
    let mut b = rr3_desc_base(descriptor)?;
    rr3_overrides_apply(&mut b, overrides)?;
    Ok(b)
}

/// 应急覆盖逐键落到描述符底上（同键覆盖赢，写错当场点名）。
fn rr3_overrides_apply(
    b: &mut Rr3HalBindings,
    overrides: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (k, raw) in overrides {
        b.rr3_binding_set(k, raw)
            .map_err(|e| format!("应急覆盖无效: {e}"))?;
    }
    Ok(())
}

/// 描述符为底：缺省/空文本即空表，解析失败整册拒。
fn rr3_desc_base(descriptor: Option<&str>) -> Result<Rr3HalBindings, String> {
    match descriptor {
        None | Some("") => Ok(Rr3HalBindings::default()),
        Some(text) => {
            rr3_bindings_parse(text).map_err(|errs| format!("描述符解析失败: {}", errs.join("; ")))
        }
    }
}

/// 读进程环境的 `RR3_HAL_*` 应急键，映射成描述符键名（compose 的 overrides 供数）。
/// role 线偏移只认白名单 `led`/`relay`（与 `[hardware]` 键集一致，R11 闭合）；
/// 任一已设键非 UTF-8 整册拒并点名（`rr_ipc::rr3_env_utf8` 单一读点）。
pub fn rr3_env_override_map() -> Result<BTreeMap<String, String>, String> {
    rr3_env_ovr_read(|env| std::env::var_os(env))
}

/// 应急覆盖读取核（注入 env 读口，单测可直喂原始值）：表 = 绑定键 → 环境变量名
/// （顺序只影响可读性，结果入 BTreeMap）；未设键不入表，非 UTF-8 当场点名。
fn rr3_env_ovr_read(
    get: impl Fn(&str) -> Option<OsString>,
) -> Result<BTreeMap<String, String>, String> {
    const VARS: [(&str, &str); 14] = [
        ("alsa_device", crate::backend::RR3_HAL_ALSA_DEVICE_ENV),
        ("pwm_chip", crate::backend::RR3_HAL_PWM_CHIP_ENV),
        ("pwm_channel", crate::backend::RR3_HAL_PWM_CHANNEL_ENV),
        ("gpio_chip", crate::backend::RR3_HAL_GPIO_CHIP_ENV),
        ("gpio_led_line", "RR3_HAL_GPIO_LED_LINE"),
        ("gpio_relay_line", "RR3_HAL_GPIO_RELAY_LINE"),
        ("i2c_bus", crate::backend::RR3_HAL_I2C_BUS_ENV),
        ("ina219_addr", crate::backend::RR3_HAL_INA219_ADDR_ENV),
        (
            "ina219_shunt_mohm",
            crate::backend::RR3_HAL_INA219_SHUNT_ENV,
        ),
        ("ina219_ilsb_ua", crate::backend::RR3_HAL_INA219_ILSB_ENV),
        ("link_ifname", crate::backend::RR3_HAL_LINK_IFNAME_ENV),
        ("spi_device", crate::backend::RR3_HAL_SPI_DEVICE_ENV),
        ("oled_addr", crate::backend::RR3_HAL_OLED_ADDR_ENV),
        // ESP32 外设桥 UART 路径：常量直引（不经过 cfg 门控的 esp32_uart 模块，
        // 保证 Windows 等非宿主平台也能编译描述符）。
        (
            "periph_uart",
            rr_periph_proto::consts::RR3_HAL_PERIPH_UART_ENV,
        ),
    ];
    VARS.iter()
        .map(|(key, env)| {
            rr_ipc::rr3_env_utf8(env, get(env)).map(|v| v.map(|v| (key.to_string(), v)))
        })
        .collect::<Result<Vec<_>, String>>()
        .map(|v| v.into_iter().flatten().collect())
}

/// 描述符 env 裁决（单一读点）：未设 → `Ok(None)`；已设但非 UTF-8 → 点名拒，
/// 不静默当未设（旧 `.ok()` 把坏值折叠成"无描述符"，应急覆盖或空绑定顶替，
/// 报错变成"缺键"而非"坏值"）。空串合法（= 空绑定，装配单未给 `[hardware]`）。
pub fn rr3_bindings_env(raw: Option<OsString>) -> Result<Option<String>, String> {
    let Some(os) = raw else {
        return Ok(None);
    };
    let Some(s) = os.to_str() else {
        return Err(format!(
            "环境变量 {RR3_HAL_BINDINGS_ENV} 已设置但非 UTF-8（拒绝当未设：描述符为底不可静默丢弃）"
        ));
    };
    Ok(Some(s.to_string()))
}

/// 进程外壳：`RR3_HAL_BINDINGS` 描述符 + `RR3_HAL_*` 应急 env 一次合成生效绑定。
/// 选择函数在 linux 分支调用它；`Err` 或键缺失 → 落占位后端显式回错（fail-closed）。
pub fn rr3_bindings_eff() -> Result<Rr3HalBindings, String> {
    let descriptor = rr3_bindings_env(std::env::var_os(RR3_HAL_BINDINGS_ENV))?;
    rr3_env_override_map().and_then(|ov| rr3_bindings_compose(descriptor.as_deref(), &ov))
}

#[cfg(test)]
mod tests;

# rock3-base/os/distro —— 发行版快路（ADR-0013 裁定 3）

OS 双轨的**快路**：不自己构建 OS，用现成发行版（Armbian / Debian / 发行版镜像）
直接启动，rock3 以 **payload 层**形态安装上去——rrd、rr3-\* 模块二进制、systemd
单元、配置与 profile，全部按"包"交付，不碰内核与引导链。

与 `../buildroot/`（保底轨，见其 patches/README.md）的关系：

| | distro 快路 | buildroot 保底 |
|---|---|---|
| OS 来源 | 发行版现成镜像 | 全量 make 自建 |
| 自烧录 | 随发行版（SD / USB / 网络启动） | maskrom 不拆机（rkdeveloptool） |
| 定位 | 开发与功能收口先行 | M1 终态：可复现、可出厂 |

**本目录要交出的文件**（有没有落、算哪一档属实况，唯一落点
[`rock3-docs/status.md`](../../../rock3-docs/docs-closed/status.md)，本文件不记进度）：

- `payload/` —— payload 装配胶水（如需）：打包器实体在
  [`rock3-tools/cli/rr3-pack`](../../../rock3-tools/cli/rr3-pack)（0.0.2 T5，Rust 独立工程，staging 装配
  纯函数本机可单测、真出包调 dpkg-deb）——把 `rock3-base/runtime` 交叉产物（rrd、rr3-ctl、
  `rr3-modules/<name>/{bin,manifest.toml}`）与仓内契约/装配单/systemd 单元打成 .deb
  （OCI image 属后置批次，分发裁定见 ADR-0013）；CI 真装冒烟走 `distro-smoke` job
- `units/` —— systemd 单元（[rrd.service](units/rrd.service) 已落，0.0.2 T5，
  rr3-pack 编译期嵌入 deb）。unit 带可选装配注入面 `EnvironmentFile=-/etc/rockrobot3/rrd-trust.env`
  （root 属主 0600，缺省不建即保持 fail-closed；值域按装机实况在部署侧落，单元与代码均不硬编码路径策略）：

  | 键 | 消费方 | 语义 | 缺省行为 |
  |---|---|---|---|
  | `RR3_OTA_TRUST_BOOTCONF` / `ENV` / `CMDLINE` | rrd `ctl.ota` 参数面 | 冒号分隔受控目录前缀表（引导配置/环境块/活动槽来源） | 空表 → Invalid 拒 |
  | `RR3_OTA_TRUST_KEYS` / `SLOT_DEV` | rrd `ctl.ota` 与 `rr3-ota-ctl` | 受控公钥目录前缀表 / 受控槽位设备目录前缀表 | 空表 → 拒 |
  | `RR3_OTA_TRUST_HOSTS` | `rr3-ota-ctl` fetch/online-upgrade | 逗号分隔 URL host 允许表（scheme 只收 https） | 空表 → 拒 |
  | `RR3_PANEL_TOKEN` | rr3-interact 面板（rrd 转发） | 请求头 `X-RR3-Token` 鉴权令牌（常量时间比较） | 未注入 → 全部 401 |
  | `RR3_ALLOWED_UIDS` | rrd UDS 握手身份门 | 逗号/空白分隔允许 UID 集（`SO_PEERCRED` 比对） | 缺省仅 rrd 自身 euid |
  | `RR3_CTL_WRITE_UIDS` | rrd `ctl.ota`/`ctl.reboot`/`ctl.domain.set` | 写操作授权 UID 集（读操作不额外收窄） | 缺省沿用允许 UID 集 |

- `ota.env`（可选装配注入面，`rrd.service` 以 `EnvironmentFile=-/etc/rockrobot3/ota.env`
  消费；缺省不建则索引源未配、rrd 不建周期检查线程；值与站点差异在部署侧落，不硬编码）：

  | 键 | 消费方 | 语义 | 缺省行为 |
  |---|---|---|---|
  | `RR3_OTA_INDEX_URL` | rrd `ctl.ota_check` / 周期检查 | 签名索引 URL（只收 https 且 host 须在 `RR3_OTA_TRUST_HOSTS`） | 未设 → 周期检查关闭；手动 check 缺源拒 |
  | `RR3_OTA_CHANNEL` | rrd `ctl.ota_check` / 周期检查 | 通道（须在通道词表，如 `stable`） | `stable` |
  | `RR3_OTA_UPDATE_MODE` | rrd 周期检查 | `notify` 检查/通知；`download` 命中 `update-available` 后调 `rr3-ota-ctl stage-update` 下载验签并原子写入暂存（不切槽/不重启）；`apply` 自动应用本轮 fail-closed 关闭并点名 | `notify` |
  | `RR3_OTA_CHECK_PERIOD_S` | rrd 周期检查 | 检查周期秒（钳位 `[300, 604800]`，±`min(3600, period/4)` 抖动，失败 300s 翻倍封顶周期） | `86400` |
  | `RR3_OTA_STAGE_DIR` | rrd 周期检查（download 段） | 暂存根（须绝对路径且不含 `.`/`..` 穿越分量；按 `<channel>-<platform>-<board>-<version>` 落位，成功替换后清同目标旧版） | `/var/lib/rr3/staging/ota` |

  装配侧还需在 `/etc/rockrobot3/rrd-trust.env` 的 `RR3_OTA_TRUST_HOSTS` 含索引 host；
  周期检查状态经 `rr3.ctl.status` 的 `ota_watch`（`checks/errors/last_action/last_error`）可查。

- `boards/` —— 各发行版在各板卡上的已验证笔记（镜像来源、内核版本、
  ALSA/UART 可用性），一板一文件（如 [boards/raspberry-pi-64.md](boards/raspberry-pi-64.md)——树莓派 64-bit，
  0.0.6 真板验证批；[boards/rk3566-zero3.md](boards/rk3566-zero3.md)——RK3566 参考机，
  **到货即用清单，真板未取证**；[boards/spacemit-k1-k3.md](boards/spacemit-k1-k3.md)——进迭时空
  RISC-V，**代码面全链 + 平台数据面三件已建为演练实例**（2026-12-11 装载门 drill
  端到端真判；真板待硬件，差距逐条在板档 §1 与 §3））。
  微型形态（ESP32 classic / ESP32-S3，rtos 档、无发行版）不属本目录：实操笔记住
  [rock3-docs/reference/esp32板卡笔记.md](../../../rock3-docs/docs-closed/reference/esp32板卡笔记.md)（**只覆盖
  classic**；S3 数据面齐、实操笔记待真板后按同形状新建，见该笔记"平台册范围"段）。

模块层与 OS 层的边界语义见 [ADR-0013](../../../rock3-docs/docs-closed/process/adr/ADR-0013-OS双轨-发行版快路与Buildroot保底.md)；
机型选择（哪些格位、哪个 profile）不落在本层——那是 `rock3-profiles/`（ADR-0012 装配单）的活。

## HAL env 键位总表（0.0.5 增补轮四 批W7，A3）

全部 `RR3_HAL_*` 环境变量与缺省值——**每个键与代码 env 名逐字一致**
（常量定义 `rock3-base/runtime/platform/rr-hal/src/backend.rs` 与 `descriptor.rs`，符号名锚定；
真件档装配单 env 覆写、service 注入、e2e 注入均照此表，不读代码不另猜）。物理绑定真值来自
装配单 `[hardware]` → rrd 注入描述符 `RR3_HAL_BINDINGS`；下列 linux/esp32 键是**同键应急覆盖**
（同键 env 赢），描述符与 env 都没给的键 fail-closed：缺必需键的能力面落 `placeholder`
（使用时以 `Unsupported` 回错，不回落任何具体板的引脚；INA219 分流/LSB 两键缺一仅电流面
不可信、charging 恒 false）。后端名取值不认（含全空白）时解析返回 `Err` 点名、调用方落
`placeholder`（不静默回落平台缺省）；平台门不匹配（非 linux 显式 `linux`、非 macOS 显式
`mac`）或能力面未编进对应后端（如无 `alsa` feature 的音频面）同样落 `placeholder`，见
`rr3_backend_resolve` / `rr3_backend_parse` 注。

### 后端选择

| 键 | 取值 | 缺省 | 说明 |
|---|---|---|---|
| `RR3_HAL_BACKEND` | `sim` / `linux` / `esp32` / `mac` / `placeholder` | 平台默认（linux 构建且 `alsa` feature 编入 = `linux`，否则 `sim`；macOS 缺省同为 `sim`） | 后端选择总开关（`RR3_HAL_BACKEND_ENV`）；`linux` 仅 linux 平台、`mac` 仅 macOS 平台原生，其余平台显式给则落 `placeholder`；真件档装配单显式 `=linux`（R11①） |
| `RR3_HAL_AUDIO_BACKEND` | 同上 | 未设/空白 → 回落 `RR3_HAL_BACKEND` | 音频**采集面**覆盖键（`RR3_HAL_AUDIO_BACKEND_ENV`）；组合档只让音频面走 `esp32`（回放面仍走全局） |
| `RR3_HAL_SERVO_BACKEND` | 同上 | 未设/空白 → 回落 `RR3_HAL_BACKEND` | 舵机面覆盖键（`RR3_HAL_SERVO_BACKEND_ENV`）；组合档只让舵机面走 `esp32` |
| `RR3_HAL_DISPLAY_BACKEND` | 同上 | 未设/空白 → 回落 `RR3_HAL_BACKEND` | 显示面覆盖键（`RR3_HAL_DISPLAY_BACKEND_ENV`）；组合档只让显示面走 `esp32` |
| `RR3_HAL_BINDINGS` | 描述符文本（TOML 平表，值全字符串） | 未设/空 = 空绑定 | 物理绑定描述符（`RR3_HAL_BINDINGS_ENV`）；rrd 由装配单 `[hardware]` 序列化注入；在册键 25 项（`alsa_device`/`link_ifname`/`spi_device`/`periph_uart`/`pwm_chip`/`pwm_channel`/`gpio_chip`/`gpio_led_line`/`gpio_relay_line`/`i2c_bus`/`i2c_sda`/`i2c_scl`/`adc_rail_pin`/`uart2_tx`/`uart2_rx`/`ledc_pan`/`ledc_tilt`/`i2s_bclk`/`i2s_sd`/`i2s_ws`/`cred_store`/`ina219_addr`/`oled_addr`/`ina219_shunt_mohm`/`ina219_ilsb_ua`），未知键/坏值整册拒 |

### linux 档（真件面，`linux*.rs` 后端）

「缺省」列给出描述符同名键与参考机值（来自 `rock3-profiles/` 装配单 `[hardware]` / `[[pin]]`
派生）；描述符与 env 都没给 → 对应能力面落 `placeholder` 回错。

| 键 | 取值 | 缺省（描述符键 / 参考机值） | 说明 |
|---|---|---|---|
| `RR3_HAL_ALSA_DEVICE` | ALSA 设备名（`hw:0,0` / `plughw:1,0`…） | `alsa_device`（`default`；发行版档 `plughw:CARD=sndrpigooglevoi`） | 采集/回放设备（`RR3_HAL_ALSA_DEVICE_ENV`） |
| `RR3_HAL_PWM_CHIP` | 十进制非负整数 | `pwm_chip`（`0`） | sysfs PWM 芯片号（`RR3_HAL_PWM_CHIP_ENV`）；pwmchip0 的 pwm0=GPIO12、pwm1=GPIO13（R22 定案，`dtoverlay=pwm-2chan`） |
| `RR3_HAL_PWM_CHANNEL` | 十进制非负整数 | `pwm_channel`（`0` = GPIO12） | sysfs PWM 通道号（`RR3_HAL_PWM_CHANNEL_ENV`）；50Hz / 0.5–2.5ms↔0–180°，boot 落中位 90° |
| `RR3_HAL_GPIO_CHIP` | 十进制非负整数 | `gpio_chip`（`0`） | chardev GPIO 芯片号（`RR3_HAL_GPIO_CHIP_ENV`），`/dev/gpiochipN` |
| `RR3_HAL_GPIO_LED_LINE` | 十进制非负整数（BCM 编号） | `gpio_led_line`（`4`） | LED 线偏移（role=`led`，`rr3_gpio_line` 白名单） |
| `RR3_HAL_GPIO_RELAY_LINE` | 十进制非负整数（BCM 编号） | `gpio_relay_line`（`17`） | 继电器线偏移（role=`relay`） |
| `RR3_HAL_I2C_BUS` | 十进制非负整数 | `i2c_bus`（`1`） | INA219 总线号（`RR3_HAL_I2C_BUS_ENV`）；i2c1=GPIO2/3（树莓派硬件 I2C） |
| `RR3_HAL_INA219_ADDR` | `0x` 前缀十六进制（7-bit 域 0x08–0x77） | `ina219_addr`（`0x40`） | INA219 从地址（`RR3_HAL_INA219_ADDR_ENV`；裸写无 `0x` 不认——十进制歧义拒收） |
| `RR3_HAL_INA219_SHUNT_MOHM` | 十进制正整数（毫欧） | `ina219_shunt_mohm` | INA219 分流电阻（`RR3_HAL_INA219_SHUNT_MOHM`）；与 LSB 两件齐备才写校准（0x05），缺一电流面不可信（charging 恒 false） |
| `RR3_HAL_INA219_ILSB_UA` | 十进制正整数（微安/位） | `ina219_ilsb_ua` | INA219 电流 LSB（`RR3_HAL_INA219_ILSB_UA`） |
| `RR3_HAL_LINK_IFNAME` | 任意非空串 | `link_ifname`（`wlan0`） | NetworkManager 链路读数接口名（`RR3_HAL_LINK_IFNAME_ENV`） |
| `RR3_HAL_SPI_DEVICE` | 非空设备路径（如 `/dev/spidev0.0`） | `spi_device`（参考机 `/dev/spidev0.0`） | MAX7219 spidev 显示设备（`RR3_HAL_SPI_DEVICE_ENV`）；OLED 两键未齐时走本档 |
| `RR3_HAL_OLED_ADDR` | `0x` 前缀十六进制（7-bit 域 0x08–0x77） | `oled_addr`（参考机 `0x3c`） | SSD1306 I2C 从地址（`RR3_HAL_OLED_ADDR_ENV`）；与 `i2c_bus` 齐备走 OLED 档，缺一回落 `spi_device` |

GPIO 线偏移按 **role 泛化**：`rr3_hal_gpio_out` 的 role 参数拼键
`RR3_HAL_GPIO_<ROLE>_LINE`（`rr3_gpio_line_key`，role 只认非空 ASCII
字母数字）；线偏移白名单只认 `led` / `relay` 两档（对应描述符
`gpio_led_line` / `gpio_relay_line`），白名单外 role 无键无绑定——描述符与 env
都没给时选择面即落占位显式回错，不静默选脚（代码不内置任何板的引脚缺省）。

### esp32 档（组合档桥面，`esp32_uart.rs`）

| 键 | 取值 | 缺省 | 说明 |
|---|---|---|---|
| `RR3_HAL_PERIPH_UART` | 非空设备路径（如 `/dev/ttyAMA0`） | 描述符 `periph_uart`（组合档参考机 `/dev/ttyAMA0`）；缺 → 占位 | ESP32 外设桥 UART 路径（`RR3_HAL_PERIPH_UART`）；舵机/显示/音频采集 esp32 档共用，缺则对应面落占位 |
| `RR3_HAL_PERIPH_BAUD` | rr-ipc 波特率白名单整数 | `1500000`（`RR3_BRIDGE_BAUD`，板固件同档） | 桥面波特率覆盖（`RR3_HAL_PERIPH_BAUD`）；取值不认回落缺省 |
| `RR3_HAL_PERIPH_AXIS` | `pan` / `tilt` | `pan`（`RR3_PERIPH_AXIS_DEFAULT`） | 单轴舵机 trait ↔ 板上双轴的映射面（`RR3_HAL_PERIPH_AXIS`） |

### sim 档（e2e 注入正门，`sim.rs` 后端）

| 键 | 取值 | 缺省 | 说明 |
|---|---|---|---|
| `RR3_HAL_SIM_WAVE` | `sine` / `noise` / `silence` / `burst` | `sine` | 波形选择（`RR3_HAL_SIM_WAVE_ENV`）；`burst`=1s 正弦+1s 静音循环，VAD 周期 onset/offset |
| `RR3_HAL_SIM_DOA_DEG` | -90–90 十进制小数（负=左/正=右） | 未设不注入 | 声源方位角注入（`RR3_HAL_SIM_DOA_DEG_ENV`）；多通道采集链路才生效 |
| `RR3_HAL_SIM_BATTERY_PERCENT` | 0–100 十进制整数 | `80` | sim 电池初始电量（`RR3_HAL_SIM_BATTERY_PERCENT_ENV`） |
| `RR3_HAL_SIM_BATTERY_CHARGING` | `1` / `0` | `0` | sim 电池充电态（`RR3_HAL_SIM_BATTERY_CHARGING_ENV`） |
| `RR3_HAL_SIM_LINK_UP` | `1` / `0` | `1` | sim 链路在线态（`RR3_HAL_SIM_LINK_UP_ENV`）；e2e 断链场景正门 |
| `RR3_HAL_SIM_LINK_SSID` | 任意字符串 | `rock-sim` | sim 链路 SSID（`RR3_HAL_SIM_LINK_SSID_ENV`） |
| `RR3_HAL_SIM_LINK_RSSI` | -100 – -1 十进制整数（dBm） | `-50` | sim 链路信号强度（`RR3_HAL_SIM_LINK_RSSI_ENV`） |

注：设备节点根为构造常量（非 env）——I2C `RR3_I2C_DEV_ROOT_DEFAULT = "/dev"`
（`linux_power.rs`）、OLED `RR3_OLED_I2C_ROOT_DEFAULT = "/dev"`（`linux_oled.rs`）、
GPIO `RR3_GPIO_DEV_ROOT_DEFAULT = "/dev"`（`linux_gpio.rs`）；显示件 trait 的 linux
后端已实装（OLED/MAX7219 两档，见上表 `RR3_HAL_OLED_ADDR` / `RR3_HAL_SPI_DEVICE`）；
本表不含非 `RR3_HAL_` 前缀键（如面板口 `RR3_PANEL_ADDR`、演练口 `RR3_SIM_PANEL_ADDR`
——归各自 README）。

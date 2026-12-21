# rr-hal —— 硬件抽象层实现层

模块只见能力面 trait、不见 Linux 细节（[`architecture.md`](../../../../rock3-docs/docs-rock/architecture/architecture.md) §5）。
命名规约：trait 带 `Rr3` 前缀、方法不带，错误统一 `Rr3HalError`。

| 内容 | 位置 |
|---|---|
| 契约面在 [`rr-hal-api`](../../sdk/rr-hal-api/README.md)：同步签名 trait（名单见该 crate README，数量不手抄）、值类型与错型；本 crate 经 `pub use` 原样保住 `rr_hal::Rr3*` 路径 | `src/lib.rs` |
| 承载层数据类型：`Rr3PcmStream`（含 `rr3_pcm_duration_ms`） | `src/lib.rs` |
| 占位后端 `Rr3UnavailableSource`（能力缺失显式回 `Unsupported`，不静默退化） | `rr-hal-api` |
| 后端选择与应急覆盖键：`rr3_backend_resolve` / `rr3_audio_backend` / `rr3_servo_backend` / `rr3_display_backend`、`rr3_hal_audio_source` / `rr3_hal_audio_sink` / `rr3_hal_servo` / `rr3_hal_gpio_out` / `rr3_hal_display` / `rr3_hal_power` / `rr3_hal_rail` / `rr3_hal_link` / `rr3_hal_wifi_store` | `src/backend.rs`（子模块 `selector` / `parse` / `sink` / `acts` / `power` / `link`） |
| 物理绑定描述符：描述符为底、env 应急覆盖、缺省 fail-closed | `src/descriptor.rs` |
| sim 后端：音频波形（`sine` / `noise` / `silence` / `burst`）、虚拟麦/扬、GPIO/PWM/显示/电源/链路/配网存储内存档 | `src/sim.rs` |
| linux 后端：ALSA 音频（`alsa` feature + `target_os = "linux"` 双门）、sysfs PWM 舵机、chardev GPIO、spidev MAX7219 / I2C SSD1306 显示、I2C INA219 电源、NetworkManager 链路 | `src/linux*.rs` |
| ESP32 外设桥：舵机/显示能力帧（`esp32_uart`）与板面音频流（`esp32audio`），经 rr-ipc UART 排他开口；宿主档门 | `src/esp32_uart.rs` / `src/esp32audio.rs` |
| macOS 音频后端：CoreAudio/AudioQueue 手写绑定，仅显式 `RR3_HAL_BACKEND=mac` | `src/macaudio.rs` |
| 公共支撑：nmcli 子进程超时守护、配网凭据存储 | `src/nmcli_support.rs` / `src/provision_store.rs` |

具名后端共五路：`linux` / `sim` / `mac` / `esp32` / `placeholder`，各能力面按
`src/backend.rs` 头注与选择函数裁决（组合形态可用 `RR3_HAL_AUDIO_BACKEND` /
`RR3_HAL_SERVO_BACKEND` / `RR3_HAL_DISPLAY_BACKEND` 按能力面覆盖）。
TTS 文本到 PCM 的合成属模块侧（rr3-interact），不进 HAL。各后端今天能不能过真机验证、缺哪一手，
唯一落点是
[`rock3-docs/status.md`](../../../../rock3-docs/docs-closed/status.md)。测试条数只登记在
[`rock3-docs/process/conventions.md`](../../../../rock3-docs/docs-closed/process/conventions.md) §2。

容器/无板验证边界：`ci/platform/hw-shim-smoke.sh` 的 LD_PRELOAD 垫片只覆盖
GPIO chardev 与 I2C INA219 的 ioctl/IO 序列；PWM sysfs 用临时目录假树单测。
ALSA、spidev MAX7219、I2C SSD1306、ESP32 桥、macOS AudioQueue 的真件行为仍需
对应宿主/真板补证，本仓不把垫片覆盖当作真机证据。

反射环（1k–10kHz 电机 FOC/PID）**不进这些 trait**，留在 rr3-act 进程内（ADR-0007 裁定 1）。

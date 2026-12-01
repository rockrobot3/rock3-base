# rr-hal-api

能力面契约（no_std，ADR-0018 修订 1 ③，0.0.5 批I F1）：件 ↔ 硬件的唯一契约面。

- 12 trait **同步签名**（`Rr3GpioOut` / `Rr3PwmServo` / `Rr3Actuator` / `Rr3AudioSource` / `Rr3AudioSink` / `Rr3Power` / `Rr3Rail` / `Rr3Link` / `Rr3Display` / `Rr3Sensor` / `Rr3DigitalIn` / `Rr3Store`），去 `Send + Sync`，写 `&mut self`、读 `&self`。批N3 起 `Rr3Sensor` / `Rr3DigitalIn` 为**契约面先行**（无实现件——件一 `Rr3Actuator` 先例），两半边缺口在能力面立户（全案 §3.5 家族 E）；`Rr3Rail` 是能源轨面（第七位供给），`Rr3Store` 是持久化面，`Rr3Actuator` 是执行件先例。**2026-12-01 批501 订正**：本行此前写"9 trait"且列表只九项，实数 12（`grep -rc 'pub trait ' src/`）。
- 值类型去 `String`/`Vec`（core-only）：`Rr3SsidText`（定长 32 octets）、`Rr3ErrText`（定长 128 字节错误文案）、`read`/`write` 走借用切片。
- 占位后端 `Rr3UnavailableSource`：能力缺失显式回 `Unsupported`，不静默退化。
- 实现层在 [`rr-hal`](../rr-hal)（Linux/sim 后端），对外路径由其 re-export 保持；契约名不落地两份。
- 禁词执法：本 crate 属机制核面（⑦-a 扫描面 + xtensa 编译门两处清单，C8）。

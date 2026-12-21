# rock3-base/runtime —— 基座 Rust workspace

在此目录执行 `cargo check --workspace` / `cargo test --workspace`。

crate 按依赖方向分六层（[ADR-0034](../../rock3-docs/docs-closed/process/adr/ADR-0034-目录标准化-叶子仓内部结构与命名.md)
裁定 2），层与成员的机器可读真值是 [`../layers.toml`](../layers.toml)：

| 层 | crate | 职责 |
|---|---|---|
| `protocols/` | `rr-ipc` | A-IPC 字节层：128B 定长消息头编解码、payload 类型前缀、帧读写与传输路径常量 |
| `protocols/` | `rr-bus-api` | 总线 API 面：主题匹配、QoS、回压等总线语义的契约类型 |
| `protocols/` | `rr-ota` | 升级"双轨"的类型形状：整镜像 A/B 与模块级 staging |
| `protocols/` | `rr-periph-proto` | ESP32 外设帧面协议共享层：task 位形/主题/magic/请求应答组帧解析（宿主与固件双向复用，零 esp-idf 依赖） |
| `kernel/` | `rr-mech` | 机制核切片：控制原语与安全核（`no_std` 纯计算，ADR-0018 裁定 5；自 `rr-core::control` 下沉） |
| `kernel/` | `rr-core` | 内核公共面：no_std 可达的运行时原语与错误类型 |
| `kernel/` | `rr-bus` | 总线客户端的落点（主题匹配订阅、QoS、回压）；现为总线常量层（广播/任务号/优先级窗口） |
| `mechanisms/` | `rr-intent-mech` | 文本规则机制核：意图动作 + 唤醒门控（`no_std`、零依赖，Pi/MCU 共用） |
| `mechanisms/` | `rr-audio-mech` | 语音机制核：VAD 边沿、双麦 TDOA 判向、多通道下混、WAV 头（`no_std` + alloc，零平台依赖） |
| `mechanisms/` | `rr-cloud-proto` | 云对话协议机制核：ASR multipart / LLM / TTS 请求体与应答解析、重试判据（`no_std` + alloc，零 IO） |
| `mechanisms/` | `rr-autonomy` | 自治运行核：六任务表、心跳监督、固定栅格看门狗与健康快照（`no_std`，零 IO） |
| `platform/` | `rr-hal` | 硬件能力 trait + 数据类型 + 占位后端；具名后端有哪几路、各路由什么承载，以 `src/backend.rs` 的后端表为准，本表不复述 |
| `sdk/` | `rr-hal-api` | 能力面契约（`no_std`）：trait 同步签名 + 值类型 + 错型（ADR-0018 修订 1 ③）——件 ↔ 硬件的唯一契约面，单元只许直依本 crate（门 ⑨-w）；trait 名单见 crate 内 README，数量不手抄 |
| `sdk/` | `rr3mod` | 模块公共骨架（0.0.8 W-A 批0）：bootstrap 收敛序列 / serve 主循环骨架 / Dispatcher 注册面——只编排不重写，总线语义真值在 rr-bus-api / rr-core / rr-ipc；六消费方同批改（0.0.8 方案 §5）。批974 起 serve 主循环的静默排空帧带计数（`frame_skip_opcode`/`frame_skip_body` 随心跳上行，rrd 按 `rr3.ctl.counters` 聚合；对端异常时"模块没消息"有账可查）+ `Rr3BusClient::rr3_counter_snap` 生命周期累计快照读口 |
| `services/` | `rrd` | 主守护进程装配层（supervisor / health / config），事件总线的宿主：CLI 参数、主题装载、manifest 运行期事实、装配单/在册表、上行 RPC、UDS 监听与连接处理 |
| `services/` | `rr-registry` | manifest 字段字典与校验器、主题注册表 `Rr3TopicSet`、依赖仲裁与装配链契约表——rrd 与 rr3-mkmod 共用 |
| `services/` | `rrd-testkit` | rrd 集成测试支撑件（真子进程 + 裸 UDS 客户端夹具）；只被 rrd 的 dev-dependency 消费，不进发布面 |

每个 crate 内部的文件级事实见各自 `README.md`；**做到哪一步、还缺哪一手不写在 README**，
唯一落点 [`rock3-docs/status.md`](../../rock3-docs/docs-closed/status.md)。测试条数只登记在
[`rock3-docs/process/conventions.md`](../../rock3-docs/docs-closed/process/conventions.md) §2。

依赖预算：`[workspace.dependencies]` 只声明 `toml` 与 `serde_json`，不引入
tokio/regex/nix/mio；各 crate 在自身 `Cargo.toml` 按需取用——`toml` → rr-registry /
rrd / rr-hal / rr-bus-api，`serde_json` → rr-ipc / rr-core / rr-bus-api / rr-periph-proto /
rr3mod / rr-hal / rrd（rr-cloud-proto 用 `default-features = false` 的 alloc 档）。
路径依赖：`rr-bus` → `rr-core`；`rrd` → `rr-ipc` / `rr-registry` / `rr-bus` / `rr-hal-api`
（不直依 `rr-hal`）；`rr-bus-api` / `rr3mod` 等各自出边见其 Cargo.toml，秩表见 `layers.toml`。例外：`alsa = "0.9"` 是 rr-hal 的**目标门控可选依赖**
（`cfg(target_os = "linux")` + feature `alsa` 才编译，配 `RR3_HAL_ALSA_DEVICE`），
主机 CI（macOS）不触碰；`libc = "0.2"` 是 rr-hal 与 rrd 的直接依赖，只作系统调用
薄壳（ioctl / socket / fcntl / 权限 / 信号），不作通用 libc 入口扩散；rr-ota 的
`ed25519-dalek` / `sha2` 只服务签名与摘要校验。

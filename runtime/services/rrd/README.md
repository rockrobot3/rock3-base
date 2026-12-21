# rrd —— 基座主守护进程（装配层）

装配 `rr-ipc` + `rr-registry` + `rr-bus`（Cargo path 依赖，另消费契约面 `rr-hal-api`，
不直依 `rr-hal`）的守护进程落点：supervisor / health / config，事件总线的宿主
（[`architecture.md`](../../../../rock3-docs/docs-rock/architecture/architecture.md)
§6 与 §7.1 启动链；急停/限位/低电保护这类安全兜底**不经 brain 直接在 rrd 执行**，语义见同档 §7.3）。

拆成 **lib + bin**：纯逻辑全部在 `src/lib.rs` 声明的模块里（bin 里的模块对外不可见，
集成测试引用不到），`src/main.rs` 只做"解析 → 装载 → 打印横幅 → 平台门 → 把主循环交棒 daemon"。
同包另有 `sim_peer`（测试夹具）与 `axis_write`（执行件档案写口）两个 bin。

## 模块边界

**平台无关（跨平台编译与单测）**

| 文件/目录 | 内容 |
|---|---|
| `src/cli.rs` | `rr3_cli_parse` / `rr3_cli_parse_with_env`：命令行参数与 `RrdConfig` 的默认值注入 |
| `src/topics_load.rs` | 所有权表装载：`rock3-contracts/messaging/topics.toml` 全集 + 仅测试用的叠加层，两条路径都在装载入口内规范化（`rr3_topics_load` / `rr3_topics_absolute_path` / `rr3_topics_reserved`） |
| `src/manifest.rs` | 运行期事实的读取与入口校验：`Rr3ManifestFacts`、`rr3_manifest_facts_from_text`、`rr3_manifest_entry_is_absolute` |
| `src/profile.rs`（`parse/` · `model.rs` · `boot/`）· `profile_checks.rs` · `profile_edit.rs` · `profile_pins.rs` | 装配单装载、九查校验、文本手术与引脚能力/占用判定 |
| `src/registry.rs`（`model.rs` · `view.rs` · `lifecycle/`） | 在册表 `RrdRegistry`：注册、心跳、到期判活、死亡记账与重启计划、扇出、快照，以及发布归属判定 |
| `src/rpc.rs` | 上行 JSON-RPC 的方法白名单、参数校验、应答形状与错误码映射 |
| `src/topics_load.rs` · `src/wiring.rs` · `src/probe.rs` · `src/assembly.rs`（`render.rs`） | 主题装载、接线档、硬件在位探测、装配快照与 `rr3.ctl.wiring` 渲染 |
| `src/axis.rs` · `src/axis_write.rs` · `src/domain_write.rs` · `src/contracts.rs` · `src/counters.rs` · `src/read.rs` | 轴档案装载/写入、策略量写口、契约完整性记账、运维计数聚合、带帽读取入口 |
| `src/log/mod.rs` · `src/log/sink.rs` · `src/period.rs` | 日志环与落盘、周期摘要窗口 |
| `src/lib.rs` | 上述模块声明 + 根导出：`rr3_banner`、`RRD_UNSUPPORTED`、`rr3_build_version` 等 |

**Unix 专有（整体 `#[cfg(unix)]`）**

| 文件/目录 | 内容 |
|---|---|
| `src/conn.rs`（`handshake` / `ctl` / `publish` / `beat` / `route` / `read` / `reply` / `peer` 等） | UDS 单连接服务：首帧注册握手、控制旁支（含 `ctl.ota` 委托 `rr3-ota-ctl`）、发布转发与上行分发；每连接 **2 条线程 + 2 个 fd** |
| `src/daemon.rs`（`run` / `runtime` / `task` / `tick` / `boot` / `ctl` / `miss` / `notify`） | UDS 监听与 accept 循环、boot 队列、**全进程唯一**的 watchdog 线程、`counters-term-flush` 与一次性 boot 未注册点名线程 |
| `src/supervisor.rs`（`spawn` / `reap` / `schedule` / `children` / `counts` / `job` / `note` / `peer_auth` / `unit_log`） | spawn/重启唯一执行者：单执行线程串行收尸、退避与重启 |

依赖方向：`cli` / `read` / `topics_load` / `manifest` 为低层；`profile` 消费 `rr-registry`
契约表；`registry` 只碰状态机不碰线程/spawn；`daemon` / `supervisor` / `conn` 在其上编排，
不反向被纯逻辑模块引用（Unix 专属模块不得渗入平台无关模块）。

**接口字面量不在本文件复述**：启动参数与默认值、横幅、退出码见
[`rock3-docs/reference/rrd-cli.md`](../../../../rock3-docs/docs-closed/reference/rrd-cli.md)；上行三方法、错误码表与
发布面处理序见 [`rock3-docs/reference/rrd-rpc.md`](../../../../rock3-docs/docs-closed/reference/rrd-rpc.md)；阶段机、
常量表、四道归属门与重启退避见 [`rock3-docs/reference/rrd-registry.md`](../../../../rock3-docs/docs-closed/reference/rrd-registry.md)。
主题与 kind 的事实源是 [`rock3-contracts/messaging/topics.toml`](../../../../rock3-contracts/messaging/topics.toml)。

**进度也不在本文件复述**：哪一条能力接到了线上、模块 spawn/重启执行还缺哪一手，
唯一落点 [`rock3-docs/status.md`](../../../../rock3-docs/docs-closed/status.md)；测试条数只登记在
[`rock3-docs/process/conventions.md`](../../../../rock3-docs/docs-closed/process/conventions.md) §2。
本 crate 真正跑起来只在 Unix 上；非 Unix 平台启动即打印 `RRD_UNSUPPORTED` 并以非 0 退出，
绝不假称可跑（退出码的字面值见 `rock3-docs/reference/rrd-cli.md`）。

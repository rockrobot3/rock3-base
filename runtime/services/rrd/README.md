# rrd —— 基座主守护进程（装配层）

装配 `rr-ipc` + `rr-registry` + `rr-bus`（Cargo path 依赖）的守护进程落点：supervisor /
health / config，事件总线的宿主（[`architecture.md`](../../../../rock3-docs/docs-rock/architecture/architecture.md)
§6 与 §7.1 启动链；急停/限位/低电保护这类安全兜底**不经 brain 直接在 rrd 执行**，语义见同档 §7.3）。

拆成 **lib + bin**：纯逻辑全部在 `src/lib.rs` 声明的那几个模块里（bin 里的模块对外不可见，
集成测试引用不到），`src/main.rs` 只做"解析 → 装载 → 打印横幅 → 平台门 → 把主循环交棒 daemon"。

| 文件 | 内容 |
|---|---|
| `src/cli.rs` | `rr3_cli_parse` / `rr3_cli_parse_with_env`：命令行参数与 `RrdConfig` 的默认值注入 |
| `src/topics_load.rs` | 所有权表装载：`rock3-contracts/messaging/topics.toml` 全集 + 仅测试用的叠加层，两条路径都在装载入口内规范化（`rr3_topics_load` / `rr3_topics_absolute_path` / `rr3_topics_reserved`） |
| `src/manifest.rs` | 运行期事实的读取与入口校验：`Rr3ManifestFacts`、`rr3_manifest_facts_from_text`、`rr3_manifest_entry_is_absolute` |
| `src/registry.rs` | 在册表 `RrdRegistry`：注册、心跳、到期判活、死亡记账与重启计划、扇出、快照，以及发布归属判定 |
| `src/rpc.rs` | 上行 JSON-RPC 的方法白名单、参数校验、应答形状与错误码映射 |
| `src/conn.rs` · `src/daemon.rs` | **整体 `#[cfg(unix)]`**：UDS 监听与 accept 循环、每连接 **2 条线程 + 2 个 fd**（accept 处 spawn 的 reader 线程 + `conn.rs` 为同一条连接 spawn 的 writer 线程与它那份 `try_clone`，连接账见 `daemon.rs` 模块 doc），外加**全进程唯一**的 watchdog 线程（`rr3_spawn_watchdog`：按 tick 扫到期、判死、在锁外广播 `failed`），以及注册握手、上行分发与发布转发；`daemon/miss.rs` 另起**一次性**「boot 未注册点名」线程（宽限 = `--pre-register-timeout-ms`＋2s，把 `owned` 但不在册的模块名一次列全并给出 per-unit 日志目录，批508/509） |
| `src/lib.rs` | 上述模块声明 + 两个字面量：`rr3_banner` 与 `RRD_UNSUPPORTED` |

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

# rr-bus —— 总线语义常量 re-export 层

总线主题匹配、QoS、回压与客户端承载面已迁 [`rr-bus-api`](../../protocols/rr-bus-api/Cargo.toml)
（架构见 [`architecture.md`](../../../../rock3-docs/docs-rock/architecture/architecture.md) §6）。
本 crate 只依赖 `rr-core`（Cargo path 依赖），把 `rr-core` 的总线语义常量与组帧入口
原样 re-export，保持 `rrd`/tools 既有 `use rr_bus::…` 路径不变。

| 再导出项 | 含义 |
|---|---|
| `RR3_BROADCAST_DST_TASK` | 广播目标（A-IPC 标准 dst_task=0），只用于 rrd 的下行广播与发布转发 |
| `RR3_TASK_RRD` | rrd 自己的 task 号（`1`）：上行帧的 `dst_task` 必须是它 |
| `RR3_TASK_FIRST_MODULE` | 模块 task 分配池的起点（`2`）——0 与 1 保留，三段号互不重叠 |
| `RR3_TOPIC_SEP` | 主题分隔符 `/` |
| `RR3_PRIORITY_MIN/MAX` | EVENT 优先级窗口，**占位值**（落在常量注释自己声明的 0..=139 带内）：没有任何契约/ADR 定义过该区间，语义随调度 ADR 定稿后替换 |
| `RR3_BUS_CONTRACT_VERSION` | 契约 schema 版本（真值在 rr-ipc，经 rr-core 透传） |
| `rr3_event_compose` / `rr3_frame_compose` / `rr3_task_kind` / `Rr3TaskKind` | 事件/帧组装与 task 分类入口 |
| `RR3_METHOD_CALL` / `RR3_PAYLOAD_*` / `RR3_TRACE_ID_DIRECT` | 方法名、载荷类型与直连 trace_id 常量 |

总线运行时（UDS 客户端、订阅分发、与 rrd 的握手回显）在 `rr-bus-api::client`，到哪一步属实况，唯一落点
[`rock3-docs/status.md`](../../../../rock3-docs/docs-closed/status.md)；测试条数只登记在
[`rock3-docs/process/conventions.md`](../../../../rock3-docs/docs-closed/process/conventions.md) §2，本文件不抄数字。

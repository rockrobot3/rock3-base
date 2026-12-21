# rr-registry —— manifest 与主题注册表校验器

[SC] 契约层的消费方：字段契约 `src/module.schema.toml`（编译期内嵌）与
[`rock3-contracts/messaging/topics.toml`](../../../../rock3-contracts/messaging/topics.toml)（主题所有权）的**校验实现**。

| 文件/目录 | 内容 |
|---|---|
| `schema.rs` | 加载 `module.schema.toml`，导出 `Rr3FieldSpec`、字段查询与规则列表（`rr3_field_specs` / `rr3_rule_list` / `rr3_get_by_path`）；`RR3_MANIFEST_SCHEMA_VERSION=1`（与信封契约的 `x-schema-version` 是两套键） |
| `topics.rs` | `Rr3TopicSet`（由 `rr3_topic_parse` 从 topics.toml 文本构造）与其访问器 `rr3_topic_contains` / `rr3_topic_owner` / `rr3_topic_kind` / `rr3_topic_names` / `rr3_topic_is_empty` / `rr3_topic_merge` / `rr3_topic_check`（后者强制"主题首段 == 登记的 owner"） |
| `depends.rs` | 跨 manifest 依赖仲裁（ADR-0009）：`rr3_depends_parse`（提取 name / provides / depends.required / start_priority）、`rr3_boot_order` 与 `rr3_plan_boot`（可满足性 + Kahn 拓扑序，层内 `start_priority` 升序；环拒整批、能力不可满足逐条点名）。单件校验看不到全集，"未知能力"判定只在这里做 |
| `validate/` | 校验入口已拆目录：`manifest.rs`（`rr3_manifest_gate` 按路径、`rr3_manifest_chk` 按文本，注册握手走这条）、`report.rs`（`Rr3ValidationReport`）、`rules.rs`（`rr3_registry_check` 单条规则执行）、`topics.rs`（`rr3_topics_chk` 前缀归属、`rr3_topics_owners` / `rr3_topics_names`）、`manifest/unknown.rs`（未知键点名） |
| `assemble.rs` / `composite.rs` | 装配清单与组合件清单的形状契约、注入缺校验（ADR-0019） |
| `atom.rs` / `devices.rs` / `platform.rs` / `roles.rs` / `slots.rs` | atom manifest、器件/平台/角色/能力格位契约表的装载与形状检查 |
| `read.rs` | 契约文本带帽读取（不反向依赖运行时 crate） |

调用方实况：`rr3-mkmod` 的生成自检、本 crate `tests/contract.rs`（schema 校验 + 注册表形状 pin），
以及 **rrd 的注册握手、发布判定与装配链**——`conn/handshake.rs` 用 `rr3_manifest_chk` 决定要不要
让这条连接进在册表，`registry` 发布面拿 `Rr3TopicSet` 判在册与 owner，`daemon/task.rs` 用
`rr3_plan_boot` 排启动序，`profile` 装载链消费 `assemble` / `platform` / `devices` / `roles` / `slots`
（职责与顺序见
[`architecture.md`](../../../../rock3-docs/docs-rock/architecture/architecture.md) §6.3；接到哪一段属实况，见
[`rock3-docs/status.md`](../../../../rock3-docs/docs-closed/status.md)）。
主题与 kind 的清单本身不在这里复述，事实源是
[`rock3-contracts/messaging/topics.toml`](../../../../rock3-contracts/messaging/topics.toml)。

测试：`cargo test -p rr-registry`；契约用例由 check.sh 的 ②/③ 点名执行，
**条数只登记在 [`rock3-docs/process/conventions.md`](../../../../rock3-docs/docs-closed/process/conventions.md) §2**。

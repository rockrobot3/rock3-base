# rr-ota —— 升级通道（双轨）

本 crate 交出"双轨"的**类型形状**（ADR-0007 决策二：整镜像 A/B 与模块级更新各一条轨道）
与升级链的判定/改写逻辑；`rr3-ota-ctl` 与 `rrd` 的 `ctl.ota` 消费它。
各能力接到哪一步属实况，唯一落点
[`rock3-docs/status.md`](../../../../rock3-docs/docs-closed/status.md)，本文件不记进度。

| 类型/常量/模块 | 含义 |
|---|---|
| `Rr3Slot { SlotA, SlotB, Factory }` + `rr3_slot_peer` / `rr3_slot_label` / `rr3_slot_from_label` | 整镜像 A/B 与出厂槽位（Factory 的对侧仍是自己）；标签 `rr_a` / `rr_b` / `rr_factory` 由此函数单点产出 |
| `Rr3SlotState { Active, Staged, Idle, Corrupt }` | 槽位状态机；Corrupt = 校验失败的自动回滚候选 |
| `RR3_OTA_SLOT_NAMES = ["rr_a","rr_b"]` | 与 `rock3-base/os/buildroot/board/radxa-zero3/genimage.cfg` 的分区标签逐字一致（include_str 守护用例钉死，改动任一侧即红） |
| `RR3_OTA_STAGING_PARTITION = "rr_staging"` | 模块级更新的 staging 分区标签——布局现在即预留 |
| `bootconf` | extlinux.conf 的 `root=LABEL` 改写判定与原子落盘逻辑 |
| `bootenv` | U-Boot raw env 解析/渲染（CRC32）、`fw_env.config` 解析、回滚链 `rr3_rollback_arm` / `rr3_rollback_ok` 与单写者锁 |
| `slot` | A/B 槽位设备解析、对侧槽写入与回读摘要核对（生产面只收块设备） |
| `sign` | ADR-0026 严格行式 manifest、Ed25519 分离式签名、公钥分发与镜像摘要核对 |

标签的**唯一事实源在本 crate 的代码里**，`rock3-base/ota/` 的布局文档与 `rr3-ota-ctl` 都引用那份常量、
不重抄。测试：`cargo test -p rr-ota`（由 check.sh 的 ①b 覆盖），
条数只登记在 [`rock3-docs/process/conventions.md`](../../../../rock3-docs/docs-closed/process/conventions.md) §2。

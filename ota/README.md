# rock3-base/ota —— OTA 槽位与升级 CLI

本目录只有一个工程：

    rr3-ota-ctl/   ← bin rr3-ota-ctl（独立 Rust 工程）

分区集合、两条更新轨道、切换与回滚链、断电安全约束见
[rock3-docs/design/分区布局与OTA槽位.md](../../rock3-docs/docs-closed/design/分区布局与OTA槽位.md)。

标签的**唯一事实源在代码里**：`rock3-base/runtime/protocols/rr-ota/src/lib.rs` 的
`Rr3Slot::rr3_slot_label` 与 `RR3_OTA_SLOT_NAMES` / `RR3_OTA_STAGING_PARTITION`。
文档与 CLI 都引用那份常量而不重抄，所以"文档说 rr_a、代码用 rr_x"这种分家
在结构上不可能发生；`cargo test -p rr-ota` 的用例把标签、对合律与
genimage.cfg / extlinux.conf 真工件逐字钉死（条数只登记在
[`rock3-docs/process/conventions.md`](../../rock3-docs/docs-closed/process/conventions.md) §2）。

    cargo run -q --manifest-path rock3-base/ota/rr3-ota-ctl/Cargo.toml --bin rr3-ota-ctl -- slots
    # rr_a peer=rr_b / rr_b peer=rr_a / rr_factory peer=rr_factory / rr_staging (模块级暂存，无对侧)

CLI 在册子命令（判定与改写逻辑在 `rr-ota`，CLI 只做参数解析与落盘/子进程编排，
写命令必须显式给路径或 `--confirm`，不缺省碰任何路径）：

| 子命令 | 能力 | 真值模块 |
|---|---|---|
| `slots` | 只读打印槽位与对合 | `rr-ota` |
| `switch` / `factory` | 改 extlinux.conf 的 `root=LABEL`（原子落盘） | `rr-ota::bootconf` |
| `rollback arm` / `rollback ok` | U-Boot raw env 回滚链四变量上膛/解除（持 `.lock` 单写者） | `rr-ota::bootenv` |
| `keypub` / `manifest` / `sign` / `verify` / `install` | Ed25519 分离式签名、严格验签与普通文件 staging 安装 | `rr-ota::sign` |
| `upgrade` | 验签 → 写对侧槽+回读 → 上膛 → 切引导（标准序，需 `--confirm`） | `rr-ota::slot` + `bootenv` + `bootconf` |
| `fetch` / `online-upgrade` | 按规范名下载并验签落盘 / 下载→验签→标准四步升级 | `rr-ota::sign` + `slot`/`bootenv`/`bootconf` |

引导配置改写（`rr-ota::bootconf`）：`switch` 把 `append root=LABEL=rr_X` 行改到
rr_a/rr_b 做持久切换；`factory` 切到 `rr_factory` 做一次性引导（出厂恢复环境自带
回切职责，rr_factory 分区本体永不写入）。一切落盘走"读 → 改写 → 同目录临时文件 →
rename"（同文件系统原子，断电只得到旧文本或新文本）。

U-Boot 环境变量写侧（`rr-ota::bootenv`）：raw env 的 CRC32 校验/渲染、`fw_env.config`
解析、回滚链四变量（`bootcount` / `bootlimit` / `altbootcmd` / `upgrade_available`）
状态迁移主机可测；跨进程非阻塞 flock 单写者。槽位写入（`rr-ota::slot`）只写对侧
A/B 槽、拒绝 `rr_factory`、流式写入并回读摘要核对；生产面只接受块设备，普通文件
顶替仅限非生产构建 + 显式测试旗标。

在线入口：`rrd` 的 `rr3.ctl.ota` 做参数白名单与信任表校验后，无 shell 委托
`rr3-ota-ctl online-upgrade`，验签/写槽/上膛/切引导的真值单点仍在 `rr-ota` + 本 CLI。

边界（诚实口径）：本机可验证的是文件级逻辑、夹具与主机面测试；真板上的块设备写入、
U-Boot 实际加载回滚链与板上核验项清单见
[分区布局与OTA槽位.md](../../rock3-docs/docs-closed/design/分区布局与OTA槽位.md) 增补段，需真板补证。
容量不在本目录冻结（本机无 Buildroot 与板子，凭想象写下的 size 是最贵的那种错误）。

## OTA 制品签名（ADR-0026，主机面已实装）

升级制品必须带签字清单；未签名、签名不符、目标平台/板型不符、镜像摘要不符
一律在写入前拒。签名是分离式的：签名覆盖 manifest 原始字节，manifest 内的
`bytes`/`sha256` 约束镜像本体。

    # 1. 私钥只放离线/CI Secret：32 字节种子的 64 位十六进制，unix 权限必须 0600
    rr3-ota-ctl keypub --key-file sign.key --out-pub ota/keys/<key_id>.pub

    # 2. 生成 manifest（sha256/bytes/key_id 由工具计算）
    rr3-ota-ctl manifest --image rr3-rootfs-rk3566-0.0.8.img \
        --platform rk3566 --board radxa-zero3 --version 0.0.8 \
        --key-file sign.key --out rr3-ota.manifest

    # 3. 签名（manifest.key_id 必须与私钥派生值一致）
    rr3-ota-ctl sign --manifest rr3-ota.manifest --key-file sign.key \
        --sig-out rr3-ota.sig

    # 4. 写入前验签：目标兼容 + 可选降级门 + 镜像摘要核对
    rr3-ota-ctl verify --manifest rr3-ota.manifest --sig rr3-ota.sig \
        --pub-dir ota/keys --image rr3-rootfs-rk3566-0.0.8.img \
        --platform rk3566 --board radxa-zero3 --current-version 0.0.7

    # 5. 验签后装到普通文件 staging 目标（块设备槽位走 upgrade）
    rr3-ota-ctl install --manifest rr3-ota.manifest --sig rr3-ota.sig \
        --pub-dir ota/keys --image rr3-rootfs-rk3566-0.0.8.img \
        --target /var/lib/rr3/staging/rr3-rootfs.img --confirm \
        --platform rk3566 --board radxa-zero3 --current-version 0.0.7

`--pub-dir` 按 manifest 的 `key_id` 查 `<key_id>.pub`；单文件场景用 `--pub`，
两者必须二选一。

边界：`verify` 只读，不写任何槽位；`install` 只接受**普通文件**目标，
先验签、再临时件复核、fsync 临时件、rename、fsync 父目录；块设备/槽位写入走
`upgrade`，在线下载走 `fetch` / `online-upgrade`（rrd 的 `rr3.ctl.ota` 委托它）。
公钥按 `ota/keys/<key_id>.pub` 随安装树只读分发，私钥永不进镜像、仓库与设备。
文法与信任模型见
[ADR-0026](../../rock3-docs/docs-closed/process/adr/ADR-0026-OTA镜像签名与验签链.md)。

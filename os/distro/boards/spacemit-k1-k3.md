# 上板笔记：进迭时空（SpacemiT K1 / K3，RISC-V）

- **状态**：**待硬件（无真板）**。本文件是 K1/K3 接入清单与现状对照，不是实测回执；
  真板证据未取得前，任何"已通过"结论都不成立。K1 保持**演练实例**；K3 为
  **骨架/演练实例**（S31 立册），两者分账。
- **目标机型**：`riscv64gc-unknown-linux-gnu`（gnu 档，apt 交叉 gcc + QEMU）；
  `mode = gnu`、`assert = any`、`extra = with-brain`。
- **关联**：[ADR-0013](../../../../rock3-docs/docs-closed/process/adr/ADR-0013-OS双轨-发行版快路与Buildroot保底.md) ·
  [ADR-0018](../../../../rock3-docs/docs-closed/process/adr/ADR-0018-跨操作系统移植-机制核与主承载层分离.md) ·
  [RK3566 平台册](rk3566-zero3.md)（同形状参照） ·
  [hardware 说明](../../../../rock3-hardware/README.md) ·
  [profiles 说明](../../../../rock3-profiles/README.md)

## 0. CI 可验 vs 真板待验分账（S33；K1/K3 共用 riscv64 通用腿）

### 0.1 当前能在 CI 里跑到的三段（通用 riscv64 腿）

```bash
# ① 交叉编译 + 目标 ISA 真执行（platforms / cross 的 riscv64 腿）
bash ci/platform/cross-artifacts.sh riscv64gc-unknown-linux-gnu \
  "RISC-V" any with-brain
# ② 运行镜像构建门：交叉产物 → stage → QEMU 两段冒烟（platforms / riscv-image）
bash rock3-tools/deploy/build-riscv-image.sh
# ③ 发布腿（tag 窗，publish / build-riscv64）：同一脚本的推送档
bash rock3-tools/deploy/build-riscv-image.sh --push
```

三段的判据都在脚本内：① 七件产物 + ELF 架构断言 + 目标 ISA 用法输出；② 镜像文件面
（装机树/三件入口/模块清单）与 QEMU 运行面两段；③ 单架构清单推 ghcr（`--push` 只
多推送一步，构建与冒烟与 ② 同源）。**QEMU 冒烟不替代真板启动**——它只证明镜像能
在其目标 ISA 上解包并跑起入口，不证明板上引导、分区与器件。**这三条通用腿不读
K1/K3 芯片表，不构成 K1/K3 芯片覆盖**；真实消费面：K1 在 gate conventions
（`rr-registry` 契约测试 + `rrd` 装载 drill），K3 在 platforms / `k3-profile`（S32）
加 gate conventions 兜底。

### 0.2 五族分账中的 K1/K3 两栏

| 芯片 | CI 标准环境可验面（构建/结构/QEMU/原生 runner/干跑） | 真板待验面（启动/串口/外设/分区/OTA/功耗/时序） | 敞口/归属 |
|---|---|---|---|
| 进迭时空 K1 | gate conventions 真实消费 `spacemit-k1` 表/装配档（①b 全量测试 + ② rr-registry 契约 + rrd 装载 drill）；通用 riscv64 腿（`cross-artifacts` 七件+ELF+ISA 冒烟、`riscv-image` QEMU 两段、`publish` build-riscv64、`ipct003` 编译期对拍）不读 K1 表、不构成芯片覆盖 | 真板启动/引导链（U-Boot/OpenSBI）、串口日志、外设取值与绑定实录、分区/安装链、M2/M5/M6 验收、功耗/时序全部待硬件 | K1 骨架转实或登记未覆盖归 S15 纪律（尾单，不占敞口编号）；不新增编号 |
| 进迭时空 K3 | platforms / `k3-profile`（S32）跑 `soc-profile-check.sh` 的 `spacemit_k3_shape` + `spacemit_k3_drill`，真实读 `spacemit-k3` 表/装配档；gate conventions 兜底；通用 riscv64 腿不读 K3 表、不构成 K3 覆盖；RVA23 向量/AI 未验（另列可选官方工具链/Bianbu 3.x） | 真板启动/串口/外设/分区/OTA/功耗/时序全部待硬件；外设键全待器件；引导链与分区布局未定 | 到货按 S15 同纪律；不新增编号 |

## 1. K1 分节（保持演练实例）

### 1.1 现状

| 面 | 现状 | 说明 |
|---|---|---|
| `rock3-hardware/soc/spacemit-k1.toml` | 已建（演练实例） | Linux 词形同构 + 全待器件标注，构造面显式空表 |
| `rock3-profiles/reference/spacemit-k1.toml` | 已建（演练实例） | host 档，`chip = "spacemit-k1"`；格位面只走软件层 cognition 四格，brain 单模块 |
| `rock3-hardware/machines/spacemit-k1.toml` + `harnesses/spacemit-k1-wiring.toml` | 已建（演练实例） | 电源主干一条 J0；位号/线序/额定全为声明预算位 |
| `rock3-hardware/boards/spacemit-k1.toml` | 已建（演练位） | 板卡型号未定，以平台名登记；连接器/轨源待实录 |
| 平台册（本文件 §1） | 已建 | K1 独立分节；真板证据逐段替换"待取证" |

### 1.2 缺口

1. 外设取值全待器件：控制器实机编号、通道上界、`adc_pins` / `input_only_pins` /
   `no_open_drain` 均无真板实录；表值 `channels = 1` 只是"本表在册最小可用"口径。
2. 真板引导链（U-Boot/OpenSBI 版本）与分区布局未定：是否复用
   `rock3-docs/docs-closed/design/分区布局与OTA槽位.md` 的 A/B 槽位设计待定。
3. 绑定实录与 `[[pin]]` 扩充、`boards/spacemit-k1.toml` 按实录更名未做。
4. `build-riscv-image.sh` 的 QEMU 冒烟只证目标 ISA 可执行；板上真实启动、串口
   日志、器件读数均无证据。

### 1.3 到货清单（按 RK3566 册同形状执行）

1. **构建**：`cross-artifacts.sh` 的 riscv64 腿先在本板工具链下复跑一遍（真板
   glibc/gcc 版本可能与 CI 交叉工具链不同，`assert=any` 只保证可执行不保证版本）。
2. **镜像 / 安装二选一**：发行版快路（`install-bundle.sh` 装版本化 bundle）与
   出厂轨（若该板进 Buildroot 轨，需另建 defconfig 与板级目录）——二选一写进
   本册，不自相矛盾。
3. **烧录/启动**：SD 卡或 eMMC 的写入方式、串口参数（波特率/引脚）、引导链
   （U-Boot/OpenSBI 版本）——真板实测后回填，未测前留空。
4. **起链**：`rr3-ctl status / health / counters / wiring` 四查（与 RK3566 册 §2 同
   命令），失败按日志首行定位（`拒绝 boot` / `拒绝启动` / `装载门` / `Unsupported`）。
5. **验收**：至少覆盖 M2（rrd 起六模块）、M5（真件读数/动作）、M6（OTA 槽位切换）
   三类；每类证据落 `rock3-docs/evidence/`，不拿 QEMU 输出充当板上证据。

## 2. K3 分节（骨架/演练实例，S31 立册）

### 2.1 现状与官方事实

K3 数据面五件已立为**骨架/演练实例**（2026-12-20）：平台表
`rock3-hardware/soc/spacemit-k3.toml`、装配参考档
`rock3-profiles/reference/spacemit-k3.toml`（host 档，`chip = "spacemit-k3"`，
`tier = "host"`，`hal_backend = "linux"`，只走软件层 cognition 四格，如实不启用
末梢）、机器档 `rock3-hardware/machines/spacemit-k3.toml` + 线束
`rock3-hardware/harnesses/spacemit-k3-wiring.toml`（电源主干一条 J0，声明预算位）、
板卡演练位 `rock3-hardware/boards/spacemit-k3.toml`。`[platform].chip` 可选
`spacemit-k1` / `spacemit-k3`，两表两档独立分账。

公开资料已证实并登记（来源）：K3 brief（`cdn-resource.spacemit.com/file/chip/K3/K3_brief_en.pdf`）
记 RVA23、8×X100 + 8×A100、60 TOPS；Bianbu 3.x（`bianbu.spacemit.com`）记内核
6.6 LTS / U-Boot 2022.10 / OpenSBI 1.3；Buildroot SDK（`gitee.com/spacemit-buildroot`，
manifest `k3-br-v1.0.y`）现行 K3 V1.0.2；SpacemiT 工具链文档
（`archive.spacemit.com/toolchain/`）记 `spacemit-toolchain-linux-glibc-x86_64-v1.0.0.tar.xz`。

### 2.2 未证标注（全部待器件，不得冒领）

- 控制器词表（`pwm0` / `gpiochip0` / `i2c1` / `spidev0`）与 `[controller_wordform]`
  按主线 Linux sysfs 语义同构登记；**实机节点编号与通道上界待器件**，
  `channels` 的 1 只是本表在册最小可用口径。
- `adc_pins` / `input_only_pins` / `no_open_drain` 全部显式空集 = 未声明，**待器件**。
- `conflict = []` 与 `[construction]` 空表：无 K3 绑定、无交叠可判，显式空。
- 电源轨 `rail5v` 阈值/额定为声明预算位，`armed = false`、引用位 `none`；板卡
  型号、连接器位号、线序均待真板实录。

### 2.3 缺口

1. **K3 专属消费腿已补（S32）**：platforms 的 `k3-profile` 跑 `soc-profile-check.sh`
   的 `spacemit_k3_shape` + `spacemit_k3_drill`，真实读 K3 表/装配档；gate conventions
   兜底（`soc-coverage.txt` 的 `spacemit-k3` 行指向 `k3-profile, conventions`）。通用
   riscv64 交叉/镜像腿仍不读 K3 表、不构成 K3 覆盖。
2. 无真板硬件；外设面取值、引导链、分区布局、安装链全部未定。
3. 向量/AI 能力（RVA23、X100/A100、60 TOPS）需 SpacemiT 官方工具链/Bianbu 3.x
   另行验证，本仓不 claim。

### 2.4 到货清单

1. 按 §1.3 同五步执行（构建复跑 → 镜像/安装二选一 → 烧录/启动 → 起链四查 → M2/M5/M6 验收）。
2. 真板到货后按丝印与万用表实录回填 K3 平台表外设键、机器/线束位号额定与板卡档；
   K3 专属 CI 消费腿 `k3-profile` 已随 S32 落地，到货后按 S15 同纪律转实或登记未覆盖。
3. 引导链与分区布局按真板固件/存储形态裁定；未测前留空，不拿 QEMU 输出充当板上证据。

## 3. 未闭环项（到货前不得冒领）

1. K1/K3 数据面均为演练实例（§1/§2，2026-12-11 / 2026-12-20），装载门已真判
   （drill）——但全部取值仍无真板背书：真板到货前不得冒领"已核"，通道上界 / ADC /
   input-only / 开漏 / 链路名 / 位号额定全部按各分节补齐动作回填。
2. 真板引导链与分区布局未定：是否复用 A/B 槽位设计，取决于该板固件与存储形态。
3. `build-riscv-image.sh` 的 QEMU 冒烟只证目标 ISA 可执行；板上真实启动、串口
   日志、器件读数均无证据。
4. 进迭时空与瑞芯微/树莓派在"同一 payload、不改产品代码"上的可移植性尚未实测——
   这是"跨芯片快速部署"的核心断言，当前只在 x86_64/arm64 上有真装回执。

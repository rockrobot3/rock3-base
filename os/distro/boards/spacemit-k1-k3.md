# 上板笔记：进迭时空（SpacemiT K1/K3，RISC-V）

- **状态**：**待硬件（无真板）**。本文件是接入清单与现状对照，不是实测回执；
  真板证据未取得前，任何"已通过"结论都不成立。
- **当前可达面**：只有**代码面**——交叉编译腿、运行镜像构建门与发布腿；平台数据面
  （平台表 / 装配单 / 接线档）与板卡载体都**尚未建立**。这与本仓"每个芯片平台都是
  独立开发板"的目标形态之间的差距，逐条列在 §1 与 §3。
- **目标机型**：`riscv64gc-unknown-linux-gnu`（gnu 档，apt 交叉 gcc + QEMU）；
  `mode = gnu`、`assert = any`、`extra = with-brain`。
- **关联**：[ADR-0013](../../../../rock3-docs/docs-rock/process/adr/ADR-0013-OS双轨-发行版快路与Buildroot保底.md) ·
  [ADR-0018](../../../../rock3-docs/docs-rock/process/adr/ADR-0018-跨操作系统移植-机制核与主承载层分离.md) ·
  [RK3566 平台册](rk3566-zero3.md)（同形状参照） ·
  [profiles 说明](../../../../rock3-profiles/README.md)

## 0. 当前能在 CI 里跑到的三段

```bash
# ① 交叉编译 + 目标 ISA 真执行（platforms / cross 的 riscv64 腿）
bash rock3-tools/ci/platform/cross-artifacts.sh riscv64gc-unknown-linux-gnu \
  "RISC-V" any with-brain
# ② 运行镜像构建门：交叉产物 → stage → QEMU 两段冒烟（platforms / riscv-image）
bash rock3-tools/deploy/build-riscv-image.sh
# ③ 发布腿（tag 窗，publish / build-riscv64）：同一脚本的推送档
bash rock3-tools/deploy/build-riscv-image.sh --push
```

三段的判据都在脚本内：① 七件产物 + ELF 架构断言 + 目标 ISA 用法输出；② 镜像文件面
（装机树/三件入口/模块清单）与 QEMU 运行面两段；③ 单架构清单推 ghcr（`--push` 只
多推送一步，构建与冒烟与 ② 同源）。**QEMU 冒烟不替代真板启动**——它只证明镜像能
在其目标 ISA 上解包并跑起入口，不证明板上引导、分区与器件。

## 1. 数据面缺口（接入第 0 步，到货前就要补）

| 面 | 现状 | 补齐动作 |
|---|---|---|
| `rock3-hardware/soc/<平台>.toml` | **缺**（现有 esp32 / esp32s3 / raspberry-pi-4 / rk3566 四册） | 按控制器词表 / ADC 脚集 / input-only 脚集 / 冲突矩阵建册；未核对项如实标"演练实例" |
| `rock3-profiles/<kind>/<档>.toml` | **缺** | 参考 `rock3-profiles/reference/default.toml` 形状建 riscv 档（`chip` / `tier` / `hal_backend` / faces / bindings） |
| `rock3-hardware/<档>/wiring.toml` | **缺** | 接线档与 `[pins]` 派生视图；阈值/额定先写声明预算位，标注待万用表 |
| `rock3-hardware/<档>/axis/*.toml` | **缺** | 轴档案真板标定后才建，缺省只警告（见 RK3566 册 §0 同口径） |
| 平台册（本文件） | 首版 | 随真板证据逐段替换"待取证" |

缺平台表的后果不是"少一份文档"：装载门（门 n / ⑧-b）按平台表判引脚派生与词表，
没有表就没有装载期判据，装机后只能靠人工读配置判断对错。

## 2. 到货后接入清单（按 RK3566 册同形状执行）

1. **构建**：`cross-artifacts.sh` 的 riscv64 腿先在本板工具链下复跑一遍（真板
   glibc/gcc 版本可能与 CI 交叉工具链不同，`assert=any` 只保证可执行不保证版本）。
2. **镜像 / 安装二选一**：发行版快路（`install-bundle.sh` 装版本化 bundle）与
   出厂轨（若该板进 Buildroot 轨，需另建 defconfig 与板级目录）——二选一写进平台册，
   不自相矛盾。
3. **烧录/启动**：SD 卡或 eMMC 的写入方式、串口参数（波特率/引脚）、引导链
   （U-Boot/OpenSBI 版本）——真板实测后回填，未测前留空。
4. **起链**：`rr3-ctl status / health / counters / wiring` 四查（与 RK3566 册 §2 同
   命令），失败按日志首行定位（`拒绝 boot` / `拒绝启动` / `装载门` / `Unsupported`）。
5. **验收**：至少覆盖 M2（rrd 起六模块）、M5（真件读数/动作）、M6（OTA 槽位切换）
   三类；每类证据落 `rock3-docs/evidence/`，不拿 QEMU 输出充当板上证据。

## 3. 未闭环项（到货前不得冒领）

1. 平台表 / 装配单 / 接线档三件**全缺**（§1）；本平台今天不满足"独立开发板"的
   数据面要件。
2. 真板引导链与分区布局未定：是否复用 `rock3-docs/design/分区布局与OTA槽位.md` 的
   A/B 槽位设计，取决于该板固件与存储形态。
3. `build-riscv-image.sh` 的 QEMU 冒烟只证目标 ISA 可执行；板上真实启动、串口
   日志、器件读数均无证据。
4. 进迭时空与瑞芯微/树莓派在"同一 payload、不改产品代码"上的可移植性尚未实测——
   这是"跨芯片快速部署"的核心断言，当前只在 x86_64/arm64 上有真装回执。

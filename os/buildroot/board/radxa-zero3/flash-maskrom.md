# maskrom 烧录操作序（Radxa ZERO 3 / RK3566）

## 0. 统一入口（rr3-flash）

`rr3-flash` 已提供 RK3566 maskrom 适配（S44-2）；真板实烧与启动回执仍待硬件到货，
本页保留手工兜底与逐条核对项：

```sh
rr3-flash plan  --target rk3566 --artifact image-manifest.toml --pubkey <hex>
rr3-flash flash --target rk3566 --artifact image-manifest.toml --pubkey <hex> --yes
rr3-flash verify-boot --target rk3566 --port /dev/ttyUSB0 \
  --artifact image-manifest.toml --pubkey <hex>
```

清单需含 `loader` 制品（`rk3566_loader.bin`）与 `merged` 整盘镜像；`full` 模式走
`db` + `wl 0` + `rd`，`erase` 模式在 maskrom 下先 `db loader` 再 `ef` + `rd`
（已处 loader 模式时跳过 `db`，两种模式都不重复下载加载器）。模式判定与
rkdeveloptool 同源：读 sysfs `bcdUSB` 末位奇偶（`2.00`=maskrom、`2.01`=loader），
不按 PID 猜（同一 PID 350a 两模式都会出现）；缺 `bcdUSB` 或值非法即 fail-closed 拒写。

> **档位**：文档本机收口；**每一步都未经实板执行**（硬件未采购，见
> `rock3-docs/status.md`）。命令与偏移按 RK3566 通用流程书写，实板首次烧录时
> 逐条回填核对结果。分区标签的唯一事实源：
> `rock3-base/runtime/protocols/rr-ota/src/lib.rs`（`rr_a` / `rr_b` / `rr_factory` / `rr_staging`）。

## 1. 前置物

| 物件 | 说明 |
|---|---|
| `rock3-zero3.img` | Buildroot 全量构建产物（含 GPT 分区表，见 `genimage.cfg`）；生成入口 `post-image.sh` |
| `rk3566_loader.bin` | Rockchip maskrom 加载器（DDR init + USB 下载）；来源用 Rockchip 官方 rkbin 或 Radxa 发布页，**文件版本记入本页** |
| rkdeveloptool | 宿主侧工具（macOS/Linux 均可编译；Windows 另用 RkDevTool） |
| USB-A 转 C 线 | 宿主机 ↔ 板子 OTG 口 |

## 2. 进入 maskrom 模式

板上必须处于 maskrom（裸 ROM USB 等待）状态，三种进入方式：

1. **全新板 / 空存储**：上电即自动停在 maskrom；
2. **可启动系统的板**：按住板上的 MASKROM/BOOT 按键再上电复位；
3. **软件方式（仅设备已在 rockusb/loader 态时）**：宿主执行
   `rkdeveloptool rd 3`（或新版长命令 `rkdeveloptool reboot-maskrom`，
   ResetDevice 子码 3 = 复位进 maskrom）——无子码的 `rkdeveloptool rd`
   是普通复位（回到正常引导），不会进 maskrom；宿主 `rkdeveloptool` 只与
   rockusb 设备通信，系统正常跑 Linux 时并不在 rockusb 态，须先由板端
   进入 rockusb（如 U-Boot 控制台 `rockusb 0 mmc 0` 或板端 BSP 的
   `reboot loader`，属板上核对项 #6），全程不动外壳。**用于刷坏 rootfs
   后自救时不成立**（系统起不来只能走方式 1/2）。

验证：宿主机 `rkdeveloptool ld` 列出 `MASKROM` 设备。

## 3. 烧录序列（宿主机）

```
rkdeveloptool ld                          # 确认设备在位
rkdeveloptool db rk3566_loader.bin        # 下载加载器进 RAM（不落盘）
rkdeveloptool ef                          # （可选，慎用）擦除整片存储
rkdeveloptool wl 0 rock3-zero3.img        # 从 LBA0 写入整盘镜像（含 GPT 分区表）
rkdeveloptool rd                          # 复位，从新镜像引导
```

要点：

- `db` 之后设备进入"可写"状态；`wl 0` 从 0 扇区整写，`uboot-idbloader`（32KiB）
  与 `uboot-itb`（6MiB）两个裸区随镜像一起落位，无需单独 dd；
- `boot.vfat` 同时装入 3W/3E 两个变体的 dtb；3E 实板只需把 `extlinux.conf` 的
  `fdt` 行改成 `/rk3566-radxa-zero-3e.dtb`（其余字节不动）；
- 首次烧录**不要** `ef` 整擦（出厂预烧的 idbloader 兜底被擦掉后，只能
  依赖按键进 maskrom）；`ef` 留给需要彻底清盘的产线场景。

## 4. 不拆机自烧录（运行时自救）

目标：系统在跑、rootfs 已坏或需换代时，不动外壳完成重刷。

1. 板端先进入 rockusb/loader 态（如 U-Boot 控制台 `rockusb 0 mmc 0` 或
   板端 BSP 的 `reboot loader`，属板上核对项 #6），经 OTG 口连宿主机；
   `rkdeveloptool ld` 应列出 rockusb 设备；
2. 宿主机 `rkdeveloptool rd 3`（或 `rkdeveloptool reboot-maskrom`）把
   rockusb 设备复位进 maskrom；无子码 `rd` 只是普通复位，不会进 maskrom；
3. 走第 3 节序列。

约束：板端需支持软件进 rockusb（内核 config / U-Boot 命令 / udev 规则属
板上收口项）。若 rootfs 已坏到无法执行软复位，本路不成立——这正是
`rr_factory` 只读槽存在的意义：从 factory 引导后再走本节。

## 5. 与 A/B 回滚链的关系

maskrom 是"任何软件手段都救不回来"之后的最后一道兜底，与 U-Boot 级
bootcount/altbootcmd 回滚（M6 写侧，见 `extlinux.conf` 尾注）互补：

```
正常启动（extlinux → rr_a）
  └─ 启动失败 → bootcount 超限 → altbootcmd → 对侧槽 / rr_factory   （M6）
       └─ factory 也起不来 → 按键/短接进 maskrom 重刷             （本页）
            └─ 无 OTG/按键不可及 → 送修（拆机级，不在任何自动化路径内）
```

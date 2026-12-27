# 上板笔记：RK3566 参考机（Radxa ZERO 3 / 同级核心板）

- **状态**：**待硬件（RK3566 未到货）**。本文件是到货即用清单，不是实测回执；
  真板证据未取得前，任何"已通过"结论都不成立。
- **目标机型**：`rock3-profiles/reference/default.toml`（参考机全配）与 `rock3-profiles/variants/distro.toml`
  （发行版快路），两者 `chip = "rk3566"`、`tier = "host"`、`hal_backend = "linux"`。
- **平台事实**：`rock3-hardware/soc/rk3566.toml` 仍是演练实例，引脚/ADC/互斥
  取值待器件核对；`rock3-hardware/machines/default.toml`、`rock3-hardware/machines/distro.toml`
  同理。
- **关联**：[ADR-0013](../../../../rock3-docs/docs-closed/process/adr/ADR-0013-OS双轨-发行版快路与Buildroot保底.md) ·
  [ADR-0015](../../../../rock3-docs/docs-closed/process/adr/ADR-0015-板卡策略-rk3566核心板过桥与量产自定制.md) ·
  [分区布局与OTA槽位.md](../../../../rock3-docs/docs-closed/design/分区布局与OTA槽位.md) ·
  [buildroot flash-maskrom](../../buildroot/board/radxa-zero3/flash-maskrom.md)

## 0. 到货前静态点验

```bash
bash ci/platform/rk3566-onboard-check.sh          # 数据面齐不齐、是否自相矛盾
bash ci/platform/rk3566-onboard-check.sh --strict # 发布前：轴档案也必须标定
```

静态点验只证明装配数据面自洽，**不替代**真板启动、器件读数与时序证据。

### 0.1 CI 可验 vs 真板待验分账（S33）

| 面 | 内容 | 边界/归属 |
|---|---|---|
| CI 标准环境可验面（构建/结构/QEMU/原生 runner/干跑） | `cross-artifacts` aarch64-musl 七件+静态断言；`arm64-deb` 结构门（交叉 gnu 六模块 deb，断言 `hardware/soc/rk3566.toml` 入包）；`arm64-install` 原生 `ubuntu-24.04-arm` 真装（deb→systemd→换树→回滚，目标架构 aarch64）；`rk3566-onboard` 静态点验；`buildroot` dtb-backport/image（`ubuntu-22.04` 全量镜像+六分区/内容断言）；`publish` build arm64 镜像冒烟；`buildroot-assembly`/`distro-smoke-arm` 为通用装配/架构腿，不计芯片覆盖 | CI 只证构建/结构/目标架构装机/镜像断言；通用 `install-smoke`（x86_64 宿主）/`distro-smoke` 不冒充 RK3566 覆盖 |
| 真板待验面（启动/串口/外设/分区/OTA/功耗/时序） | Radxa ZERO 3 未采购；真板启动/U-Boot/串口 shell/maskrom 实烧、GPIO/I2C/PWM/电池/链路外设读数动作、分区终判、M6 OTA 板上件、出厂轨装载门真跑、功耗/时序 | 既有敞口 #6（M1 板上四件）/ #10（M6 OTA 板上件）/ #20（出厂轨装载门真实运行证据）；外设/标定另见 #7/#12/#17/#19；不新增编号 |

## 1. 镜像/安装二选一

### A. Buildroot 保底轨（出厂镜像）

1. 由 CI `buildroot` 工作流产出的 aarch64 镜像（含 `root=LABEL=rr_a` 的
   `extlinux.conf` 与 `rr3-ota-ctl`）。**2026-11-17 实况**：全量镜像已产出
   （run `44035094772`，artifact `rock3-zero3-image` 265,842,537 B），
   e2fsck/分区标签/rrd/S99rrd/fstab/FIT 内容断言全过；实烧仍待板。
2. 按 [flash-maskrom.md](../../buildroot/board/radxa-zero3/flash-maskrom.md)
   用 rkdeveloptool 进 maskrom 烧录。
3. 串口（默认 1500000 8N1）应出现 U-Boot 与内核日志；登录后确认：

```bash
/usr/bin/rrd --help
/usr/bin/rr3-ctl --help
/usr/bin/rr3-ota-ctl slots
cat /proc/cmdline | tr ' ' '\n' | grep '^root='
```

`root=` 必须是 `LABEL=rr_a` 或 `LABEL=rr_b`；裸设备形态按
[分区布局与OTA槽位.md](../../../../rock3-docs/docs-closed/design/分区布局与OTA槽位.md) 的板上核对项处理，不静默放过。

### B. 发行版快路（已有 mainline aarch64 系统）

1. 宿主交叉出包：`bash rock3-tools/deploy/pack-arm64.sh`（产物在 `/tmp/rr3-arm64-deploy`）。
2. 板上 `dpkg-deb --build` + `sudo dpkg -i`，或 `rock3-tools/deploy/install-bundle.sh`。
3. 确认 unit 带 `--profile`：

```bash
systemctl cat rrd | grep ExecStart
# 期望含 --socket /var/run/rock3-ipc.sock --contracts ... --profile /usr/lib/rockrobot3/profiles/variants/distro.toml
```

## 2. 起链与首轮巡检

```bash
sudo systemctl start rrd
journalctl -u rrd -n 80 --no-pager
/usr/bin/rr3-ctl status       # 六模块 running、denied_publish = 0
/usr/bin/rr3-ctl health       # 心跳/看门狗窗口
/usr/bin/rr3-ctl counters     # rrd/boots 与模块计数
/usr/bin/rr3-ctl wiring       # [pins] 派生视图与接线交叉判果
```

失败时按日志首行定位：`拒绝 boot：`（装配/仲裁）、`拒绝启动`（模块缺件/不可执行）、
`装载门`（平台表/接线/能源域）、`Unsupported`（HAL 后端缺件）。

## 3. 真件读数/动作验收（到货后逐项取证）

| 面 | 判据 | 证据落点 |
|---|---|---|
| 舵机 | PWM 中位/两端落角，限位钳位生效 | `servo/state` 流 + 目视 |
| GPIO | LED/继电器电平可控，复位后安全态 | `rr3-ctl counters` + 目视 |
| 电池 | INA219 `0x00=0x399F`，电压/电流符号可信 | 读数 + 万用表对拍 ≤2% |
| 链路 | `net/link` up/ssid/rssi 真值，断链抹除 | 拔网线/关 AP 实录 |
| 能源域 | `armed=false` 直到测点与龄期标定；`armed=true` 必须有证据引用 | `rr3.ctl.wiring` + 证据文件 |
| OTA | `rr3-ota-ctl verify` 通过；未签名包拒 | 本地签名包 + 篡改负例 |
| 长跑 | ≥30min 无挂死、无重启环、计数不倒退 | `rr3-ctl counters` 前后对比 |

## 4. 未闭环项（到货前不得冒领）

1. `rock3-hardware/{default,distro}/axis/*.toml` 未标定；当前轴档案缺失只警告。
2. `rock3-hardware/soc/rk3566.toml` 的 gpiochip/引脚/ADC/互斥取值待器件核对。
3. `wiring.toml` 的额定/阈值是声明预算位，待万用表与负载实测。
4. M6：U-Boot 回滚链真载体、槽位镜像写入、`fw_env.config` 布局、vfat rename
   断电窗口均未在 RK3566 上验证（敞口 #10）；主机侧前件（boot 挂 /boot、S99rrd
   注入 ctl.ota 信任表与 `/data/rockrobot3/rrd-trust.env` 部署面）已由 S49-408 补齐。
5. Buildroot 实烧/串口 shell/maskrom 回执未取得（敞口 #6）；出厂轨装载门真跑归 #20。

以上任一项未取证，本板只能记"静态点验通过"，不能记"已收口"。

## 5. §0.11 作业卡逐条可执行命令（RK3566 行，到板即照做）

行 1（物料到货验收）：无命令面——按 §0.11 规格核对 Radxa ZERO 3、真麦、继电器/舵机/电池/链路、ADS1115/INA219，到货记录脱敏入册。

行 2（资源与平台事实标定）：

```bash
# 宿主：按实测回填 rock3-hardware/soc/rk3566.toml、machines/{default,distro}.toml 与 axis/*.toml
bash ci/platform/rk3566-onboard-check.sh --strict
# 板上核对派生视图与控制器：
rr3-ctl wiring
rr3-ctl contracts
ls /sys/bus/i2c/devices/ /sys/class/pwm/
```

行 3（INA219 寄存器 ID 读回，镜像已装 i2c-tools）：

```bash
i2cdetect -y 1                  # 期望见 0x40（BOM #5 参考机；A0/A1 全 16 址在契约）
i2cget -y 1 0x40 0x00 w         # 期望 0x9f39（SMBus 字序低字节先；字节交换即配置复位值 0x399f）
i2cget -y 1 0x40 0x02 w         # 总线电压原始值（同样 SMBus 字序，按 0x02/0x03 字节交换后与万用表对拍）
```

行 4（轨压 ≤2% 对拍与闸门武装）：

```bash
rr3-ctl wiring                  # 看能量域 ARMED 列：标定前必须为 no（CLI 布尔统一 yes/no 渲染，档位真值 armed=false）
rr3-ctl counters
# 万用表实测 V 与接线档阈值/分压比换算值按 |Δ|/标称 ≤2% 判定后，才落档 armed=true 并引用证据
```

行 5（M1 四件 / 装载门正反例 / 烧录自检）：

```bash
# 宿主机侧（ci/ 与 bash 不进镜像）：
bash ci/platform/rk-image-check.sh --self-test && bash ci/platform/rk-image-check.sh
bash ci/platform/rk3566-onboard-check.sh
# 宿主机烧录 + 串口自检按 flash-maskrom.md（rr3-flash plan/flash/verify-boot，串口 1500000）
# 板上侧（rk3566-drill 已装 /usr/bin）：
rk3566-drill gate        # 板上：正例查运行中 rrd 的 --profile/--contracts 与 sink；
                         #       负例影子树删 rated_a 后拒起（装机树不动）
```

行 6（M3/M5 真件取证与板上 `rr-hal` 单测）：

```bash
rr3-ctl status                  # 六模块 running
rr3-ctl health                  # 心跳/看门狗窗口
rr3-ctl counters                # 计数与电池/链路读数留证
arecord -l && arecord -d 3 -f S16_LE -r 16000 /tmp/mic.wav && aplay /tmp/mic.wav
# 继电器/舵机/电池/链路逐项按 §3 表留证；rr-hal 板上单测用宿主交叉编出的测试
# 二进制拷板执行（镜像不内置 cargo），结果与 #7 证据一并入册。
```

行 7（M6 OTA 板上件；boot 分区已由 fstab 挂到 /boot，S99rrd 已注入 ctl.ota 路径信任表；
`<...>` 与 `/dev/mmcblk0pX`、`/etc/fw_env.config` 按板上真实设备/环境块布局替换占位，
U-Boot env 载体属 #10）：

```bash
export RR3_OTA_TRUST_SLOT_DEV=/dev    # 直调 CLI 需显式注入槽位设备受控前缀
rr3-ota-ctl slots
rr3-ota-ctl verify --manifest <manifest> --sig <sig> --pub <pub> --image <img> \
  --platform rk3566 --board radxa-zero3
rr3-ota-ctl upgrade --manifest <manifest> --sig <sig> --pub <pub> \
  --slot rr_b --slot-dev /dev/mmcblk0pX --cmdline /proc/cmdline \
  --bootconf /boot/extlinux/extlinux.conf --env /etc/fw_env.config \
  --limit 3 --altcmd '<备援命令>' --confirm
# 重启进入新槽并确认启动正常后解除回滚链（否则 bootlimit 次启动后 U-Boot 会走
# altbootcmd 回滚到旧槽）：
rr3-ota-ctl rollback ok --env /etc/fw_env.config
```

- `--altcmd` 占位文本不可执行（CLI 上膛前拒非可打印 ASCII 占位/控制字符；必须替换为
  板上验证过的 U-Boot 备援命令，否则等于回滚落点不存在；真命令属 #10 板上核对）。
- `/boot/extlinux/extlinux.conf` 是 boot.vfat 分区的真实引导件（U-Boot distro boot 读取）；
  rootfs 内 `/extlinux/extlinux.conf` 只是静态留档，改它不生效。
- `--slot-dev` 显式块设备会核对 ext4 卷标须等于 `--slot`（占位 `/dev/mmcblk0pX` 必须真是
  `rr_b` 分区；卷标不符或非 ext4 直接拒写，防填错分区覆盖运行槽）。
- 面板/rrd 的 `ctl.ota` 在线升级另需部署值：把 `RR3_OTA_TRUST_HOSTS=...`（及
  `RR3_PANEL_TOKEN` 等）写进 `/data/rockrobot3/rrd-trust.env`，公钥放
  `/data/rockrobot3/keys/`（持久区跨 A/B 槽保留）；缺省不写 = fail-closed 拒。

行 8（S13 日志留存 / 假死双向 / reboot 两阶段）：

```bash
rk3566-drill logs        # kill -9 后重启记录 rc=137 + /data/rr3/crash/latest 快照
rk3566-drill hang        # kill -STOP ≤60s 重启（假死判定行）+ kill -CONT 同 pid 零误杀
rk3566-drill boot-mark   # 记 boot_id 与壳日志行数 → reboot
rk3566-drill boot-check  # 重启后核对 boot_id 变化 + 壳日志续写（跨重启留存）
```

行 13（二次终验，1–12 完成后；宿主机侧）：

```bash
bash ci/check.sh
rm -rf /tmp/rr3-build && bash ci/platform/distro-smoke.sh
bash ci/platform/rk3566-onboard-check.sh --strict
bash ci/lib/release-verify.sh --tag <tag> --classes image,firmware,ota,buildroot,distro
```

宿主到板前自检：`sh rock3-base/os/buildroot/board/radxa-zero3/rk3566-drill.sh --self-test`。


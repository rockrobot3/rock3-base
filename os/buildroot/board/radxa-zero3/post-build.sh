#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# post-build.sh —— 目标根文件系统装配（Buildroot post-build，宿主侧执行）。
# 运行环境由 Buildroot 提供：${TARGET_DIR}（目标根）、${BINARIES_DIR}（镜像产物目录）、
# ${HOST_DIR}（宿主工具）。档位：脚本就绪；实测=板上（串口出 shell + rrd 自启）。
#
# 六件事（对应 rock3-base/os/README.md 的交付物清单）：
#   1. rrd 开机自启（BusyBox init 的 /etc/init.d/S99rrd）+ 守护壳 rrd-supervise
#      （崩溃后 Restart=always/RestartSec=2 与发行版同源，批469）；
#   2. /var/run tmpfs（rrd 默认 UDS 路径 /var/run/rock3-ipc.sock 落在易失区，
#      避免残留旧 socket 文件跨重启干扰 bind）；
#   3. data / rr_staging 挂载点（分区标签见 genimage.cfg，rr-ota 守护用例钉死）；
#   4. rrd 与模块产物安装位（交叉编译产物经 $BINARIES_DIR 注入，不在 Buildroot 里编译；
#      manifest 归位 /usr/lib/rockrobot3/modules/<name>/module.toml，entry 改写为装机绝对路径，
#      config 从仓源随装——线上注册门禁拒绝相对 entry，模块开机即读同目录 config）；
#   5. 装载消费真值集装机（rock3-profiles/contracts/hardware 三目录随装，增补轮六 基-25——
#      装载必需件缺席的洞此前在 buildroot 装机侧完全不可见，块-15）；
#   6. S99rrd 传 --contracts/--profile 启用装载正门（基-23：出厂轨装载门此前不存在——
#      不传 --profile 时 rrd 走 --manifest 后门、十条校验一个判定位都不跑，L-31）；
#   7. M6 OTA 宿主侧前件（S49-408）：boot 分区挂 /boot（U-Boot 读取的 extlinux.conf
#      落点，OTA 切槽改写它）；S99rrd 注入 ctl.ota 路径信任表并从持久区
#      /data/rockrobot3/rrd-trust.env 读部署值（缺省 fail-closed）。
#
# 安装位与 deb 快路轨同根 /usr/lib/rockrobot3（rrd.service 头注"两轨同一组安装位"
# 纪律，基-23 由假变真）：这不只是口径美观——rrd 装载链由装配单路径上两级推导
# modules-root（profile.rs），S99rrd 传 --profile /usr/lib/rockrobot3/profiles/variants/distro.toml
# 后 manifests 必然落 /usr/lib/rockrobot3/modules/<名>/module.toml，模块装机位不同根
# 即 spawn 必败。数据面 /var/lib/rr3/staging 不随根动（rr_staging 分区挂载点，
# 分区布局与OTA槽位.md 钉死，属分区布局不属安装位）。

set -eu
TARGET="${TARGET_DIR:?post-build.sh 需要 TARGET_DIR（Buildroot 提供）}"

# ---- 4. 产物安装位与目录骨架 -------------------------------------------------
install -d -m 0755 \
	"$TARGET/usr/bin" \
	"$TARGET/usr/lib/rockrobot3/modules" \
	"$TARGET/var/lib/rr3/staging" \
	"$TARGET/var/run" \
	"$TARGET/var/log" \
	"$TARGET/data" \
	"$TARGET/boot" \
	"$TARGET/extlinux" \
	"$BINARIES_DIR/extlinux"
# /var/run 与 /var/log 是下面 fstab 的 tmpfs 挂载点：**mount -a 不会自动建目标目录**，
# 缺目录时启动期两条 mount 直接报 No such file or directory，随后 rrd 的
# `/var/run/rock3-ipc.sock` bind 与 pid 文件写入全部失败（2026-11-28 批343 审计：
# 镜像此前只建了 /var/lib/rr3/staging，/var/run 与 /var/log 两个挂载点缺位）。

# genimage 的 --inputpath 是 $BINARIES_DIR：boot.vfat 的 files 里
# "extlinux/extlinux.conf" 必须在 BINARIES_DIR 下真实存在，否则全量 make
# 在 post-image 才报"文件不存在"。extlinux.conf 是板级静态件，不从 TARGET
# 搬（TARGET 里的同路径只作装机面留档）。
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
install -m 0644 "$SCRIPT_DIR/extlinux.conf" "$BINARIES_DIR/extlinux/extlinux.conf"
install -m 0644 "$SCRIPT_DIR/extlinux.conf" "$TARGET/extlinux/extlinux.conf"

# ---- 4/5. 产物 / 模块 / 装载真值集：单一装配程序 rr3-pack -------------------
# 快路轨（deb）与保底轨（Buildroot）共用同一份装配裁定：三件入口、模块树
# （manifest entry 绝对化、config/atoms/composite 随装）、装载真值集
# （rock3-profiles/contracts/hardware 按 rrd rr3_truth_set 清单）全部由 rr3-pack
# 落位。本脚本不再保留第二份 entry 改写与文件清单（旧实现见 0.0.2 保底轨）。
# rr3-pack 由 BINARIES_DIR 注入（宿主原生构建，随 cross-artifacts 产物同级）。
# 缺产物/坏模块 = 整镜像构建失败：装机半成品比不出镜像更贵（rrd 会 spawn
# 必退出模块形成重启环）。
REPO_ROOT="${RR3_REPO_ROOT:-}"
if [ -z "$REPO_ROOT" ]; then
	REPO_ROOT="$(cd "$(dirname "$0")/../../../../.." 2>/dev/null && pwd || true)"
fi
PACK="$BINARIES_DIR/rr3-pack"
if [ -z "$REPO_ROOT" ] || [ ! -d "$REPO_ROOT" ]; then
	echo "post-build.sh: ERROR：仓根不可达（RR3_REPO_ROOT=${RR3_REPO_ROOT:-未设}）——装配真值集无法落位" >&2
	exit 1
fi
if [ ! -x "$PACK" ]; then
	echo "post-build.sh: ERROR：$PACK 缺席——宿主 rr3-pack 须随 BINARIES_DIR 注入（两轨同一装配程序）" >&2
	exit 1
fi
# 档位名 → 仓根相对装配单路径（ADR-0034：rock3-profiles/<kind>/<名>.toml；兼容平铺）。
# rr3-pack --profile 收相对路径，装机位随相对路径落位。
RR3_PROFILE_NAME="${RR3_PROFILE:-distro}"
PROFILE_REL=""
for cand in "$REPO_ROOT/rock3-profiles/$RR3_PROFILE_NAME.toml" \
	"$REPO_ROOT"/rock3-profiles/*/"$RR3_PROFILE_NAME.toml" \
	"$REPO_ROOT"/profiles/*/"$RR3_PROFILE_NAME.toml"; do
	[ -f "$cand" ] && PROFILE_REL="${cand#"$REPO_ROOT"/}" && break
done
if [ -z "$PROFILE_REL" ]; then
	echo "post-build.sh: ERROR：缺装配单 rock3-profiles/*/${RR3_PROFILE_NAME}.toml（RR3_PROFILE=${RR3_PROFILE_NAME}）" >&2
	exit 1
fi
"$PACK" --payload "$BINARIES_DIR" --repo "$REPO_ROOT" \
	--install-root "$TARGET" --profile "$PROFILE_REL" || {
	echo "post-build.sh: ERROR：rr3-pack 目标根装配失败（见上一条点名）" >&2
	exit 1
}
echo "post-build.sh: 产物/模块/真值集已由 rr3-pack 装配（profile=${PROFILE_REL}）"

# ---- 2. fstab：内核伪文件系统 + /var/run tmpfs + data / staging 挂载 ----------
# sysfs 必须显式列出：本轨是 BusyBox init，唯一的伪文件系统挂载器是 inittab 的
# `mount -a`（读本文件）。缺 sysfs 时 /sys 为空（模块拿不到设备树与 class 节点）。
# /dev 不写：内核已按 CONFIG_DEVTMPFS_MOUNT=y 自动挂 devtmpfs（该前件由
# kernel.fragment 显式钉住、构建期断言复核）；再写一行只会每次启动报
# "already mounted"（批348 依 arch defconfig 与构建期 .config 复核定案）。
cat > "$TARGET/etc/fstab" <<'EOF'
# <fs>                  <mountpoint>    <type>  <opts>                  <dump> <pass>
proc                    /proc           proc    defaults                0      0
sysfs                   /sys            sysfs   defaults                0      0
devpts                  /dev/pts        devpts  defaults,gid=5,mode=620 0      0
tmpfs                   /dev/shm        tmpfs   mode=0777               0      0
tmpfs                   /tmp            tmpfs   mode=1777               0      0
tmpfs                   /var/run        tmpfs   mode=0755               0      0
tmpfs                   /var/log        tmpfs   mode=0755               0      0
# 引导分区（S49-408）：U-Boot distro boot 读 boot.vfat 的 /extlinux/extlinux.conf，
# 挂到 /boot 供 rr3-ota-ctl 切槽改写（此前只在 rootfs 留静态副本，OTA 改不到真引导件）。
LABEL=boot              /boot           vfat    defaults                0      0
# 用户数据：升级不动（rock3-docs/design/分区布局与OTA槽位.md 分区表）
LABEL=rr_data           /data           ext4    defaults                0      1
# 模块级更新暂存区（ADR-0007 决策二），rrd 拉包 → 校验 → 落位
LABEL=rr_staging        /var/lib/rr3/staging ext4 defaults              0      2
EOF

# ---- 1. rrd 开机自启（BusyBox init）-----------------------------------------
# 守护壳（批469）：与发行版 rrd.service 的 Restart=always/RestartSec=2 同源——
# rrd 崩溃后 2s 自动回来。壳源码在板级目录（可读可测），装机为 /usr/bin/rrd-supervise。
install -m 0755 "$SCRIPT_DIR/rrd-supervise.sh" "$TARGET/usr/bin/rrd-supervise"
# 自检册随壳装机（批921）：--self-test 在板上也能真跑全部用例（出厂前自证重启/
# 判龄/快照行为），镜像断言（buildroot-image-check-init.sh）按原 basename 抽
# 两文件同目录跑宿主自检——拆册后 source 路径成立。
install -m 0755 "$SCRIPT_DIR/rrd-supervise-selftest.sh" "$TARGET/usr/bin/rrd-supervise-selftest.sh"
# 真板演练脚本（P19 B1 / §0.11 行 5/8）：装载门正反例、日志留存、假死双向
# 与 reboot 留存两阶段，到板即 `/usr/bin/rk3566-drill all`，不依赖宿主网络。
install -m 0755 "$SCRIPT_DIR/rk3566-drill.sh" "$TARGET/usr/bin/rk3566-drill"
install -m 0755 "$SCRIPT_DIR/rk3566-drill-selftest.sh" "$TARGET/usr/bin/rk3566-drill-selftest.sh"

# S99rrd 独立成文件（S49-476，自本脚本 heredoc 拆出）：出厂轨自启脚本是镜像面
# 一级交付件，独立文件可被宿主 sh -n/自检与两轨对表直接核，不必从 heredoc 抽。
install -m 0755 "$SCRIPT_DIR/S99rrd.sh" "$TARGET/etc/init.d/S99rrd"

echo "post-build.sh: 目标根装配完成（fstab + S99rrd 装载正门 + 产物安装位）"

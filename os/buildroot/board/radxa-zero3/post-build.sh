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

cat > "$TARGET/etc/init.d/S99rrd" <<'EOF'
#!/bin/sh
# rockrobot3 守护进程自启（post-build.sh 生成）。最后一位 S99：
# 等所有内核驱动与基础服务就位后再起 rrd。
# 批469：起的是 rrd-supervise（Restart=always/RestartSec=2 与发行版同源）——
# rrd 崩溃/panic 后自动回来；批920 起壳加心跳判龄（假死 KILL 重启），退出码
# 判崩溃（rrd 自身 watchdog 语义不变）。
# PID 身份核对（批724）：/var/run 是 tmpfs，pid 文件只可能来自同一次开机；壳被
# OOM/kill -9 带走后 pid 号可被无关进程复用，只按 kill -0 认人会在 stop 时误杀、
# 或让 start 误判"已有守护壳/孤儿"而拒绝启动。按 /proc/<pid>/cmdline 认人：壳的
# 命令行含 rrd-supervise，子进程含 /usr/bin/rrd 且不含 rrd-supervise；cmdline
# 读不到时按"是"处理（fail-closed：宁可拒绝启动，也不起第二个壳/杀错人）。
rr3_pid_is() { # <pid> <固定子串>
	[ -n "$1" ] && kill -0 "$1" 2>/dev/null || return 1
	[ -r "/proc/$1/cmdline" ] || return 0
	tr '\0' ' ' 2>/dev/null <"/proc/$1/cmdline" | grep -q -- "$2"
}
rr3_is_shell() { rr3_pid_is "$1" rrd-supervise; }
rr3_is_rrd() { rr3_pid_is "$1" "/usr/bin/rrd" && ! rr3_pid_is "$1" rrd-supervise; }
case "$1" in
	start)
		[ -x /usr/bin/rrd ] || exit 0
		[ -x /usr/bin/rrd-supervise ] || {
			echo "S99rrd: /usr/bin/rrd-supervise 缺席（镜像装配缺件，拒绝裸起 rrd）"
			exit 1
		}
		# 双启防抖（批470）：壳会持续重试，重复 start 会起第二个壳与第二个 rrd
		# （bind 失败后每 2s 刷一行日志）。已有存活壳即拒绝，运维按 restart 走。
		if [ -f /var/run/rrd.pid ]; then
			oldpid=$(cat /var/run/rrd.pid 2>/dev/null)
			if rr3_is_shell "${oldpid}"; then
				echo "S99rrd: 已有守护壳在跑（pid=${oldpid}），拒绝重复启动"
				exit 0
			fi
		fi
		# 孤儿兜底（批476）：壳被 OOM/kill -9 带走时，rrd 子进程可能仍占着 socket；
		# 直接再起会 bind 失败并每 2s 刷日志。此时拒绝启动并给出清理动作（stop 会
		# 按子 pid 兜底收尾），不静默带病起。
		cpid=$(cat /var/run/rrd-child.pid 2>/dev/null)
		if rr3_is_rrd "${cpid}"; then
			echo "S99rrd: 发现孤儿 rrd（pid=${cpid}，守护壳已不在却仍占 /var/run/rock3-ipc.sock）——先执行 $0 stop 清理，再 start"
			exit 1
		fi
		# 装载正门（基-23）：与发行版快路轨 rrd.service 的 ExecStart 三参数同形——
		# 两轨注入约定同源，装配链（装载/查册/缺格判定/manifest 解析）在 bind 前完成，
		# 缺册/缺格 fail-closed 点名。不再逐个 --manifest（与 --profile 同给 rrd 在
		# parse 处即拒）：manifests 由装配单按 modules-root（/usr/lib/rockrobot3，
		# 装配单路径上两级）推导，模块装机布局见本脚本第 4 件。
		# 机型档选型：distro.toml = RK3566 参考机 host 档（chip=rk3566，与 rrd.service
		# 缺省锚点同源）；机型专属装配单归真板档（M1）另立后此处随改。
		# 硬件音量下限预置（批N38 件一，与发行版 rrd.service 的 ExecStartPre 同语义同源）：
		# ALSA 混音器电平易失——重启回落 38%（-23dB，批N37 真板实测）；无 amixer 或卡名
		# 不在则点名跳过，**不阻断启动**（有界 fail-open，与装载门 fail-closed 不同面）。
		if command -v amixer >/dev/null 2>&1; then
			amixer -c Device sset PCM 100% >/dev/null 2>&1 || \
				echo "S99rrd: amixer 预置跳过（卡名 Device 不在）"
		else
			echo "S99rrd: amixer 缺席，跳过硬件电平预置"
		fi
		# 重启执行面解锁（与 distro 的 rrd.service 同一口径）：本轨是 BusyBox init，
		# rrd 的 ctl.reboot 走 /sbin/reboot 回退（systemctl 不在）；面板/运维 reboot
		# 是产品动作，缺省恒拒只保留给 e2e/调试路径。
		export RR3_REBOOT_OK=1
		# OTA 信任表注入（S49-408）：与发行版 rrd.service 的 rrd-trust.env 同语义，
		# 路径表按本轨真实落点钉死（boot 分区已挂 /boot；公钥/部署配置放持久 /data，
		# 跨 A/B 槽保留）；部署值从 /data/rockrobot3/rrd-trust.env 逐行 KEY=VALUE 读入
		# （只认在册键，不 eval 不执行内容；文件缺省即保持 fail-closed）。
		export RR3_OTA_TRUST_BOOTCONF=/boot/extlinux
		export RR3_OTA_TRUST_ENV=/etc
		export RR3_OTA_TRUST_CMDLINE=/proc
		export RR3_OTA_TRUST_KEYS=/data/rockrobot3/keys
		export RR3_OTA_TRUST_SLOT_DEV=/dev
		mkdir -p /data/rockrobot3/keys 2>/dev/null || true
		if [ -f /data/rockrobot3/rrd-trust.env ]; then
			while IFS='=' read -r tk tv || [ -n "$tk" ]; do
				case "$tk" in
				RR3_OTA_TRUST_HOSTS|RR3_PANEL_TOKEN|RR3_PANEL_TOKEN_FILE|RR3_ALLOWED_UIDS|RR3_CTL_WRITE_UIDS)
					export "$tk=$tv" ;;
				esac
			done < /data/rockrobot3/rrd-trust.env
		fi
		# 假死判龄接线（批920 #33）：心跳文件路径一处注入两端消费——rrd 的喂狗
		# 线程每 5s 落 epoch 秒（RR3_HEARTBEAT_FILE），壳按龄判假死
		# （RR3_SUPERVISE_HEARTBEAT 同值；阈值 45s ≥ 9× 喂狗周期 5s，壳内置缺省，
		# 2 次超龄+poll+重启最坏 ≈57s ≤ S13-2 的 60s 判据）。
		# 两变量必须同值：rdd 落盘与壳读龄不是同一份路径即假死判定永不成立。
		export RR3_HEARTBEAT_FILE=/var/run/rrd.heartbeat
		export RR3_SUPERVISE_HEARTBEAT=/var/run/rrd.heartbeat
		# 日志留存接线（批921 #32 B+C）：持久位 /data/rr3/logs（壳自带上界 ≤~150KiB，
		# 掉电可回溯重启记录与控制台）+ 崩溃快照两端（只在非 0 退出时收
		# /var/run/rock3-ipc.sock.log 一份到 /data/rr3/crash/latest，稳态不写闪存）。
		# /data 挂载先于 rcS（inittab ::sysinit mount -a）；不可写由壳回落 /var/log
		# 并点名降级，不阻断启动（观测面故障不放大成可用性故障）。
		export RR3_SUPERVISE_PERSIST_DIR=/data/rr3/logs
		export RR3_SUPERVISE_SNAPSHOT_SRC=/var/run/rock3-ipc.sock.log
		export RR3_SUPERVISE_SNAPSHOT_DIR=/data/rr3/crash
		if ! start-stop-daemon -S -b -m -p /var/run/rrd.pid \
			-x /usr/bin/rrd-supervise -- /usr/bin/rrd --socket /var/run/rock3-ipc.sock \
			--contracts /usr/lib/rockrobot3/contracts \
			--profile /usr/lib/rockrobot3/profiles/variants/distro.toml; then
			echo "S99rrd: 守护壳启动失败（start-stop-daemon 非 0）；手工复现与日志路径见下"
		fi
		# 启动自检（批341/批469）：-b 后台化后输出不落串口，装载门拒起时现场
		# 只剩"静悄悄"（没有模块、没有一行原因）。壳会持续重试，所以"壳活着"
		# 不等于"rrd 活着"——按子进程 pid 判；失败时指向重启记录与手工复现命令。
		# 不阻塞 rcS，也不改变起法。
		(
			sleep 2
			cpid=$(cat /var/run/rrd-child.pid 2>/dev/null)
			if rr3_is_rrd "${cpid}"; then
				echo "S99rrd: rrd 运行中（pid=${cpid}）"
			else
				echo "S99rrd: rrd 未存活——装载门拒起或 socket bind 失败；重启记录见 /data/rr3/logs/rrd-supervise.log（不可写时回落 /var/log/rrd-supervise.log）；rrd 控制台见 /data/rr3/logs/rrd-console.log（同回落）；手工复现："
				echo "  /usr/bin/rrd-supervise /usr/bin/rrd --socket /var/run/rock3-ipc.sock --contracts /usr/lib/rockrobot3/contracts --profile /usr/lib/rockrobot3/profiles/variants/distro.toml"
			fi
		) &
		;;
	stop)
		# 壳在 → 由壳转交 TERM 并收尾（计数 flush 在 rrd 内完成）；壳已不在
		# （OOM / kill -9）→ 按子 pid 兜底，否则孤儿 rrd 继续占 socket、下次
		# start 会被拒（批476）。两条路都点名，现场能分辨是"正常停"还是"兜底停"。
		spid=$(cat /var/run/rrd.pid 2>/dev/null)
		if rr3_is_shell "${spid}"; then
			start-stop-daemon -K -p /var/run/rrd.pid
		else
			cpid=$(cat /var/run/rrd-child.pid 2>/dev/null)
			if rr3_is_rrd "${cpid}"; then
				kill -TERM "${cpid}" 2>/dev/null
				echo "S99rrd: 守护壳已不在，已向孤儿 rrd（pid=${cpid}）发 TERM"
			else
				echo "S99rrd: 未在运行（无存活壳与子进程）"
			fi
		fi
		;;
	restart)
		# 先等壳退出（最多 10s）再起：stop 只发信号，壳还要转交子进程、rrd 还要
		# 做计数落盘；不等就会撞上双启防抖而被拒绝（批470/批476 放宽到 10s）。
		"$0" stop
		i=0
		while [ "$i" -lt 10 ] && [ -f /var/run/rrd.pid ]; do
			rr3_is_shell "$(cat /var/run/rrd.pid 2>/dev/null)" || break
			sleep 1
			i=$((i + 1))
		done
		"$0" start
		;;
	*)
		echo "Usage: $0 {start|stop|restart}"
		exit 1
		;;
esac
EOF
chmod 0755 "$TARGET/etc/init.d/S99rrd"

echo "post-build.sh: 目标根装配完成（fstab + S99rrd 装载正门 + 产物安装位）"

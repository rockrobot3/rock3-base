#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# rockrobot3 守护进程自启（出厂轨 S99rrd；S49-476 自 post-build.sh heredoc 拆为
# 独立文件，便于宿主 sh -n/自检与两轨对表直接核）。最后一位 S99：等所有内核
# 驱动与基础服务就位后再起 rrd。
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
# pid 文件安全读口（S49-476）：形制门拒符号链接/FIFO/设备（防阻塞与跟链），
# 封顶 32B 且纯数字 ≤10 位（坏值按"无 pid"处理，不喂给 kill /proc）。
rr3_pid_rd() {
	[ -f "$1" ] && [ ! -L "$1" ] || return 1
	p=$(dd if="$1" bs=32 count=1 2>/dev/null | tr -d '[:space:]') || return 1
	case "$p" in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#p}" -le 10 ] || return 1
	echo "$p"
}

rr3_s99_bad() {
	echo "FAIL  self-test/$1" >&2
	rm -rf "$t"
	return 1
}

# 宿主自检：pid 读口正例可读，符号链接/非数字/超长/FIFO 须拒（FIFO 不打开不阻塞）。
rr3_s99_selftest() {
	t=$(mktemp -d "${TMPDIR:-/tmp}/rr3-s99.XXXXXX") || return 1
	printf '12345\n' >"$t/pid"
	[ "$(rr3_pid_rd "$t/pid")" = "12345" ] || { rr3_s99_bad "pid 正例读不出"; return 1; }
	ln -s "$t/pid" "$t/link"
	rr3_pid_rd "$t/link" >/dev/null 2>&1 && { rr3_s99_bad "pid 符号链接被跟链"; return 1; }
	printf 'abc\n' >"$t/bad"
	rr3_pid_rd "$t/bad" >/dev/null 2>&1 && { rr3_s99_bad "非数字 pid 放行"; return 1; }
	printf '12345678901234\n' >"$t/long"
	rr3_pid_rd "$t/long" >/dev/null 2>&1 && { rr3_s99_bad "超长 pid 放行"; return 1; }
	if command -v mkfifo >/dev/null 2>&1; then
		mkfifo "$t/fifo"
		rr3_pid_rd "$t/fifo" >/dev/null 2>&1 && { rr3_s99_bad "FIFO pid 位放行"; return 1; }
	fi
	rm -rf "$t"
	echo "PASS  S99rrd 自检（pid 读口：正例可读 + 符号链接/非数字/超长/FIFO 拒）"
	return 0
}

case "$1" in
	--self-test)
		rr3_s99_selftest
		exit $?
		;;
	start)
		[ -x /usr/bin/rrd ] || exit 0
		[ -x /usr/bin/rrd-supervise ] || {
			echo "S99rrd: /usr/bin/rrd-supervise 缺席（镜像装配缺件，拒绝裸起 rrd）"
			exit 1
		}
		# 双启防抖（批470）：壳会持续重试，重复 start 会起第二个壳与第二个 rrd
		# （bind 失败后每 2s 刷一行日志）。已有存活壳即拒绝，运维按 restart 走。
		oldpid=$(rr3_pid_rd /var/run/rrd.pid 2>/dev/null)
		if rr3_is_shell "${oldpid}"; then
			echo "S99rrd: 已有守护壳在跑（pid=${oldpid}），拒绝重复启动"
			exit 0
		fi
		# 孤儿兜底（批476）：壳被 OOM/kill -9 带走时，rrd 子进程可能仍占着 socket；
		# 直接再起会 bind 失败并每 2s 刷日志。此时拒绝启动并给出清理动作（stop 会
		# 按子 pid 兜底收尾），不静默带病起。
		cpid=$(rr3_pid_rd /var/run/rrd-child.pid 2>/dev/null)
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
		# OTA 更新策略面（U3）：/data/rockrobot3/ota.env 逐行 KEY=VALUE 读入（只认
		# 在册键，不 eval 不执行内容）；缺省索引源未配则 rrd 不建周期线程。
		if [ -f /data/rockrobot3/ota.env ]; then
			while IFS='=' read -r ok ov || [ -n "$ok" ]; do
				case "$ok" in
				RR3_OTA_INDEX_URL|RR3_OTA_CHANNEL|RR3_OTA_UPDATE_MODE|RR3_OTA_CHECK_PERIOD_S|RR3_OTA_STAGE_DIR)
					export "$ok=$ov" ;;
				esac
			done < /data/rockrobot3/ota.env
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
		# pid 位防护（S49-476）：start-stop-daemon -m 按路径写 pid，预置符号链接/
		# 非普通文件先摘除，防 root 写穿或打开 FIFO 阻塞。
		if [ -L /var/run/rrd.pid ] || { [ -e /var/run/rrd.pid ] && [ ! -f /var/run/rrd.pid ]; }; then
			rm -f /var/run/rrd.pid 2>/dev/null || true
		fi
		if ! start-stop-daemon -S -b -m -p /var/run/rrd.pid \
			-x /usr/bin/rrd-supervise -- /usr/bin/rrd --socket /var/run/rock3-ipc.sock \
			--contracts /usr/lib/rockrobot3/contracts \
			--profile /usr/lib/rockrobot3/profiles/variants/distro.toml; then
			echo "S99rrd: 守护壳启动失败（start-stop-daemon 非 0）；手工复现与日志路径见下" >&2
			exit 1
		fi
		# 启动自检（批341/批469）：-b 后台化后输出不落串口，装载门拒起时现场
		# 只剩"静悄悄"（没有模块、没有一行原因）。壳会持续重试，所以"壳活着"
		# 不等于"rrd 活着"——按子进程 pid 判；失败时指向重启记录与手工复现命令。
		# 不阻塞 rcS，也不改变起法。
		(
			sleep 2
			cpid=$(rr3_pid_rd /var/run/rrd-child.pid 2>/dev/null)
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
		spid=$(rr3_pid_rd /var/run/rrd.pid 2>/dev/null)
		if rr3_is_shell "${spid}"; then
			start-stop-daemon -K -p /var/run/rrd.pid
		else
			cpid=$(rr3_pid_rd /var/run/rrd-child.pid 2>/dev/null)
			if rr3_is_rrd "${cpid}"; then
				kill -TERM "${cpid}" 2>/dev/null
				echo "S99rrd: 守护壳已不在，已向孤儿 rrd（pid=${cpid}）发 TERM"
			else
				echo "S99rrd: 未在运行（无存活壳与子进程）"
			fi
		fi
		;;
	restart)
		# 先等壳与子进程退出（最多 10s）再起：stop 只发信号，壳还要转交子进程、
		# rrd 还要做计数落盘；不等就会撞上双启防抖而被拒绝（批470/批476 放宽到 10s）。
		# 等待失败须判红（S49-513）：旧实现超时后照调 start，start 的防抖分支打
		# 「已有守护壳在跑…拒绝重复启动」并 exit 0——restart 返回 0 却什么都没重启
		# （假成功，运维以为新配置/新二进制已生效）。现在超时点名退出 1，不碰 start。
		"$0" stop
		i=0
		while [ "$i" -lt 10 ]; do
			spid=$(rr3_pid_rd /var/run/rrd.pid 2>/dev/null)
			cpid=$(rr3_pid_rd /var/run/rrd-child.pid 2>/dev/null)
			rr3_is_shell "${spid}" || rr3_is_rrd "${cpid}" || break
			sleep 1
			i=$((i + 1))
		done
		spid=$(rr3_pid_rd /var/run/rrd.pid 2>/dev/null)
		cpid=$(rr3_pid_rd /var/run/rrd-child.pid 2>/dev/null)
		if rr3_is_shell "${spid}" || rr3_is_rrd "${cpid}"; then
			echo "S99rrd: restart 失败：旧进程 10s 内未退出（壳 pid=${spid:-无}，子进程 pid=${cpid:-无}）——未启动新实例；查 /data/rr3/logs/rrd-supervise.log（回落 /var/log）或手工 kill 后重试"
			exit 1
		fi
		"$0" start
		;;
	*)
		echo "Usage: $0 {start|stop|restart}"
		exit 1
		;;
esac

#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# rrd 守护壳（出厂轨，批469）：与发行版 rrd.service 的 Restart=always /
# RestartSec=2 同源。为什么需要：BusyBox init 的 S99rrd 只起一次，rrd panic /
# 被 OOM / 段错误带走后整机再没有守护进程，只能人工重启；两条轨在"守护进程
# 死亡后是否回来"上不一致（2026-12-01 审计）。
#
# 镜像面纪律（批1038 漂红教训固化）：本文件在 rock3-base/os/buildroot/board/
# 下属镜像面——改动必须使伞仓 push 提交信息带 [buildroot-full]（或
# workflow_dispatch 手动触发），否则 buildroot scope 门 fail-closed 红
# （改镜像面不许逃过全量镜像构建验证）。
#
# 机制与策略分离：本壳做"起—轮询判龄—退避—再起"；重启间隔、日志与子进程 pid
# 文件位置由环境变量注入（缺省即出厂策略，自检用 0 间隔与短龄）。rrd 自身的装载门、
# 模块 watchdog 与 systemd 的 WatchdogSec 语义不变——本壳判两层：退出码（崩溃）
# 与心跳龄（假死，批920 #33：rrd 每 5s 落 epoch 秒到注入的心跳文件，连续 2 次
# 超龄 KILL 重启；心跳读不出有效龄时退回只判退出码）。
#
# 退出语义：子进程 rc=0（rrd 收到终止信号后的正常收尾）不再拉起；非 0（崩溃）
# 记一行日志后按间隔重启；本壳收到 TERM/INT 时把信号转交子进程并退出。
# 控制台：每次拉起前把当前代轮转为 `.1` 再新建（/var/log/rrd-console.log）——
# start-stop-daemon -b 会丢弃 stdout/stderr；截断会抹掉上一代崩溃的早期失败行，
# 轮转保留最近一代（上界 2 代 × rrd 启动期输出），重启后仍可回溯。
# CI 判据链（批920）：镜像内三道判据（在场/两级语法/宿主自检全套用例）住
# ci/platform/buildroot-image-check-init.sh（buildroot 轨 image job 执法，
# S99rrd 锚钉心跳接线三键）；假死判据的板上演练（kill -STOP/-CONT 双向）
# 留真板取证——status 敞口 #33 不冒领。
set -u

log=${RR3_SUPERVISE_LOG:-/var/log/rrd-supervise.log}
child_pid_file=${RR3_SUPERVISE_CHILD_PID:-/var/run/rrd-child.pid}
console=${RR3_SUPERVISE_CONSOLE:-/var/log/rrd-console.log}
restart_secs=${RR3_SUPERVISE_RESTART_SECS:-2}
# 心跳判龄（批920，#33 C 方案）：rrd 每 5s 落 epoch 秒到心跳文件（喂狗线程），
# 壳判龄——主循环卡死（活锁 / STOP）时进程活着但心跳停更，只判退出码的壳
# 无动作。路径由 S99rrd 注入（与 rrd 同值）；age=45s（≥9× 喂狗周期 5s）：
# 连续 2 次超龄 + poll=5s + 重启间隔 2s，最坏 ≈ 45+5+5+2 = 57s ≤ 60s 判据
# （S13-2「kill -STOP 60s 内重启」）；age 留 60s 会滑到 70s 以上而违约。
# poll=5s 是轮询步（wait 阻塞会吞掉判龄机会）。连续 2 次超龄才 KILL——
# 单次超龄可能是长扫描拍或瞬时调度抖动，两次连续才判假死。
heartbeat=${RR3_SUPERVISE_HEARTBEAT:-/var/run/rrd.heartbeat}
hb_age=${RR3_SUPERVISE_HEARTBEAT_AGE:-45}
poll=${RR3_SUPERVISE_POLL:-5}
# 持久日志位与崩溃快照位（批921，#32 B+C，批477 材料拍板）：持久位可写则壳
# 日志/控制台常驻 /data/rr3/logs（自带上界 ≤~150 KiB，掉电可回溯"重启过几次、
# 每次 rc 多少"）；不可写回落 /var/log 缺省并点名——观测面故障不阻断启动。
# 快照位只在子进程非 0 退出（崩溃/假死 KILL）时收 rrd/unit 日志目录一份
# （稳态不写闪存，无磨损）；两路径都由 S99rrd 一处注入。
persist_dir=${RR3_SUPERVISE_PERSIST_DIR:-}
snap_src=${RR3_SUPERVISE_SNAPSHOT_SRC:-}
snap_dir=${RR3_SUPERVISE_SNAPSHOT_DIR:-}

# 日志有界（批470）：崩溃环下每 2s 一行，无上界会持续吃 /var/log（tmpfs，吃的是
# 内存）。单代轮转与 rrd 自身日志同策：超 64KiB 即把当前文件挪成 .1（旧 .1 覆盖），
# 新文件重新计——上界 = 64KiB × 2，崩溃原因保留最近一代足够定位。
rr3_sv_log() {
	# 日志位若被符号链接/FIFO/设备占住，先摘除再写（S49-460/S49-471）：
	# 防追加写穿到链接目标，或打开无读端 FIFO 阻塞守护壳。
	if [ -L "$log" ] || { [ -e "$log" ] && [ ! -f "$log" ]; }; then
		rm -f "$log" 2>/dev/null || true
	fi
	# 先判存在再读：`wc < 不存在` 在 dash 下是重定向失败（非致命但每次刷一行
	# stderr 噪音），首写日志时现场多一条"cannot open"。
	if [ -f "$log" ]; then
		sz=$(wc -c 2>/dev/null <"$log" || echo 0)
	else
		sz=0
	fi
	if [ "${sz:-0}" -gt 65536 ]; then
		rm -f "${log}.1" 2>/dev/null || true
		mv "$log" "${log}.1" 2>/dev/null || true
	fi
	printf 'rrd-supervise: %s\n' "$*" 2>/dev/null >>"$log" || true
}

rr3_sv_stop() {
	[ -n "${child:-}" ] && kill "$child" 2>/dev/null
	return 0
}

# 子进程 pid 位写口（S49-467）：先摘链再 noclobber 独占建，防 pid 位被符号
# 链接占住时 root 壳截断链接目标（同 S49-460 族）。
rr3_sv_pid_set() {
	rm -f "$child_pid_file" 2>/dev/null || true
	(set -C; printf '%s\n' "$1" 2>/dev/null >"$child_pid_file") || true
}

# 控制台捕获（批474）：rrd 的横幅与"日志 sink 装好之前"的早期失败只走 stdout/
# stderr，而 start-stop-daemon -b 把它们丢进 /dev/null——现场只剩"未存活"一句。
# 每次拉起前把上一代控制台轮转为 `.1`（旧 `.1` 覆盖）再新建本次输出（rrd 启动后
# 留痕改走自己的 sink，文件不会继续长）。轮转而非截断：崩溃重启窗口内上一代的
# 横幅/早期失败行仍留 `.1`，跨重启 rollover 不丢面。
#
# 为什么用 printf 而不是 `:`（批475 CI 实测根因）：`:` 是 POSIX **特殊内建**，
# 重定向失败会让整个非交互 shell 退出（dash 实测 rc=2；BusyBox ash 同族语义）。
# 控制台不可写（/var/log 未挂/只读）时，守护壳会当场消失、rrd 也不会再被拉起——
# 正是"守护壳反而成了单点"。printf 是普通内建，失败只返回非零，交调用方走降级。
# 2>/dev/null 写在重定向链**前面**：重定向从左到右处理，写后面拦不住本次报错。
rr3_sv_console_reset() {
	if [ -L "$console" ] || { [ -e "$console" ] && [ ! -f "$console" ]; }; then
		rm -f "$console" 2>/dev/null || true
	elif [ -f "$console" ]; then
		rm -f "${console}.1" 2>/dev/null || true
		mv "$console" "${console}.1" 2>/dev/null || true
	fi
	# 先摘链 + noclobber 独占建（S49-460）：控制台位被符号链接占住时不得截断目标。
	(set -C; printf '' 2>/dev/null >"$console") || return 1
	return 0
}

# 心跳龄读取（批920）：内容 = rrd 落的 epoch 秒。三种读不出有效龄的情形返回
# -1（判龄跳过）：文件读不到 / 内容非纯数字 / 时钟早于 2001-09（无 RTC 板
# 首启，rrd 侧本就不写，但陈旧文件可能残留 0）。时钟跳变（心跳在未来）视作
# 刚跳过——不因校时回拨误杀。返回 -1 时假死判定退回"只判退出码"原语义。
rr3_sv_hb_age() {
	[ -f "$heartbeat" ] && [ ! -L "$heartbeat" ] || { echo -1; return; }
	hb=$(dd if="$heartbeat" bs=64 count=1 2>/dev/null | tr -d '[:space:]') || {
		echo -1
		return
	}
	case "$hb" in
	'' | *[!0-9]*)
		echo -1
		return
		;;
	esac
	# 超长数字串（损坏/垃圾心跳）：dash 的 `[ -lt ]` 与 `$(( ))` 报 Illegal number
	# 会让非交互 shell 退出（守护壳单点）——先按长度拒，回到"读不出有效龄"。
	if [ "${#hb}" -gt 12 ]; then
		echo -1
		return
	fi
	[ "$hb" -lt 1000000000 ] && {
		echo -1
		return
	}
	now=$(date +%s)
	[ "$hb" -gt "$now" ] && {
		echo 0
		return
	}
	echo $((now - hb))
}

# 持久位探测（批921 B）：注入了持久目录才探测——mkdir + 写探针，成功把壳日志
# 与控制台指到持久位（掉电可回溯）；失败回落当前值（缺省 /var/log 或显式注入）
# 并点名一行——观测面降级不阻断启动（批477 材料原则）。每次壳启动跑一次。
rr3_sv_persist_probe() {
	[ -n "$persist_dir" ] || return 0
	# 探针用 printf 而非 `:`：`:` 是 POSIX 特殊内建，重定向失败会让整个非交互
	# shell 退出（dash 实测 rc=2）——目录已存在但不可写/探针位被占时，壳会当场
	# 消失而不是回落（同 rr3_sv_console_reset 批475 根因）。
	if mkdir -p "$persist_dir" 2>/dev/null \
		&& rm -f "$persist_dir/.probe" 2>/dev/null \
		&& (set -C; printf '' 2>/dev/null >"$persist_dir/.probe"); then
		rm -f "$persist_dir/.probe"
		log="$persist_dir/rrd-supervise.log"
		console="$persist_dir/rrd-console.log"
	else
		persist_dir=""
		rr3_sv_log "持久日志位不可写（RR3_SUPERVISE_PERSIST_DIR=${RR3_SUPERVISE_PERSIST_DIR}），回落 ${log}——日志留存降级"
	fi
}

# 崩溃快照（批921 C）：子进程非 0 退出且非本壳主动停止时，把 rrd/unit 日志目录
# 整拷到快照位（固定名 latest：旧份先删 = 保留最近一份，真板判据"只有一份"）。
# 稳态不写闪存（正常退出与 TERM 停止不快照）；快照位不可建/复制失败只点名，
# 不阻断重启——观测通道故障不放大成可用性故障。
rr3_sv_snapshot() {
	[ "$rc" -ne 0 ] || return 0
	[ -n "$snap_src" ] && [ -n "$snap_dir" ] || return 0
	[ -d "$snap_src" ] || return 0
	if ! mkdir -p "$snap_dir" 2>/dev/null; then
		rr3_sv_log "崩溃快照位不可建（${snap_dir}）——本轮现场不落闪存"
		return 0
	fi
	rm -rf "${snap_dir:?}/latest" 2>/dev/null || true
	if cp -r "$snap_src" "$snap_dir/latest" 2>/dev/null; then
		cname=${console##*/}
		for cf in "$console" "${console}.1"; do
			[ -f "$cf" ] && [ ! -L "$cf" ] || continue
			suffix=
			[ "$cf" = "${console}.1" ] && suffix=.1
			cp "$cf" "$snap_dir/latest/${cname}${suffix}" 2>/dev/null || true
		done
		rr3_sv_log "崩溃快照已钉（rc=${rc}，${snap_dir}/latest，保留最近一份）"
	else
		rr3_sv_log "崩溃快照复制失败（${snap_src} → ${snap_dir}/latest）——本轮现场不落闪存"
	fi
}

# 心跳轮询相位（批1031 拆自主循环）：kill -0 探活 + 心跳判龄交替；连续两拍
# 超龄判 rrd 假死（进程活着但心跳停更），KILL 后由主循环 wait 收尸按崩溃路径重启。
rr3_sv_poll() {
	c=$1
	stale=0
	while :; do
		kill -0 "$c" 2>/dev/null || break
		if [ "$stop" -ne 0 ]; then
			now=$(date +%s)
			if [ "$((now - stop_at))" -ge 3 ]; then
				rr3_sv_log "终止等待超 3s 子进程未退，KILL（pid=${c}）"
				kill -KILL "$c" 2>/dev/null
				break
			fi
			sleep 1
			continue
		fi
		age=$(rr3_sv_hb_age)
		if [ "$age" -ge 0 ] && [ "$age" -gt "$hb_age" ]; then
			stale=$((stale + 1))
			rr3_sv_log "心跳超龄 ${age}s > ${hb_age}s（第 ${stale}/2 次，${heartbeat}）"
			if [ "$stale" -ge 2 ]; then
				rr3_sv_log "rrd 假死判定成立（进程活着但心跳停更），KILL 后按崩溃路径重启"
				kill -KILL "$c" 2>/dev/null
				break
			fi
		else
			stale=0
		fi
		sleep "$poll"
	done
}

# 环境注入形制门（S49-520）：间隔/步长/龄非法值（空串/非数字/多小数点）会让
# sleep 立刻失败——崩溃环下变成零间隔重启风暴（CPU 打满 + 日志洪泛 + 闪存磨损）；
# hb_age 非法则每拍 `[ -gt ]` 报 Illegal number。非法回落缺省并点名一行。
rr3_sv_chk() { # <变量名> <缺省> <整数only:1/0>
	eval "rr3_sv_v=\${$1}"
	case "$rr3_sv_v" in
	'' | *[!0-9.]* | .* | *. | *.*.*) rr3_sv_v="" ;;
	esac
	if [ -n "$rr3_sv_v" ] && [ "$3" = 1 ]; then
		case "$rr3_sv_v" in *.*) rr3_sv_v="" ;; esac
	fi
	if [ -n "$rr3_sv_v" ]; then
		eval "$1=\$rr3_sv_v"
		return 0
	fi
	eval "rr3_sv_o=\${$1}"
	eval "$1=\$2"
	rr3_sv_log "环境注入形制非法：$1='$rr3_sv_o'，回落 '$2'（零间隔会成重启风暴）"
}

rr3_sv_env() {
	rr3_sv_chk restart_secs 2 1
	rr3_sv_chk poll 5 0
	rr3_sv_chk hb_age 45 1
}

# 主循环：bin + 参数由调用方给（S99rrd 传 /usr/bin/rrd 与三参数）。
rr3_sv_main() {
	bin=$1
	shift
	if [ ! -x "$bin" ]; then
		rr3_sv_log "目标不可执行：${bin}（镜像装配缺件，拒绝空转）"
		return 1
	fi
	rr3_sv_persist_probe
	rr3_sv_env
	stop=0
	stop_at=0
	child=""
	# trap 只置位并转交信号：真正的重启判定在 wait 返回后做，避免 trap 里起进程。
	trap 'stop=1; stop_at=$(date +%s); rr3_sv_stop' TERM INT
	rr3_sv_log "启动（rrd=${bin}，restart=${restart_secs}s）"
	n=0
	while [ "$stop" -eq 0 ]; do
		if rr3_sv_console_reset; then
			"$bin" "$@" >"$console" 2>&1 &
		else
			rr3_sv_log "控制台捕获不可用（${console} 不可写），本次输出丢弃"
			"$bin" "$@" &
		fi
		child=$!
		rr3_sv_pid_set "$child"
		# 轮询等待（批920）：`wait` 阻塞到子进程退出，判龄没有运行机会——改
		# 短轮询（kill -0 探活 + 心跳判龄交替）。子进程退出即出环，wait 收尸
		# 取 rc（被 KILL 的 rc=137，走与崩溃相同的非 0 重启路径）。轮询期间
		# TERM/INT 仍走 trap 转交（stop 置位 + kill 子进程 → 下轮探活失败出环）。
		rr3_sv_poll "$child"
		wait "$child"
		rc=$?
		rm -f "$child_pid_file"
		child=""
		[ "$stop" -ne 0 ] && break
		rr3_sv_snapshot
		if [ "$rc" -eq 0 ]; then
			rr3_sv_log "rrd 正常退出（rc=0），不再拉起"
			return 0
		fi
		n=$((n + 1))
		rr3_sv_log "rrd 退出 rc=${rc}（第 ${n} 次），${restart_secs}s 后重启"
		sleep "$restart_secs"
	done
	rr3_sv_log "收到终止信号，已转交 rrd 并退出"
	return 0
}

# 自检册（批921 拆出）：夹具与判据例住 rrd-supervise-selftest.sh，在机制函数
# 定义后 source（bash 动态作用域）；`--self-test` 入口留在主册尾部。
. "$(dirname "$0")/rrd-supervise-selftest.sh"

if [ "${1:-}" = "--self-test" ]; then
	rr3_sv_selftest
	exit $?
fi
if [ $# -lt 1 ]; then
	echo "用法: $0 <rrd 可执行文件> [rrd 参数…] | --self-test" >&2
	exit 2
fi
rr3_sv_main "$@"

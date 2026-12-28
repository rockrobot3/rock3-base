#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# RK3566 真板演练脚本（P19 B1 / §0.11 行 5/8）：到板即跑，不依赖宿主网络。
# 四件：装载门正例（运行中服务）与负例（影子树坏接线档拒起）、日志留存
# （kill -9 后重启记录 + 崩溃快照）、假死双向（STOP 60s 内重启 / CONT 不误杀）、
# reboot 留存两阶段（boot-mark → 重启 → boot-check）。
#
# 判据真值：S13-2「kill -STOP 重启时延 ≤60s、kill -CONT 零误杀」；S13-1 日志
# 留存与 crash 快照；#20 装载门正反例。负例只动临时影子树，装机树字节不动。
# 环境变量仅用于宿主 --self-test 注入夹具；真板走缺省路径。
# 用法：rk3566-drill.sh gate|logs|hang|boot-mark|boot-check|all|--self-test
set -u

SUP_LOG=${RR3_DRILL_SUP_LOG:-/data/rr3/logs/rrd-supervise.log}
CHILD_PID=${RR3_DRILL_CHILD_PID:-/var/run/rrd-child.pid}
SNAP=${RR3_DRILL_SNAP:-/data/rr3/crash/latest}
SINK=${RR3_DRILL_SINK:-/var/run/rock3-ipc.sock.log/rrd.log}
HB=${RR3_DRILL_HB:-/var/run/rrd.heartbeat}
RRD_BIN=${RR3_DRILL_RRD:-/usr/bin/rrd}
INST=${RR3_DRILL_INST:-/usr/lib/rockrobot3}
PROFILE=${RR3_DRILL_PROFILE:-/usr/lib/rockrobot3/profiles/variants/distro.toml}
STOP_MAX=${RR3_DRILL_STOP_MAX:-75}
HANG_LIMIT=${RR3_DRILL_HANG_LIMIT:-60}
CONT_HOLD=${RR3_DRILL_CONT_HOLD:-10}
CONT_WAIT=${RR3_DRILL_CONT_WAIT:-12}
dl_fail=0

rr3_dl_ok() { echo "  PASS  $1"; }
rr3_dl_bad() {
	echo "  FAIL  $1" >&2
	dl_fail=1
}

rr3_dl_pid_alive() {
	[ -n "${1:-}" ] && kill -0 "$1" 2>/dev/null
}

rr3_dl_pid() {
	[ -f "$CHILD_PID" ] && [ ! -L "$CHILD_PID" ] || return 1
	p=$(dd if="$CHILD_PID" bs=32 count=1 2>/dev/null | tr -d '[:space:]') || return 1
	case "$p" in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#p}" -le 10 ] || return 1
	echo "$p"
}

rr3_dl_lines() {
	[ -f "$1" ] && [ ! -L "$1" ] || return 1
	dd if="$1" bs=4096 count=64 2>/dev/null | wc -l | tr -d '[:space:]'
}

rr3_dl_sup_ok() {
	[ -f "$SUP_LOG" ] && [ ! -L "$SUP_LOG" ]
}

rr3_dl_sup_tail() {
	rr3_dl_sup_ok || return 1
	dd if="$SUP_LOG" bs=4096 count=64 2>/dev/null | tail -n +"$1"
}

rr3_dl_sup_bytes() {
	rr3_dl_sup_ok || return 1
	wc -c 2>/dev/null <"$SUP_LOG" | tr -d '[:space:]'
}

# 壳日志增量（S49-509）：按字节偏移读新增段；日志轮转后现文件更短，整份即新增。
# 旧实现按行号 tail -n +N：演练窗口内撞上 64KiB 轮转时新文件行数远小于基线，
# 读到空串，把"已判定假死"误报成"壳日志无假死判定行"。
rr3_dl_sup_since() {
	rr3_dl_sup_ok || return 1
	cur=$(rr3_dl_sup_bytes) || return 1
	case "$cur" in
	'' | *[!0-9]*) return 1 ;;
	esac
	if [ "$cur" -lt "$1" ]; then
		dd if="$SUP_LOG" bs=4096 count=64 2>/dev/null
		return 0
	fi
	tail -c +"$(($1 + 1))" "$SUP_LOG" 2>/dev/null
}

rr3_dl_wait_new() {
	i=0
	while [ "$i" -lt "$2" ]; do
		np=$(rr3_dl_pid 2>/dev/null)
		if [ -n "$np" ] && [ "$np" != "$1" ] && rr3_dl_pid_alive "$np"; then
			echo "$np"
			return 0
		fi
		sleep 1
		i=$((i + 1))
	done
	return 1
}

rr3_dl_hb_age() {
	[ -f "$HB" ] && [ ! -L "$HB" ] || return 1
	hb=$(dd if="$HB" bs=64 count=1 2>/dev/null | tr -d '[:space:]') || return 1
	case "$hb" in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#hb}" -le 12 ] && [ "$hb" -ge 1000000000 ] || return 1
	now=$(date +%s)
	[ "$hb" -gt "$now" ] && {
		echo 0
		return 0
	}
	echo $((now - hb))
}

rr3_dl_gate_pos() {
	pid=$(rr3_dl_pid 2>/dev/null)
	if ! rr3_dl_pid_alive "$pid"; then
		rr3_dl_bad "装载门正例：rrd 子进程不在（pid=${pid:-空}，先查 ${SUP_LOG}）"
		return 1
	fi
	cmd=$(tr '\000' ' ' 2>/dev/null <"/proc/$pid/cmdline")
	case "$cmd" in
	*--profile*"$PROFILE"*--contracts* | *--contracts*--profile*"$PROFILE"*) ;;
	*)
		rr3_dl_bad "装载门正例：rrd 命令行缺 --profile/--contracts（cmdline=${cmd}）"
		return 1
		;;
	esac
	if [ -f "$SINK" ] && [ ! -L "$SINK" ] \
		&& grep -q 'boot 序（' "$SINK" && grep -q '进入 accept' "$SINK"; then
		rr3_dl_ok "装载门正例：rrd(pid=${pid}) 带 --profile/--contracts，sink 见 boot 序与进入 accept"
		return 0
	fi
	rr3_dl_bad "装载门正例：sink 缺 boot 序/进入 accept（${SINK}；console=${SUP_LOG%/*}/rrd-console.log）"
	return 1
}

rr3_dl_shadow_prep() {
	mkdir -p "$1/usr/lib" || return 1
	cp -R "$INST" "$1/usr/lib/rockrobot3" || return 1
	wiring="$1/usr/lib/rockrobot3/hardware/machines/distro.toml"
	[ -f "$wiring" ] || return 1
	sed '/^rated_a/d' "$wiring" >"$wiring.tmp" || return 1
	mv "$wiring.tmp" "$wiring" || return 1
	! grep -q '^rated_a' "$wiring"
}

rr3_dl_neg_wait() {
	i=0
	while [ "$i" -lt 30 ]; do
		if ! kill -0 "$1" 2>/dev/null; then
			wait "$1"
			NEG_RC=$?
			return 0
		fi
		sleep 1
		i=$((i + 1))
	done
	kill -KILL "$1" 2>/dev/null
	wait "$1" 2>/dev/null
	NEG_RC=124
}

rr3_dl_gate_neg() {
	tmp=$(mktemp -d "${TMPDIR:-/tmp}/rr3-drill.XXXXXX") || return 1
	if ! rr3_dl_shadow_prep "$tmp"; then
		rr3_dl_bad "装载门负例：影子树准备失败（装机树缺 wiring 或 rated_a 行）"
		rm -rf "$tmp"
		return 1
	fi
	"$RRD_BIN" --socket "$tmp/x.sock" \
		--contracts "$tmp/usr/lib/rockrobot3/contracts" \
		--profile "$tmp/usr/lib/rockrobot3/profiles/variants/distro.toml" \
		>"$tmp/console.log" 2>&1 &
	rr3_dl_neg_wait $!
	log="$tmp/console.log"
	sink="$tmp/x.sock.log/rrd.log"
	if [ "$NEG_RC" -ne 0 ] &&
		{ grep -q '拒绝启动' "$log" 2>/dev/null || grep -q '拒绝启动' "$sink" 2>/dev/null; }; then
		rr3_dl_ok "装载门负例：坏接线档拒起（拒绝启动，rc=${NEG_RC}）"
		rm -rf "$tmp"
		return 0
	fi
	tail_s=$(tail -3 "$log" 2>/dev/null | tr '\n' '|')
	rr3_dl_bad "装载门负例：rc=${NEG_RC}（期望非 0 且见拒绝启动）；末段=${tail_s:-空}"
	rm -rf "$tmp"
	return 1
}

rr3_dl_logs_score() {
	[ "$1" != "$2" ] || return 1
	rr3_dl_pid_alive "$2" || return 1
	[ -f "$3" ] && [ ! -L "$3" ] || return 1
	grep -q 'rc=137' "$3" || return 1
	grep -q '重启' "$3" || return 1
	[ -d "$4" ] && [ -n "$(ls -A "$4" 2>/dev/null)" ] || return 1
	return 0
}

rr3_dl_logs() {
	if ! rr3_dl_sup_ok; then
		rr3_dl_bad "日志留存：壳日志位非普通文件或为符号链接（${SUP_LOG}）"
		return 1
	fi
	if [ ! -s "$SUP_LOG" ]; then
		rr3_dl_bad "日志留存：持久壳日志缺席（${SUP_LOG}；/data 不可写时壳回落 /var/log）"
		return 1
	fi
	old=$(rr3_dl_pid 2>/dev/null)
	if ! rr3_dl_pid_alive "$old"; then
		rr3_dl_bad "日志留存：rrd 子进程不在（pid=${old:-空}），无法做 kill -9 演练"
		return 1
	fi
	kill -9 "$old" 2>/dev/null
	new=$(rr3_dl_wait_new "$old" 15) || {
		rr3_dl_bad "日志留存：kill -9 后 15s 内未见新 rrd（old=${old}）"
		return 1
	}
	if rr3_dl_logs_score "$old" "$new" "$SUP_LOG" "$SNAP"; then
		rr3_dl_ok "日志留存：kill -9(${old})→重启(${new}) 见 rc=137 与重启行，快照 ${SNAP} 在位"
		return 0
	fi
	rr3_dl_bad "日志留存：kill -9(${old})→(${new}) 判据未全中（需 rc=137 + 重启 + 非空快照 ${SNAP}）"
	return 1
}

rr3_dl_boot_mark() {
	dir=${SUP_LOG%/*}
	[ -d "$dir" ] || mkdir -p "$dir" 2>/dev/null
	bid=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null)
	lines=$(rr3_dl_lines "$SUP_LOG") || {
		rr3_dl_bad "reboot 留存：壳日志不可读（${SUP_LOG}），boot-mark 拒记（无行数基线）"
		return 1
	}
	marker="$dir/.drill-boot"
	rm -f "$marker" 2>/dev/null || true
	if ! (set -C; printf '%s %s\n' "${bid:-unknown}" "${lines:-0}" >"$marker" 2>/dev/null); then
		rr3_dl_bad "reboot 留存：标记写入失败（${marker}）"
		return 1
	fi
	echo "PASS  reboot 留存：已记 boot_id=${bid:-unknown} log_lines=${lines:-0}；重启后执行 rk3566-drill boot-check"
	return 0
}

rr3_dl_mark_rd() {
	[ -f "$1" ] && [ ! -L "$1" ] || return 1
	m=$(dd if="$1" bs=128 count=1 2>/dev/null) || return 1
	set -- $m
	[ "$#" -eq 2 ] || return 1
	case "$2" in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#2}" -le 12 ] || return 1
	echo "$1 $2"
}

rr3_dl_boot_check() {
	marker=${SUP_LOG%/*}/.drill-boot
	mk=$(rr3_dl_mark_rd "$marker") || {
		rr3_dl_bad "reboot 留存：缺/坏标记 ${marker}（须普通文件两字段 boot_id 行数；先跑 boot-mark）"
		return 1
	}
	set -- $mk
	old_bid=${1:-}
	old_lines=${2:-0}
	bid=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null)
	lines=$(rr3_dl_lines "$SUP_LOG") || {
		rr3_dl_bad "reboot 留存：壳日志不可读（${SUP_LOG}）"
		return 1
	}
	if [ -n "$old_bid" ] && [ "$bid" != "$old_bid" ] && [ "${lines:-0}" -gt "${old_lines:-0}" ]; then
		rr3_dl_ok "reboot 留存：boot_id ${old_bid}→${bid}，壳日志 ${old_lines}→${lines} 行跨重启保留"
		rm -f "$marker"
		return 0
	fi
	rr3_dl_bad "reboot 留存：未跨重启或日志未续写（boot_id ${old_bid}→${bid}，行 ${old_lines}→${lines}）"
	return 1
}

rr3_dl_hang_stop() {
	pid=$(rr3_dl_pid 2>/dev/null)
	if ! rr3_dl_pid_alive "$pid"; then
		rr3_dl_bad "假死 STOP：rrd 子进程不在（pid=${pid:-空}）"
		return 1
	fi
	age=$(rr3_dl_hb_age) || {
		rr3_dl_bad "假死 STOP：心跳不可读（${HB}），先确认 rrd 喂狗在写"
		return 1
	}
	if [ "$age" -gt 15 ]; then
		rr3_dl_bad "假死 STOP：演练前心跳已超龄 ${age}s > 15s（先排除既有假死）"
		return 1
	fi
	before=$(rr3_dl_sup_bytes) || {
		rr3_dl_bad "假死 STOP：壳日志不可读（${SUP_LOG}）"
		return 1
	}
	t0=$(date +%s)
	kill -STOP "$pid" 2>/dev/null
	new=$(rr3_dl_wait_new "$pid" "$STOP_MAX") || {
		kill -CONT "$pid" 2>/dev/null
		rr3_dl_bad "假死 STOP：${STOP_MAX}s 内未重启（pid=${pid} 仍 STOP）"
		return 1
	}
	t1=$(date +%s)
	elapsed=$((t1 - t0))
	delta=$(rr3_dl_sup_since "$before") || {
		rr3_dl_bad "假死 STOP：壳日志尾读失败（${SUP_LOG}）"
		return 1
	}
	case "$delta" in
	*假死判定成立*) ;;
	*)
		rr3_dl_bad "假死 STOP：重启 ${elapsed}s 但壳日志无假死判定行"
		return 1
		;;
	esac
	if [ "$elapsed" -gt "$HANG_LIMIT" ]; then
		rr3_dl_bad "假死 STOP：重启时延 ${elapsed}s > ${HANG_LIMIT}s（违约 S13-2）"
		return 1
	fi
	rr3_dl_ok "假死 STOP：${elapsed}s 内判死并重启（${pid}→${new}，≤${HANG_LIMIT}s）"
	return 0
}

rr3_dl_hang_cont() {
	pid=$(rr3_dl_pid 2>/dev/null)
	if ! rr3_dl_pid_alive "$pid"; then
		rr3_dl_bad "假死 CONT：rrd 子进程不在（pid=${pid:-空}）"
		return 1
	fi
	before=$(rr3_dl_sup_bytes) || {
		rr3_dl_bad "假死 CONT：壳日志不可读（${SUP_LOG}）"
		return 1
	}
	kill -STOP "$pid" 2>/dev/null
	sleep "$CONT_HOLD"
	kill -CONT "$pid" 2>/dev/null
	sleep "$CONT_WAIT"
	np=$(rr3_dl_pid 2>/dev/null)
	delta=$(rr3_dl_sup_since "$before") || {
		rr3_dl_bad "假死 CONT：壳日志尾读失败（${SUP_LOG}）"
		return 1
	}
	killed=0
	printf '%s' "$delta" | grep -q '假死判定成立' && killed=1
	if [ "$np" = "$pid" ] && rr3_dl_pid_alive "$pid" && [ "$killed" -eq 0 ]; then
		rr3_dl_ok "假死 CONT：STOP ${CONT_HOLD}s 后 CONT 同 pid(${pid}) 存活、零误杀"
		return 0
	fi
	rr3_dl_bad "假死 CONT：pid ${pid}→${np} killed=${killed}（应同 pid 存活且零假死判定）"
	return 1
}

. "$(dirname "$0")/rk3566-drill-selftest.sh"

rr3_dl_usage() {
	echo "用法: $0 gate|logs|hang|boot-mark|boot-check|all|--self-test"
	exit "${1:-2}"
}

rr3_dl_all() {
	rr3_dl_gate_pos || true
	rr3_dl_gate_neg || true
	rr3_dl_logs || true
	rr3_dl_hang_stop || true
	rr3_dl_hang_cont || true
}

case "${1:-}" in
gate)
	rr3_dl_gate_pos || true
	rr3_dl_gate_neg || true
	;;
logs) rr3_dl_logs || true ;;
hang)
	rr3_dl_hang_stop || true
	rr3_dl_hang_cont || true
	;;
boot-mark) rr3_dl_boot_mark || true ;;
boot-check) rr3_dl_boot_check || true ;;
all) rr3_dl_all ;;
--self-test)
	rr3_dl_selftest
	exit $?
	;;
*) rr3_dl_usage 2 ;;
esac
exit "$dl_fail"

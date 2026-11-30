#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# rrd 守护壳（出厂轨，批469）：与发行版 rrd.service 的 Restart=always /
# RestartSec=2 同源。为什么需要：BusyBox init 的 S99rrd 只起一次，rrd panic /
# 被 OOM / 段错误带走后整机再没有守护进程，只能人工重启；两条轨在"守护进程
# 死亡后是否回来"上不一致（2026-12-01 审计）。
#
# 机制与策略分离：本壳只做"起—等—退避—再起"；重启间隔、日志与子进程 pid
# 文件位置由环境变量注入（缺省即出厂策略，自检用 0 间隔）。rrd 自身的装载门、
# 模块 watchdog 与 systemd 的 WatchdogSec 语义不变——本壳不判活，只判"退出码"。
#
# 退出语义：子进程 rc=0（rrd 收到终止信号后的正常收尾）不再拉起；非 0（崩溃）
# 记一行日志后按间隔重启；本壳收到 TERM/INT 时把信号转交子进程并退出。
set -u

log=${RR3_SUPERVISE_LOG:-/var/log/rrd-supervise.log}
child_pid_file=${RR3_SUPERVISE_CHILD_PID:-/var/run/rrd-child.pid}
restart_secs=${RR3_SUPERVISE_RESTART_SECS:-2}

# 日志有界（批470）：崩溃环下每 2s 一行，无上界会持续吃 /var/log（tmpfs，吃的是
# 内存）。单代轮转与 rrd 自身日志同策：超 64KiB 即把当前文件挪成 .1（旧 .1 覆盖），
# 新文件重新计——上界 = 64KiB × 2，崩溃原因保留最近一代足够定位。
rr3_sv_log() {
	sz=$(wc -c <"$log" 2>/dev/null || echo 0)
	if [ "${sz:-0}" -gt 65536 ]; then
		rm -f "${log}.1" 2>/dev/null || true
		mv "$log" "${log}.1" 2>/dev/null || true
	fi
	printf 'rrd-supervise: %s\n' "$*" >>"$log" 2>/dev/null || true
}

rr3_sv_stop() {
	[ -n "${child:-}" ] && kill "$child" 2>/dev/null
	return 0
}

# 主循环：bin + 参数由调用方给（S99rrd 传 /usr/bin/rrd 与三参数）。
rr3_sv_main() {
	bin=$1
	shift
	if [ ! -x "$bin" ]; then
		rr3_sv_log "目标不可执行：${bin}（镜像装配缺件，拒绝空转）"
		return 1
	fi
	stop=0
	child=""
	# trap 只置位并转交信号：真正的重启判定在 wait 返回后做，避免 trap 里起进程。
	trap 'stop=1; rr3_sv_stop' TERM INT
	rr3_sv_log "启动（rrd=${bin}，restart=${restart_secs}s）"
	n=0
	while [ "$stop" -eq 0 ]; do
		"$bin" "$@" &
		child=$!
		printf '%s\n' "$child" >"$child_pid_file" 2>/dev/null || true
		wait "$child"
		rc=$?
		rm -f "$child_pid_file"
		child=""
		[ "$stop" -ne 0 ] && break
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

# 自检（CI 宿主面，不碰真 rrd）：① 失败一次后 rc=0 → 恰好拉起两次且不再拉起；
# ② TERM → 子进程被转交并退出。路径与间隔全走上面的注入点，夹具在临时目录。
rr3_sv_selftest() {
	dir=$(mktemp -d) || return 1
	trap 'rm -rf "$dir"' EXIT
	fail=0
	cat >"$dir/fake" <<'EOS'
#!/bin/sh
d=$(dirname "$0")
n=$(cat "$d/n" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" >"$d/n"
[ "$n" -ge 2 ] && exit 0
exit 7
EOS
	cat >"$dir/idle" <<'EOS'
#!/bin/sh
exec sleep 30
EOS
	cat >"$dir/ok" <<'EOS'
#!/bin/sh
exit 0
EOS
	chmod 0755 "$dir/fake" "$dir/idle" "$dir/ok"
	RR3_SUPERVISE_LOG="$dir/log1" RR3_SUPERVISE_CHILD_PID="$dir/pid1" \
		RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/fake" >/dev/null 2>&1 || fail=1
	if [ "$(cat "$dir/n" 2>/dev/null)" = 2 ] \
		&& grep -q 'rc=7' "$dir/log1" && grep -q '正常退出' "$dir/log1"; then
		echo "PASS  self-test/失败一次后正常退出（恰好拉起两次）"
	else
		echo "FAIL  self-test/失败一次后正常退出"
		fail=1
	fi
	RR3_SUPERVISE_LOG="$dir/log2" RR3_SUPERVISE_CHILD_PID="$dir/pid2" \
		RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/idle" >/dev/null 2>&1 &
	sv=$!
	sleep 1
	kill -TERM "$sv" 2>/dev/null
	wait "$sv"
	rc=$?
	if [ "$rc" -eq 0 ] && grep -q '收到终止信号' "$dir/log2"; then
		echo "PASS  self-test/TERM 转交子进程并退出"
	else
		echo "FAIL  self-test/TERM 转交（rc=${rc}）"
		fail=1
	fi
	printf '%70000s\n' '' >"$dir/log3"
	RR3_SUPERVISE_LOG="$dir/log3" RR3_SUPERVISE_CHILD_PID="$dir/pid3" \
		RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/ok" >/dev/null 2>&1 || fail=1
	sz3=$(wc -c <"$dir/log3" 2>/dev/null || echo 0)
	if [ "${sz3:-0}" -lt 512 ] && [ -f "$dir/log3.1" ]; then
		echo "PASS  self-test/日志超界轮转（上界 64KiB×2）"
	else
		echo "FAIL  self-test/日志轮转（当前 ${sz3} 字节）"
		fail=1
	fi
	return "$fail"
}

if [ "${1:-}" = "--self-test" ]; then
	rr3_sv_selftest
	exit $?
fi
if [ $# -lt 1 ]; then
	echo "用法: $0 <rrd 可执行文件> [rrd 参数…] | --self-test" >&2
	exit 2
fi
rr3_sv_main "$@"

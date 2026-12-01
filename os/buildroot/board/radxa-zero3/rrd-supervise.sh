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
# 控制台：每次拉起前截断并接住 rrd 的 stdout/stderr（/var/log/rrd-console.log）——
# start-stop-daemon -b 会丢弃它们，早期失败否则只剩"未存活"一句。
set -u

log=${RR3_SUPERVISE_LOG:-/var/log/rrd-supervise.log}
child_pid_file=${RR3_SUPERVISE_CHILD_PID:-/var/run/rrd-child.pid}
console=${RR3_SUPERVISE_CONSOLE:-/var/log/rrd-console.log}
restart_secs=${RR3_SUPERVISE_RESTART_SECS:-2}

# 日志有界（批470）：崩溃环下每 2s 一行，无上界会持续吃 /var/log（tmpfs，吃的是
# 内存）。单代轮转与 rrd 自身日志同策：超 64KiB 即把当前文件挪成 .1（旧 .1 覆盖），
# 新文件重新计——上界 = 64KiB × 2，崩溃原因保留最近一代足够定位。
rr3_sv_log() {
	# 先判存在再读：`wc < 不存在` 在 dash 下是重定向失败（非致命但每次刷一行
	# stderr 噪音），首写日志时现场多一条"cannot open"。
	if [ -f "$log" ]; then
		sz=$(wc -c <"$log" 2>/dev/null || echo 0)
	else
		sz=0
	fi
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

# 控制台捕获（批474）：rrd 的横幅与"日志 sink 装好之前"的早期失败只走 stdout/
# stderr，而 start-stop-daemon -b 把它们丢进 /dev/null——现场只剩"未存活"一句。
# 每次拉起前截断并接住本次输出（rrd 启动后留痕改走自己的 sink，文件不会继续长）。
#
# 为什么用 printf 而不是 `:`（批475 CI 实测根因）：`:` 是 POSIX **特殊内建**，
# 重定向失败会让整个非交互 shell 退出（dash 实测 rc=2；BusyBox ash 同族语义）。
# 控制台不可写（/var/log 未挂/只读）时，守护壳会当场消失、rrd 也不会再被拉起——
# 正是"守护壳反而成了单点"。printf 是普通内建，失败只返回非零，交调用方走降级。
# 2>/dev/null 写在重定向链**前面**：重定向从左到右处理，写后面拦不住本次报错。
rr3_sv_console_reset() {
	printf '' 2>/dev/null >"$console" || return 1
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
		if rr3_sv_console_reset; then
			"$bin" "$@" >"$console" 2>&1 &
		else
			rr3_sv_log "控制台捕获不可用（${console} 不可写），本次输出丢弃"
			"$bin" "$@" &
		fi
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

# 自检夹具：四个假目标——失败一次再成功 / 常驻并报就绪 / 正常退出 / 带 stderr 噪声。
rr3_sv_st_fixtures() {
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
: >"$(dirname "$0")/ready"
exec sleep 30
EOS
	cat >"$dir/ok" <<'EOS'
#!/bin/sh
exit 0
EOS
	cat >"$dir/noisy" <<'EOS'
#!/bin/sh
echo "console-boom" >&2
exit 0
EOS
	chmod 0755 "$dir/fake" "$dir/idle" "$dir/ok" "$dir/noisy"
}

# 例一：失败一次（rc=7）后再成功退出（rc=0）——恰好拉起两次且不再拉起。
rr3_sv_st_restart() {
	RR3_SUPERVISE_LOG="$dir/log1" RR3_SUPERVISE_CHILD_PID="$dir/pid1" \
		RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/fake" >/dev/null 2>"$dir/err1" || fail=1
	if [ "$(cat "$dir/n" 2>/dev/null)" = 2 ] \
		&& grep -q 'rc=7' "$dir/log1" && grep -q '正常退出' "$dir/log1"; then
		echo "PASS  self-test/失败一次后正常退出（恰好拉起两次）"
	else
		echo "FAIL  self-test/失败一次后正常退出（n=$(cat "$dir/n" 2>/dev/null || echo 无)；log=$(head -3 "$dir/log1" 2>/dev/null | tr '\n' '|')；err=$(head -2 "$dir/err1" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例二：TERM 转交。就绪再发信号（批475）：子进程未起就 TERM 会打在"trap 尚未
# 安装"的窗口，外壳按默认动作退出（rc=143）——本用例曾在共享 runner 上偶发假红。
# ready 由 idle 在 exec 前创建，而 trap 安装先于 spawn，见 ready 即证明信号必被接管。
rr3_sv_st_term() {
	RR3_SUPERVISE_LOG="$dir/log2" RR3_SUPERVISE_CHILD_PID="$dir/pid2" \
		RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/idle" >/dev/null 2>"$dir/err2" &
	sv=$!
	i=0
	while [ "$i" -lt 50 ] && [ ! -f "$dir/ready" ]; do
		sleep 0.1
		i=$((i + 1))
	done
	if [ ! -f "$dir/ready" ]; then
		echo "FAIL  self-test/TERM 用例准备超时（ls=$(ls "$dir" 2>/dev/null | tr '\n' ',')；log=$(head -3 "$dir/log2" 2>/dev/null | tr '\n' '|')；err=$(head -2 "$dir/err2" 2>/dev/null | tr '\n' '|')）"
		fail=1
		kill -KILL "$sv" 2>/dev/null || true
		wait "$sv" 2>/dev/null || true
		return 0
	fi
	kill -TERM "$sv" 2>/dev/null || true
	wait "$sv"
	rc=$?
	if [ "$rc" -eq 0 ] && grep -q '收到终止信号' "$dir/log2"; then
		echo "PASS  self-test/TERM 转交子进程并退出"
	else
		echo "FAIL  self-test/TERM 转交（rc=${rc}）"
		fail=1
	fi
}

# 例三：日志超界单代轮转（预置 70KB，当前文件必须重新计）。
rr3_sv_st_log() {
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
}

# 例四：控制台捕获（早期失败在 stderr 上也要留下）。
rr3_sv_st_console() {
	RR3_SUPERVISE_LOG="$dir/log4" RR3_SUPERVISE_CHILD_PID="$dir/pid4" \
		RR3_SUPERVISE_CONSOLE="$dir/console4" RR3_SUPERVISE_RESTART_SECS=0 \
		sh "$0" "$dir/noisy" >/dev/null 2>&1 || fail=1
	if grep -q 'console-boom' "$dir/console4" 2>/dev/null; then
		echo "PASS  self-test/控制台输出被截断捕获（早期失败可见）"
	else
		echo "FAIL  self-test/控制台捕获"
		fail=1
	fi
}

# 自检入口：只做夹具创建与汇总，判据各成一例（单函数 <50 行）。
rr3_sv_selftest() {
	dir=$(mktemp -d) || return 1
	trap 'rm -rf "$dir"' EXIT
	fail=0
	rr3_sv_st_fixtures
	rr3_sv_st_restart
	rr3_sv_st_term
	rr3_sv_st_log
	rr3_sv_st_console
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

# SPDX-License-Identifier: Apache-2.0
# rrd-supervise 自检册（批921 自主册拆出，按职责分册）：夹具与判据例各成一例
# 函数，单函数 <50 行。依赖主册全局量（log/console/persist_dir/snap_dir 等）——
# 主册在机制函数定义后 source 本册（bash 动态作用域，同 buildroot-image-check-init
# 拆法）；`sh "$0"` 调用走主册入口，判据与生产同源。
# 自检夹具八个一函数（批1068 拆档，编排收口）：失败一次再成功 / 常驻并报就绪 /
# 正常退出 / 带 stderr 噪声 / 心跳停摆 / 心跳存续 / 快照用假目标 / 超长垃圾心跳。
rr3_sv_fx_fake() {
	cat >"$dir/fake" <<'EOS'
#!/bin/sh
d=$(dirname "$0")
n=$(cat "$d/n" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" >"$d/n"
[ "$n" -ge 2 ] && exit 0
exit 7
EOS
}

rr3_sv_fx_idle() {
	cat >"$dir/idle" <<'EOS'
#!/bin/sh
: >"$(dirname "$0")/ready"
exec sleep 30
EOS
}

rr3_sv_fx_ok() { printf '#!/bin/sh\nexit 0\n' >"$dir/ok"; }

rr3_sv_fx_noisy() { printf '#!/bin/sh\necho "console-boom" >&2\nexit 0\n' >"$dir/noisy"; }

rr3_sv_fx_dead() {
	cat >"$dir/dead" <<'EOS'
#!/bin/sh
d=$(dirname "$0")
n=$(cat "$d/n5" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" >"$d/n5"
[ "$n" -ge 2 ] && exit 0
date +%s >"$d/hb5"
exec sleep 60
EOS
}

rr3_sv_fx_alive() {
	cat >"$dir/alive" <<'EOS'
#!/bin/sh
d=$(dirname "$0")
n=$(cat "$d/n6" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" >"$d/n6"
i=0
while [ "$i" -lt 25 ]; do
	date +%s >"$d/hb6"
	sleep 0.1
	i=$((i + 1))
done
exit 0
EOS
}

rr3_sv_fx_snap() {
	cat >"$dir/snap" <<'EOS'
#!/bin/sh
d=$(dirname "$0")
n=$(cat "$d/n9" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" >"$d/n9"
[ "$n" -ge 2 ] && exit 0
exit 7
EOS
}

rr3_sv_fx_hbjunk() {
	cat >"$dir/hbjunk" <<'EOS'
#!/bin/sh
sleep 0.6
exit 0
EOS
}

rr3_sv_fx_ignterm() {
	cat >"$dir/ignterm" <<'EOS'
#!/bin/sh
trap '' TERM
: >"$(dirname "$0")/ign-ready"
exec sleep 60
EOS
}

rr3_sv_st_fixtures() {
	rr3_sv_fx_fake
	rr3_sv_fx_idle
	rr3_sv_fx_ok
	rr3_sv_fx_noisy
	rr3_sv_fx_dead
	rr3_sv_fx_alive
	rr3_sv_fx_snap
	rr3_sv_fx_hbjunk
	rr3_sv_fx_ignterm
	chmod 0755 "$dir/fake" "$dir/idle" "$dir/ok" "$dir/noisy" "$dir/dead" "$dir/alive" "$dir/snap" "$dir/hbjunk" "$dir/ignterm"
}

# 例一：失败一次（rc=7）后再成功退出（rc=0）——恰好拉起两次且不再拉起。
rr3_sv_st_restart() {
	RR3_SUPERVISE_LOG="$dir/log1" RR3_SUPERVISE_CHILD_PID="$dir/pid1" \
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/fake" >/dev/null 2>"$dir/err1" || fail=1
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
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/idle" >/dev/null 2>"$dir/err2" &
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
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/ok" >/dev/null 2>&1 || fail=1
	sz3=$(wc -c <"$dir/log3" 2>/dev/null || echo 0)
	if [ "${sz3:-0}" -lt 512 ] && [ -f "$dir/log3.1" ]; then
		echo "PASS  self-test/日志超界轮转（上界 64KiB×2）"
	else
		echo "FAIL  self-test/日志轮转（当前 ${sz3} 字节）"
		fail=1
	fi
	mkfifo "$dir/lf"; exec 3<>"$dir/lf"; log="$dir/lf"; rr3_sv_log fifo; exec 3>&-
	[ -f "$dir/lf" ] && [ ! -p "$dir/lf" ] && grep -q fifo "$dir/lf" || { echo "FAIL  self-test/日志 FIFO 位未摘除"; fail=1; }
}

# 例四：控制台捕获（早期失败在 stderr 上也要留下）。
rr3_sv_st_console() {
	printf 'prev-boom\n' >"$dir/console4"
	RR3_SUPERVISE_LOG="$dir/log4" RR3_SUPERVISE_CHILD_PID="$dir/pid4" \
		RR3_SUPERVISE_CONSOLE="$dir/console4" RR3_SUPERVISE_RESTART_SECS=0 \
		RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/noisy" >/dev/null 2>&1 || fail=1
	if grep -q 'console-boom' "$dir/console4" 2>/dev/null \
		&& grep -q 'prev-boom' "$dir/console4.1" 2>/dev/null; then
		echo "PASS  self-test/控制台轮转保留上一代且新版捕获（早期失败不丢）"
	else
		echo "FAIL  self-test/控制台轮转捕获"
		fail=1
	fi
}

# 例五：假死重启（批920 #33）。第一次启动写一次心跳后长眠（进程活着心跳停更
# = 活锁/STOP 的镜像）；短龄阈值 1s + 轮询 0.2s 下壳应连续两次超龄后 KILL 重启，
# 第二次启动 exit 0 终止——判据三件套：假死判定成立、正常退出、恰好两代。
rr3_sv_st_stale() {
	RR3_SUPERVISE_LOG="$dir/log5" RR3_SUPERVISE_CHILD_PID="$dir/pid5" \
		RR3_SUPERVISE_HEARTBEAT="$dir/hb5" RR3_SUPERVISE_HEARTBEAT_AGE=1 \
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 \
		sh "$0" "$dir/dead" >/dev/null 2>"$dir/err5" || fail=1
	if grep -q '假死判定成立' "$dir/log5" 2>/dev/null \
		&& grep -q '正常退出' "$dir/log5" \
		&& [ "$(cat "$dir/n5" 2>/dev/null)" = 2 ]; then
		echo "PASS  self-test/假死判定 KILL 重启（心跳停更两次超龄）"
	else
		echo "FAIL  self-test/假死判定（n=$(cat "$dir/n5" 2>/dev/null || echo 无)；log=$(head -4 "$dir/log5" 2>/dev/null | tr '\n' '|')；err=$(head -2 "$dir/err5" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例六：恢复不误杀（批920 #33 反例）。夹具每 0.1s 刷心跳、2.5s 后自然退出 0
# ——健康进程龄恒小于 1s，壳不得出现超龄点名的假阳性（单次超龄都不许有：
# 误杀会把健康 rrd 重启成可观测的服务抖动）。
rr3_sv_st_alive() {
	RR3_SUPERVISE_LOG="$dir/log6" RR3_SUPERVISE_CHILD_PID="$dir/pid6" \
		RR3_SUPERVISE_HEARTBEAT="$dir/hb6" RR3_SUPERVISE_HEARTBEAT_AGE=1 \
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 \
		sh "$0" "$dir/alive" >/dev/null 2>&1 || fail=1
	if [ "$(cat "$dir/n6" 2>/dev/null)" = 1 ] && ! grep -q '心跳超龄' "$dir/log6" 2>/dev/null; then
		echo "PASS  self-test/健康心跳不误杀（零超龄点名，恰一代）"
	else
		echo "FAIL  self-test/健康心跳不误杀（n=$(cat "$dir/n6" 2>/dev/null || echo 无)；log=$(head -3 "$dir/log6" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例七：持久日志位接管（批921 B，#32）。注入可写持久目录 → 壳日志/控制台指到
# 持久位（掉电可回溯语义），探针 .probe 用完即清；点名行落在持久位。
rr3_sv_st_persist_ok() {
	RR3_SUPERVISE_LOG="$dir/fb7.log" RR3_SUPERVISE_CHILD_PID="$dir/pid7" \
		RR3_SUPERVISE_PERSIST_DIR="$dir/pok" RR3_SUPERVISE_RESTART_SECS=0 \
		RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/ok" >/dev/null 2>&1 || fail=1
	if [ -f "$dir/pok/rrd-supervise.log" ] \
		&& grep -q '启动' "$dir/pok/rrd-supervise.log" \
		&& [ ! -e "$dir/pok/.probe" ]; then
		echo "PASS  self-test/持久日志位接管（探针清理、日志常驻持久位）"
	else
		echo "FAIL  self-test/持久日志位（ls=$(ls -a "$dir/pok" 2>/dev/null | tr '\n' ',')）"
		fail=1
	fi
}

# 例八：持久位不可写回落（批921 B 反例）。目录 0555 只读写不进——壳点名降级
# 一行后照常起停（不阻断启动），持久位内不落任何文件。
rr3_sv_st_persist_fb() {
	mkdir -p "$dir/ro" && chmod 0555 "$dir/ro"
	# root 无视 0555：用普通文件占住 nest，让 mkdir -p 对 root/非 root 同判不可建
	[ "$(id -u)" -eq 0 ] && : >"$dir/ro/nest"
	RR3_SUPERVISE_LOG="$dir/fb8.log" RR3_SUPERVISE_CHILD_PID="$dir/pid8" \
		RR3_SUPERVISE_PERSIST_DIR="$dir/ro/nest" RR3_SUPERVISE_RESTART_SECS=0 \
		RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/ok" >/dev/null 2>&1 || fail=1
	if grep -q '持久日志位不可写' "$dir/fb8.log" 2>/dev/null \
		&& [ ! -e "$dir/ro/nest/rrd-supervise.log" ]; then
		echo "PASS  self-test/持久位不可写回落（点名降级，不阻断启动）"
	else
		echo "FAIL  self-test/持久位回落（log=$(head -2 "$dir/fb8.log" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
	rm -f "$dir/ro/nest"
	chmod 0755 "$dir/ro"
}

# 例九：崩溃快照（批921 C，#32）。fake 第一次 rc=7 → 快照位收下日志目录一份
# （固定名 latest，旧份 prev 被替换 = 保留最近一份判据）；快照位与日志目录由
# S99rrd 注入，本例自注入短路径演练同一机制。
rr3_sv_st_snapshot() {
	mkdir -p "$dir/svsrc" && printf 'crash-marker\n' >"$dir/svsrc/rrd.log" && printf 'console-crash\n' >"$dir/console9"
	mkdir -p "$dir/crash/latest"
	printf 'old\n' >"$dir/crash/latest/prev"
	RR3_SUPERVISE_LOG="$dir/log9" RR3_SUPERVISE_CHILD_PID="$dir/pid9" \
		RR3_SUPERVISE_SNAPSHOT_SRC="$dir/svsrc" RR3_SUPERVISE_SNAPSHOT_DIR="$dir/crash" \
		RR3_SUPERVISE_CONSOLE="$dir/console9" RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 sh "$0" "$dir/snap" >/dev/null 2>&1 || fail=1
	if [ "$(cat "$dir/crash/latest/rrd.log" 2>/dev/null)" = "crash-marker" ] \
		&& [ ! -e "$dir/crash/latest/prev" ] \
		&& [ "$(cat "$dir/crash/latest/console9.1" 2>/dev/null)" = "console-crash" ] \
		&& grep -q '崩溃快照已钉' "$dir/log9" 2>/dev/null; then
		echo "PASS  self-test/崩溃快照（保留最近一份，旧份被替换）"
	else
		echo "FAIL  self-test/崩溃快照（ls=$(ls "$dir/crash/latest" 2>/dev/null | tr '\n' ',')；log=$(head -3 "$dir/log9" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例八·补：mkdir 成功但探针写不进（`.probe` 被目录占住，root/非 root 都可复现）
# ——探针失败必须回落点名并照常起停，普通内建不得让壳退出（dash 特殊内建教训）。
rr3_sv_st_probe_dir() {
	mkdir -p "$dir/pd/.probe"
	RR3_SUPERVISE_LOG="$dir/fb8b.log" RR3_SUPERVISE_CHILD_PID="$dir/pid8b" \
		RR3_SUPERVISE_PERSIST_DIR="$dir/pd" RR3_SUPERVISE_RESTART_SECS=0 \
		RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/ok" >/dev/null 2>&1
	rc=$?
	if [ "$rc" -eq 0 ] && grep -q '持久日志位不可写' "$dir/fb8b.log" 2>/dev/null; then
		echo "PASS  self-test/持久位探针失败不退出（回落并点名）"
	else
		echo "FAIL  self-test/持久位探针失败（rc=${rc}；log=$(head -2 "$dir/fb8b.log" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例八·补二：探针位被符号链接占住不得写穿目标（S49-460）——摘链后独占重建。
rr3_sv_st_probe_link() {
	printf 'keep' >"$dir/victim"
	mkdir -p "$dir/pl"
	ln -s "$dir/victim" "$dir/pl/.probe"
	ln -s "$dir/victim" "$dir/pidlink"
	RR3_SUPERVISE_LOG="$dir/fb8c.log" RR3_SUPERVISE_CHILD_PID="$dir/pidlink" \
		RR3_SUPERVISE_PERSIST_DIR="$dir/pl" RR3_SUPERVISE_RESTART_SECS=0 \
		RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/ok" >/dev/null 2>&1
	rc=$?
	if [ "$rc" -eq 0 ] && [ "$(cat "$dir/victim")" = "keep" ] \
		&& [ ! -e "$dir/pl/.probe" ] && [ -f "$dir/pl/rrd-supervise.log" ]; then
		echo "PASS  self-test/持久位探针与 pid 位符号链接不写穿（摘链重建，目标原样）"
	else
		echo "FAIL  self-test/持久位探针/pid 位符号链接（rc=${rc}；victim=$(cat "$dir/victim" 2>/dev/null)）"
		fail=1
	fi
}

# 例六·补：超长垃圾心跳数字串与符号链接心跳按无效龄跳过（不炸壳、不误杀）。
rr3_sv_st_hb_junk() {
	printf '999999999999999999999999999999\n' >"$dir/hbj"
	printf '1700000000\n' >"$dir/hbold"
	ln -s "$dir/hbold" "$dir/hblink"
	heartbeat="$dir/hblink"
	[ "$(rr3_sv_hb_age)" = "-1" ] || { echo "FAIL  self-test/符号链接心跳"; fail=1; }
	RR3_SUPERVISE_LOG="$dir/log10" RR3_SUPERVISE_CHILD_PID="$dir/pid10" \
		RR3_SUPERVISE_HEARTBEAT="$dir/hbj" RR3_SUPERVISE_HEARTBEAT_AGE=1 \
		RR3_SUPERVISE_POLL=0.1 RR3_SUPERVISE_RESTART_SECS=0 \
		sh "$0" "$dir/hbjunk" >/dev/null 2>"$dir/err10"
	rc=$?
	if [ "$rc" -eq 0 ] && grep -q '正常退出' "$dir/log10" 2>/dev/null \
		&& ! grep -q '心跳超龄' "$dir/log10" 2>/dev/null; then
		echo "PASS  self-test/超长数字串与符号链接心跳按无效龄跳过（不误杀/不炸壳）"
	else
		echo "FAIL  self-test/超长心跳（rc=${rc}；log=$(head -3 "$dir/log10" 2>/dev/null | tr '\n' '|')；err=$(head -2 "$dir/err10" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
	RR3_SUPERVISE_LOG="$dir/log12" RR3_SUPERVISE_CHILD_PID="$dir/pid12" \
		RR3_SUPERVISE_RESTART_SECS=abc RR3_SUPERVISE_POLL=0.2 sh "$0" "$dir/ok" >/dev/null 2>&1 || fail=1
	if grep -q "环境注入形制非法：restart_secs='abc'，回落 '2'" "$dir/log12" 2>/dev/null \
		&& ! grep -q '环境注入形制非法' "$dir/log1" 2>/dev/null; then
		echo "PASS  self-test/环境注入形制门（非法回落点名；合法 0.2/0 静默放行）"
	else
		echo "FAIL  self-test/环境注入形制门（log12=$(head -3 "$dir/log12" 2>/dev/null | tr '\n' '|')）"
		fail=1
	fi
}

# 例十二：子进程无视 TERM 时，壳收到 TERM 须在 3s 宽限后升级 KILL 并退出（S49-410）。
# 场景：rrd 被 STOP/阻塞或忽略 TERM，S99rrd stop 只发 TERM 给壳——旧实现壳在
# poll 里永远等子进程死，stop/restart 卡死。判据：壳 ≤8s 退出 rc=0，日志见 KILL。
rr3_sv_st_term_kill() {
	rm -f "$dir/ign-ready"
	RR3_SUPERVISE_LOG="$dir/log11" RR3_SUPERVISE_CHILD_PID="$dir/pid11" \
		RR3_SUPERVISE_POLL=0.2 RR3_SUPERVISE_RESTART_SECS=0 \
		sh "$0" "$dir/ignterm" >/dev/null 2>"$dir/err11" &
	sv=$!
	i=0
	while [ "$i" -lt 50 ] && [ ! -f "$dir/ign-ready" ]; do
		sleep 0.1
		i=$((i + 1))
	done
	if [ ! -f "$dir/ign-ready" ]; then
		echo "FAIL  self-test/TERM 升级 KILL 用例准备超时"
		fail=1
		kill -KILL "$sv" 2>/dev/null || true
		wait "$sv" 2>/dev/null || true
		return 0
	fi
	kill -TERM "$sv" 2>/dev/null || true
	i=0
	while [ "$i" -lt 80 ] && kill -0 "$sv" 2>/dev/null; do
		sleep 0.1
		i=$((i + 1))
	done
	if kill -0 "$sv" 2>/dev/null; then
		echo "FAIL  self-test/TERM 升级 KILL（壳 8s 内未退出）"
		fail=1
		kill -KILL "$sv" 2>/dev/null || true
		wait "$sv" 2>/dev/null || true
		return 0
	fi
	wait "$sv" 2>/dev/null
	rc=$?
	if [ "$rc" -eq 0 ] && grep -q '终止等待超 3s' "$dir/log11" 2>/dev/null \
		&& grep -q '收到终止信号' "$dir/log11"; then
		echo "PASS  self-test/TERM 宽限 3s 后升级 KILL 并退出"
	else
		echo "FAIL  self-test/TERM 升级 KILL（rc=${rc}；log=$(head -4 "$dir/log11" 2>/dev/null | tr '\n' '|')）"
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
	rr3_sv_st_stale
	rr3_sv_st_alive
	rr3_sv_st_persist_ok
	rr3_sv_st_persist_fb
	rr3_sv_st_probe_dir
	rr3_sv_st_probe_link
	rr3_sv_st_snapshot
	rr3_sv_st_hb_junk
	rr3_sv_st_term_kill
	return "$fail"
}

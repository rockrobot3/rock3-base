# SPDX-License-Identifier: Apache-2.0
# RK3566 真板演练脚本自检册（P19 B1）：装载门正反例、日志留存与判据夹具。
# 由 rk3566-drill.sh source 进来复用同一组判据函数（与 rrd-supervise 同构），
# 只跑夹具不动真板；宿主 CI 与板上 --self-test 共用本册。

rr3_dl_selftest() {
	t=$(mktemp -d "${TMPDIR:-/tmp}/rr3-drill-st.XXXXXX") || exit 1
	mkdir -p "$t/inst/hardware/machines" "$t/inst/profiles/variants" "$t/inst/contracts"
	printf 'rated_a = 3.0\n' >"$t/inst/hardware/machines/distro.toml"
	: >"$t/inst/profiles/variants/distro.toml"
	cat >"$t/fake-rrd" <<'EOS'
#!/bin/sh
p=""
s=""
while [ $# -gt 0 ]; do
	case "$1" in
	--profile) p=$2; shift 2 ;;
	--socket) s=$2; shift 2 ;;
	*) shift ;;
	esac
done
[ -n "$p" ] && [ -n "$s" ] || {
	echo 'fake-rrd: 缺 --profile/--socket' >&2
	exit 2
}
w=$(dirname "$p")/../../hardware/machines/distro.toml
if grep -q '^rated_a' "$w"; then
	mkdir -p "$s.log"
	printf 'boot 序（2 项）: connect→brain\n进入 accept\n' >"$s.log/rrd.log"
	while :; do sleep 1; done
fi
echo '拒绝启动：接线档缺 rated_a'
exit 1
EOS
	chmod 0755 "$t/fake-rrd"
	if rr3_dl_st_gate "$t"; then :; else rm -rf "$t"; exit 1; fi
	if rr3_dl_st_scores "$t"; then :; else rm -rf "$t"; exit 1; fi
	if rr3_dl_st_mark "$t"; then :; else rm -rf "$t"; exit 1; fi
	if rr3_dl_st_hb "$t"; then :; else rm -rf "$t"; exit 1; fi
	if rr3_dl_st_lines "$t"; then :; else rm -rf "$t"; exit 1; fi
	if rr3_dl_st_sup "$t"; then :; else rm -rf "$t"; exit 1; fi
	rm -rf "$t"
	echo "PASS  rk3566-drill 自检（装载门正反例 + 日志/假死/reboot 判据夹具）"
	return 0
}

rr3_dl_st_links() {
	printf '%s\n' "$fp" >"$t/pidvictim"
	rm -f "$CHILD_PID"
	ln -s "$t/pidvictim" "$CHILD_PID"
	if rr3_dl_gate_pos >/dev/null 2>&1; then
		rr3_dl_bad "自检：pid 位符号链接被跟链仍判装载门通过"
		return 1
	fi
	rm -f "$CHILD_PID"
	echo "$fp" >"$CHILD_PID"
	printf 'boot 序（2 项）: connect→brain\n进入 accept\n' >"$t/sinkvictim"
	rm -f "$SINK"
	ln -s "$t/sinkvictim" "$SINK"
	if rr3_dl_gate_pos >/dev/null 2>&1; then
		rr3_dl_bad "自检：sink 符号链接被跟链仍判装载门通过"
		return 1
	fi
	rm -f "$SINK"
	: >"$SINK"
	if rr3_dl_gate_pos >/dev/null 2>&1; then
		rr3_dl_bad "自检：sink 缺 accept 时正例仍放行"
		return 1
	fi
	return 0
}

rr3_dl_st_gate() {
	t=$1
	old_inst=$INST
	old_rrd=$RRD_BIN
	INST="$t/inst"
	RRD_BIN="$t/fake-rrd"
	CHILD_PID="$t/pid"
	SINK="$t/sock.log/rrd.log"
	PROFILE="$t/inst/profiles/variants/distro.toml"
	sh "$t/fake-rrd" --socket "$t/sock" --profile "$PROFILE" \
		--contracts "$t/inst/contracts" &
	fp=$!
	echo "$fp" >"$CHILD_PID"
	i=0
	while [ "$i" -lt 20 ] && [ ! -s "$SINK" ]; do
		sleep 1
		i=$((i + 1))
	done
	if ! rr3_dl_gate_pos >/dev/null 2>&1; then
		kill "$fp" 2>/dev/null
		wait "$fp" 2>/dev/null
		rr3_dl_bad "自检：装载门正例评分未过（假 rrd 未写 sink=${SINK}）"
		return 1
	fi
	if ! rr3_dl_st_links; then
		kill "$fp" 2>/dev/null
		wait "$fp" 2>/dev/null
		return 1
	fi
	kill "$fp" 2>/dev/null
	wait "$fp" 2>/dev/null
	rr3_dl_gate_neg >/dev/null 2>&1 || {
		rr3_dl_bad "自检：装载门负例（坏接线档）未通过"
		return 1
	}
	INST="$t/empty"
	if rr3_dl_gate_neg >/dev/null 2>&1; then
		rr3_dl_bad "自检：装机树缺 wiring 时负例仍放行"
		return 1
	fi
	INST=$old_inst
	RRD_BIN=$old_rrd
	echo "PASS  self-test/装载门正例评分、缺 accept 拒、负例拒起、缺 wiring 拒"
}

rr3_dl_st_scores() {
	t=$1
	printf 'rrd 退出 rc=137（第 1 次），2s 后重启\n' >"$t/sup.log"
	mkdir -p "$t/snap"
	printf 'x\n' >"$t/snap/rrd.log"
	sleep 30 &
	sp=$!
	echo "$sp" >"$t/pid"
	rr3_dl_logs_score 11 "$sp" "$t/sup.log" "$t/snap" || {
		rr3_dl_bad "自检：日志留存判据正例未过"
		kill "$sp" 2>/dev/null
		return 1
	}
	if rr3_dl_logs_score "$sp" "$sp" "$t/sup.log" "$t/snap"; then
		rr3_dl_bad "自检：同 pid 仍判日志留存通过"
		kill "$sp" 2>/dev/null
		return 1
	fi
	rm -rf "$t/snap"
	if rr3_dl_logs_score 11 "$sp" "$t/sup.log" "$t/snap"; then
		rr3_dl_bad "自检：缺快照仍判日志留存通过"
		kill "$sp" 2>/dev/null
		return 1
	fi
	kill "$sp" 2>/dev/null
	wait "$sp" 2>/dev/null
	echo "PASS  self-test/日志留存判据（正例 + 同 pid/缺快照两负例）"
}

rr3_dl_st_mark() {
	t=$1
	printf 'keep' >"$t/victim"
	mkdir -p "$t/logs"
	ln -s "$t/victim" "$t/logs/.drill-boot"
	old_sup=$SUP_LOG
	SUP_LOG="$t/logs/rrd-supervise.log"
	: >"$SUP_LOG"
	if ! rr3_dl_boot_mark >/dev/null 2>&1 \
		|| [ "$(cat "$t/victim")" != "keep" ] \
		|| [ ! -f "$t/logs/.drill-boot" ] || [ -L "$t/logs/.drill-boot" ]; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：boot-mark 符号链接位须摘链重建且不写穿目标"
		return 1
	fi
	printf 'x\n' >>"$SUP_LOG"
	printf 'oldboot 0 extra\n' >"$t/logs/.drill-boot"
	if rr3_dl_boot_check >/dev/null 2>&1; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：boot-check 标记多字段仍放行"
		return 1
	fi
	printf 'keep\n' >"$t/logsvictim"
	ln -s "$t/logsvictim" "$t/logs/evil.log"
	SUP_LOG="$t/logs/evil.log"
	if rr3_dl_boot_mark >/dev/null 2>&1; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志符号链接时 boot-mark 仍记基线（应为拒记）"
		return 1
	fi
	if rr3_dl_boot_check >/dev/null 2>&1; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志符号链接时 boot-check 仍判通过"
		return 1
	fi
	SUP_LOG=$old_sup
	echo "PASS  self-test/boot-mark 符号链接位摘链重建（目标原样）+ 日志不可读拒记拒判"
}

rr3_dl_st_hb() {
	t=$1
	printf '1700000000\n' >"$t/victim-hb"
	ln -s "$t/victim-hb" "$t/hb-link"
	old_hb=$HB
	HB="$t/hb-link"
	if rr3_dl_hb_age >/dev/null 2>&1; then
		HB=$old_hb
		rr3_dl_bad "自检：心跳符号链接位须拒读（按不可读判）"
		return 1
	fi
	HB=$old_hb
	echo "PASS  self-test/心跳符号链接位拒读（按不可读判，不跟链）"
}

rr3_dl_st_lines() {
	t=$1
	printf 'a\nb\n' >"$t/lv"
	ln -s "$t/lv" "$t/ll"
	if [ "$(rr3_dl_lines "$t/ll")" = "2" ]; then
		rr3_dl_bad "自检：日志行数读口跟链计数"
		return 1
	fi
	echo "PASS  self-test/日志行数读口拒符号链接（不跟链）"
}

rr3_dl_st_sup() {
	t=$1
	printf 'rc=137 重启\n' >"$t/real.log"
	ln -s "$t/real.log" "$t/sup-link.log"
	old_sup=$SUP_LOG
	SUP_LOG="$t/sup-link.log"
	if rr3_dl_logs >/dev/null 2>&1; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志符号链接被跟链仍判日志留存通过"
		return 1
	fi
	if rr3_dl_sup_tail 1 >/dev/null 2>&1; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志尾读口跟链放行"
		return 1
	fi
	SUP_LOG="$t/real.log"
	if [ "$(rr3_dl_sup_tail 1)" != "rc=137 重启" ]; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志尾读口正例读不出内容"
		return 1
	fi
	printf '第一代-0123456789-0123456789-0123456789\n' >"$SUP_LOG"
	base=$(rr3_dl_sup_bytes)
	printf '新增行\n' >>"$SUP_LOG"
	if [ "$(rr3_dl_sup_since "$base")" != "新增行" ]; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志增量未只读新增段"
		return 1
	fi
	printf '轮转后短文件\n' >"$SUP_LOG"
	if [ "$(rr3_dl_sup_since "$base")" != "轮转后短文件" ]; then
		SUP_LOG=$old_sup
		rr3_dl_bad "自检：壳日志轮转后未整份作新增（假死判定会漏读）"
		return 1
	fi
	SUP_LOG=$old_sup
	echo "PASS  self-test/壳日志读口拒符号链接（不跟链，正例可读，轮转/增量正确）"
}

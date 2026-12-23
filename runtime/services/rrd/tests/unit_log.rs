// SPDX-License-Identifier: Apache-2.0
//! 单元日志尾读集成测（S41-2）：独立进程定格 sink，避免污染 lib 单测的 off 判据。

#![cfg(unix)]

#[test]
fn unit_log_read_redacted() {
    let base = std::env::temp_dir().join(format!("rr3-unit-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let sink = rrd::rr3_log_sink_set(&base.join("rr3.sock")).expect("首次定格落盘");
    let dir = sink.parent().expect("落盘路径有父目录");
    std::fs::write(
        dir.join("rr3-brain.log"),
        "a token=abc\nb\nc sk-abcdef123456\n",
    )
    .unwrap();
    let lines = rrd::rr3_unit_log_read("rr3-brain", "", 2).unwrap();
    assert_eq!(lines, vec!["b", "c sk-***"], "尾 2 行且脱敏");
    let hit = rrd::rr3_unit_log_read("rr3-brain", "token", 0).unwrap();
    assert_eq!(hit, vec!["a token=***"], "prefix 过滤 + 脱敏");
    assert!(
        rrd::rr3_unit_log_read("brain", "", 0).is_err(),
        "非 rr3-<小写> 拒"
    );
    assert!(
        rrd::rr3_unit_log_read("rr3-missing", "", 0).is_err(),
        "缺失文件拒"
    );
    let _ = std::fs::remove_dir_all(&base);
}

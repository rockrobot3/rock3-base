// SPDX-License-Identifier: Apache-2.0
//! sink 单测（文件头：本文件只放测试，生产面在 `log/sink.rs`）。
//!
//! 拆分动因（批776）：`sink.rs` 491 行逼近 500 行门；纯移位，判据不变。

use super::*;

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "rr3-rrd-sink-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 状态读口（续轮十七）：单测进程不定格 sink，必须是 off 而不是 on/dead。
#[test]
fn sink_off_until_fixed() {
    assert_eq!(rr3_log_sink_info().state, "off");
    assert_eq!(rr3_log_sink_info().max_us, 0, "未定格无写耗时");
    assert_eq!(
        rr3_log_sink_info().path,
        None,
        "未定格无路径（off 与无路径同源）"
    );
}

/// 写阻塞窗（续轮二十五）：max 只记峰值、不在窗口内回落；≥50ms 才计一次慢写。
#[test]
fn sink_lat_slow_count() {
    let mut l = Rr3SinkLat::default();
    l.observe(120);
    assert_eq!((l.max_us, l.slow), (120, 0), "低于阈只记峰值");
    l.observe(30);
    assert_eq!(l.max_us, 120, "峰值不回落到最近一次");
    l.observe(RR3_SINK_SLOW_US);
    assert_eq!((l.max_us, l.slow), (RR3_SINK_SLOW_US, 1), "到阈计一次慢写");
    l.observe(80_000);
    assert_eq!((l.max_us, l.slow), (80_000, 2));
}

/// 落盘冷却闸（续轮二十三）：失败后一个冷却窗内不重试（不逐行撞盘），到点
/// 到期再试；成功即恢复；点名只在"首次转入降级"与"恢复"各一次。
#[test]
fn sink_then_recovers() {
    let mut g = Rr3SinkGate::default();
    assert!(g.due(0), "健康时随时可写");
    assert!(!g.down());
    assert!(g.on_fail(1_000), "首次失败要点名");
    assert!(g.down() && g.state() == "dead");
    assert!(!g.due(1_000 + RR3_SINK_RETRY_MS - 1), "冷却窗内不重试");
    assert!(g.due(1_000 + RR3_SINK_RETRY_MS), "冷却到点再试");
    assert!(!g.on_fail(2_000), "降级中的再次失败不再点名");
    assert!(g.on_ok(), "成功要从降级恢复（点名一次）");
    assert!(!g.down() && g.state() == "on");
    assert!(!g.on_ok(), "健康时成功不点名");
}

/// 单代轮转（B-8，per-unit 面）：超上界 rename 到 `.1`（旧 `.1` 覆盖），未超界
/// 不动；文件不存在 = 静默返回。批771：rename 失败必须进日志环（容量上限失效
/// 不许静默）。
#[test]
fn log_rotate_cap() {
    let dir = tmpdir("rot");
    let f = dir.join("u.log");
    std::fs::write(&f, b"short").unwrap();
    rr3_log_rotate(&f);
    assert!(f.exists() && !dir.join("u.log.1").exists(), "界内不轮转");
    std::fs::write(&f, vec![b'x'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
    rr3_log_rotate(&f);
    assert!(!f.exists(), "超界原文件已让位");
    assert_eq!(
        std::fs::read(dir.join("u.log.1")).unwrap().len(),
        RR3_LOG_MAX_BYTES as usize + 1
    );
    // 失败留痕（批771）：`.1` 被目录占住 → rename 失败必须进日志环
    std::fs::remove_file(dir.join("u.log.1")).unwrap();
    std::fs::create_dir(dir.join("u.log.1")).unwrap();
    std::fs::write(&f, vec![b'x'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
    rr3_log_rotate(&f);
    assert!(f.exists(), "rename 失败时原文件不得被移走");
    let needle = f.display().to_string();
    assert!(
        crate::rr3_log_query(&needle, 1)
            .iter()
            .any(|l| l.contains("日志轮转失败")),
        "rename 失败必须显形"
    );
    std::fs::remove_dir(dir.join("u.log.1")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 常持句柄（续轮十四）：一行一次写、内容逐行完整；打开时既有大小计入预算，
/// 超界在第一行后即轮转（上一进程留下的超界文件不把无界增长带过来）。
#[test]
fn sink_byte_budg() {
    let dir = tmpdir("append");
    let path = dir.join("rrd.log");
    std::fs::write(&path, vec![b'y'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
    let mut sink = Rr3LogSink::rr3_open(path.clone()).expect("应能打开");
    sink.rr3_append("rrd: 第一行").expect("写应成功");
    let rotated = dir.join("rrd.log.1");
    assert_eq!(
        std::fs::metadata(&rotated).unwrap().len(),
        RR3_LOG_MAX_BYTES + 1 + "rrd: 第一行\n".len() as u64,
        "打开时既有大小计入预算，首行写入后立即轮转"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "",
        "轮转后的新文件从零开始"
    );
    sink.rr3_append("rrd: 第二行").expect("写应成功");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "rrd: 第二行\n",
        "常持句柄逐行追加"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 轮转失败预算不许清零（批733）：用同名目录占住 `.1` 制造 rename 失败，
/// 重开后预算必须按原文件实际大小重记，下一次 append 立即再试轮转。
/// 批771：失败/恢复各点一次名——容量上限失效必须显形。
#[test]
fn sink_rotate_fail_keeps_budget() {
    let dir = tmpdir("rotfail");
    let path = dir.join("rrd.log");
    std::fs::write(&path, vec![b'z'; (RR3_LOG_MAX_BYTES + 1) as usize]).unwrap();
    std::fs::create_dir(dir.join("rrd.log.1")).unwrap();
    let mut sink = Rr3LogSink::rr3_open(path.clone()).expect("应能打开");
    sink.rr3_append("rrd: 行").expect("轮转失败不阻断本行");
    assert!(
        sink.written > RR3_LOG_MAX_BYTES,
        "rename 失败后预算必须按实际大小重记（清零会让上限在故障期失效）"
    );
    assert!(dir.join("rrd.log.1").is_dir(), "占位目录未被 rename 顶掉");
    let fail = sink.note.as_deref().unwrap_or("");
    assert!(fail.contains("轮转失败"), "失败必须留痕: {fail}");
    // 让位障碍移除后下一次轮转成功：恢复点名一次，此后不再重复
    std::fs::remove_dir(dir.join("rrd.log.1")).unwrap();
    sink.rr3_append("rrd: 再来一行").expect("写应成功");
    let back = sink.note.take().unwrap_or_default();
    assert!(back.contains("轮转恢复"), "恢复必须留痕: {back}");
    sink.rr3_append("rrd: 第三行").expect("写应成功");
    assert!(sink.note.is_none(), "健康轮转不点名");
    let _ = std::fs::remove_dir_all(&dir);
}

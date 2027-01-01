// SPDX-License-Identifier: Apache-2.0
//! log 模块单测（自同名内联模块原样抽出，判据不变）：环形裁剪/最后 N 行、
//! 单行原子写与日志面形状。

use super::*;

/// 打点限流判据（批679）：前 3 次全打、第 30/60… 次留摘要，其余静默——
/// 低电期"拒绝 spawn"每 5s 一拍，没有这条时每个被扣模块 3.5 万行/天。
#[test]
fn log_gate() {
    assert!(rr3_log_gate(0) && rr3_log_gate(1) && rr3_log_gate(2));
    assert!(!rr3_log_gate(3) && !rr3_log_gate(28));
    assert!(rr3_log_gate(29), "第 30 次留一条摘要");
    assert!(!rr3_log_gate(30));
    assert!(rr3_log_gate(59), "第 60 次留一条摘要");
    assert!(!rr3_log_gate(u32::MAX), "计数顶格不得溢出 panic");
}

/// 环形裁剪语义（批N5 件二）：满则丢最旧、尾部恒是新行；容量调小时环一次性
/// 收敛到容量以内（批N5 件二笔1 的 while 循环是钉这条的——只丢一个的写法
/// 会让"cap 从 512 改 8"之后环永远缩不回 8）
#[test]
fn ring_last_cap_shrink() {
    let mut ring = VecDeque::new();
    for i in 0..4 {
        rr3_ring_push(&mut ring, format!("l{i}"), 2);
    }
    assert_eq!(
        ring.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["l2", "l3"],
        "满则丢最旧，环里恒是最后 cap 行"
    );
    // 容量调小的一次性收敛：环长 2 > 新 cap 1，下一推连丢到容量以内
    rr3_ring_push(&mut ring, "l4".into(), 1);
    assert_eq!(
        ring.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["l4"],
        "容量调小后环必须收敛到新容量以内"
    );
}

/// 日志查询核（ctl.logs）：前缀过滤 + 尾行裁剪；0 = 不限，空前缀 = 不过滤。
#[cfg(unix)]
#[test]
fn log_prefix_tail() {
    let lines: VecDeque<String> = [
        "rrd: 启动摘要 x",
        "rrd: 轮次 1: ASR 失败",
        "rrd: 启动摘要 y",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(
        rr3_log_filter(&lines, "", 0).len(),
        3,
        "空前缀不限尾数须全回"
    );
    assert_eq!(
        rr3_log_filter(&lines, "启动摘要", 0),
        vec!["rrd: 启动摘要 x", "rrd: 启动摘要 y"],
        "前缀过滤按子串命中"
    );
    assert_eq!(
        rr3_log_filter(&lines, "", 1),
        vec!["rrd: 启动摘要 y"],
        "尾行裁剪取最后 N 行"
    );
    assert_eq!(
        rr3_log_filter(&lines, "启动摘要", 1),
        vec!["rrd: 启动摘要 y"],
        "过滤后裁剪"
    );
    assert!(rr3_log_filter(&lines, "不存在", 0).is_empty());
}

/// 容量定格一次（首份胜出）：重复 set 不覆盖——容量是 boot 期事实，运行期不改。
/// 全 crate 单测只有本用例 set（OnceLock 进程级单次，别处再 set 会互相污染）。
#[test]
fn log_cap_once_wins() {
    assert!(!rr3_log_ring_cap_set(0), "0 容量拒定格（入环会持锁死转）");
    assert!(rr3_log_ring_cap_set(8), "首次 set 必须成功");
    assert!(!rr3_log_ring_cap_set(999), "重复 set 必须失败（首份胜出）");
    assert_eq!(rr3_log_ring_cap(), 8);
}

/// 日志目录落位与收紧（0750）：other 无份，与 socket 0o660 的组模型对齐。
#[cfg(unix)]
#[test]
fn log_dir_locks_mode() {
    use std::os::unix::fs::PermissionsExt;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("rr3-rrd-logdir-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = rr3_log_dir_ensure(&base.join("rr3.sock")).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750, "日志目录须 0750（other 无份）");
    let _ = std::fs::remove_dir_all(&base);
}

/// 日志目录/文件拒符号链接：不跟随、不 chmod 目标、不写穿目标文件。
#[cfg(unix)]
#[test]
fn log_symlink_rej() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("rr3-rrd-link-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let target = base.join("target");
    std::fs::create_dir_all(&target).unwrap();
    let sock = base.join("rr3.sock");
    let dir = rr3_unit_log_dir(&sock);
    std::os::unix::fs::symlink(&target, &dir).unwrap();
    assert!(rr3_log_dir_ensure(&sock).is_err(), "日志目录链接须拒");
    let victim = target.join("victim.log");
    std::fs::write(&victim, "untouched").unwrap();
    let link = target.join("unit.log");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    assert!(rr3_log_open(&link).is_err(), "日志文件链接须拒");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    let _ = std::fs::remove_dir_all(&base);
}

/// 父目录被换成符号链接时打开/轮转必须拒（条目1134）：旧实现只对最后一段
/// O_NOFOLLOW，目录层被换链会写穿到链接目标目录；轮转不得把目标目录里的
/// 超界文件改名走。
#[cfg(unix)]
#[test]
fn log_parent_link_rej() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("rr3-rrd-plink-{}-{nanos}", std::process::id()));
    let target = base.join("target");
    std::fs::create_dir_all(&target).unwrap();
    let big = target.join("big.log");
    std::fs::write(
        &big,
        vec![b'x'; (super::sink::RR3_LOG_MAX_BYTES + 1) as usize],
    )
    .unwrap();
    let linkdir = base.join("linkdir");
    std::os::unix::fs::symlink(&target, &linkdir).unwrap();
    assert!(
        rr3_log_open(&linkdir.join("new.log")).is_err(),
        "父目录为符号链接须拒开"
    );
    assert!(!target.join("new.log").exists(), "不得在链接目标目录建文件");
    std::fs::write(target.join("secret.log"), "secret\n").unwrap();
    assert!(
        rr3_backfill_tail(&linkdir.join("secret.log")).is_none(),
        "父目录为符号链接时回填须拒"
    );
    rr3_log_rotate(&linkdir.join("big.log"));
    assert!(big.exists(), "链接目录内的文件不得被轮转改名");
    assert!(!target.join("big.log.1").exists());
    let _ = std::fs::remove_dir_all(&base);
}

/// 尾块读取按块封顶（批833）：源端仍有数据也只读一块——"算完 start 后别处
/// 仍在 append"不得让回填内存随文件增长；不足一块读尽。
#[test]
fn backfill_tail_read_capped() {
    let mut long = std::io::repeat(b'x').take(RR3_LOG_BACKFILL_TAIL_BYTES * 4);
    let got = rr3_tail_read(&mut long).expect("读尽必有值");
    assert_eq!(got.len() as u64, RR3_LOG_BACKFILL_TAIL_BYTES, "只读一块");
    let mut short = std::io::repeat(b'x').take(7);
    assert_eq!(rr3_tail_read(&mut short).unwrap().len(), 7, "不足一块读尽");
}

/// 日志路径为非普通文件（FIFO）时回填须立即回 None，不得阻塞 boot/面板。
#[cfg(unix)]
#[test]
fn backfill_fifo_none() {
    let dir = std::env::temp_dir().join(format!("rr3-rrd-fifo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("rrd.log");
    let ok = std::process::Command::new("mkfifo")
        .arg(&p)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let path = p.clone();
    std::thread::spawn(move || {
        let _ = tx.send(rr3_backfill_tail(&path));
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("FIFO 日志不得阻塞尾块回填");
    assert!(got.is_none(), "FIFO 回填须折 None");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 日志路径为符号链接时回填须回 None：不得读穿到链接目标（尾块进环等于任意文件泄露）。
#[cfg(unix)]
#[test]
fn backfill_link_none() {
    let dir = std::env::temp_dir().join(format!("rr3-rrd-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("victim.txt");
    std::fs::write(&target, "secret\n").unwrap();
    let link = dir.join("rrd.log");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(rr3_backfill_tail(&link).is_none(), "符号链接回填须折 None");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回填行集（批N5 件二笔2）：取尾 cap 行、push_front 消费序（最新在前）；
/// drop_first 只丢块首可能截断的半行；空文本回填空。
#[test]
fn backfill_push_order() {
    let text = "l0\nl1\nl2\nl3";
    assert_eq!(
        rr3_backfill_lines(text, false, 2),
        vec!["l3".to_string(), "l2".to_string()],
        "尾 cap 行、最新在前：依次 push_front 后 l2 在环头、l3 在环尾（时序与文件一致）"
    );
    assert_eq!(
        rr3_backfill_lines(text, true, 3),
        vec!["l3".to_string(), "l2".to_string(), "l1".to_string()],
        "drop_first 只丢 l0，不影响尾部选取"
    );
    assert!(rr3_backfill_lines("", false, 4).is_empty(), "空文件回填空");
    // 尾块切在多字节字符中间：有损解码后块首是残行（替换符），drop_first 丢它
    assert_eq!(
        rr3_backfill_lines("\u{FFFD}\u{FFFD}行\nl1\nl2", true, 9),
        vec!["l2".to_string(), "l1".to_string()],
        "块首残行丢弃，其后行照常回填"
    );
    assert!(
        rr3_backfill_lines("", true, 4).is_empty(),
        "空尾块 + drop_first 不得越界"
    );
    // 块首是否残行：文件头不丢；前一字节是换行 = 完整行保留；否则丢；
    // 前一字节读不到按残行保守处理
    assert!(!rr3_tail_partial(Some(b'\n'), 0), "文件头无残行");
    assert!(
        !rr3_tail_partial(Some(b'\n'), 99),
        "起点前一字节换行 = 块首行完整，不丢"
    );
    assert!(rr3_tail_partial(Some(b'x'), 99), "切在行中 = 残行");
    assert!(rr3_tail_partial(None, 99), "前字节取不到按残行保守");
}

/// 目录派生单点：`<socket>.log` 后缀直拼，不解析不 canonicalize——supervisor
/// 的 per-unit 文件与 rrd 自身落盘共用同一条路径规则（一处定形）。
#[cfg(unix)]
#[test]
fn unit_dir_log_suffix() {
    use std::path::Path;
    assert_eq!(
        rr3_unit_log_dir(Path::new("/tmp/rr3-a.sock")),
        std::path::PathBuf::from("/tmp/rr3-a.sock.log")
    );
}

/// stdout 写失败必须降级为 false 而不是 panic：观测通道（管道关闭/EPIPE）
/// 不得把守护进程带走（与落盘臂的降级纪律同源）。
#[test]
fn log_emit_channel() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    assert!(!rr3_log_emit(&mut Broken, "rrd: x"), "写失败须返回 false");
    let mut ok = Vec::new();
    assert!(rr3_log_emit(&mut ok, "rrd: x"), "可写通道须成功");
    assert_eq!(ok, b"rrd: x\n", "逐行写出，带换行分隔");
}

/// 行必须一次 write 落整（B40 审计）：分行两次 write 在多线程下会交错，
/// 落盘档出现"两行头 + 两个换行"的坏行；单次 O_APPEND 写才保证行完整。
#[test]
fn log_line_write() {
    struct Counting {
        bytes: Vec<u8>,
        calls: usize,
    }
    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.calls += 1;
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counting {
        bytes: Vec::new(),
        calls: 0,
    };
    assert!(rr3_log_emit(&mut c, "rrd: 一行日志"));
    assert_eq!(c.calls, 1, "整行须一次 write: {:?}", c.bytes);
    assert_eq!(c.bytes, "rrd: 一行日志\n".as_bytes());
}

/// U25.4：致命出口先入环再写 stderr，且与 rr3_log 共用脱敏；环查询可读到该行。
#[test]
fn fatal_enters_ring() {
    let marker = format!("fatal-probe-{}", std::process::id());
    rr3_log_fatal(&format!("{marker} key=sk-probe-1234567890"));
    let hit = rr3_log_query(&marker, 1);
    assert_eq!(hit.len(), 1, "致命行须先入环: {hit:?}");
    assert!(hit[0].contains(" ERROR component=rrd boot="), "{hit:?}");
    assert!(hit[0].contains(&marker), "{hit:?}");
    assert!(
        !hit[0].contains("sk-probe-1234567890"),
        "脱敏须生效: {hit:?}"
    );
}

#[test]
fn warn_enters_ring() {
    let marker = format!("warn-probe-{}", std::process::id());
    rr3_log_warn(&marker);
    let hit = rr3_log_query(&marker, 1);
    assert_eq!(hit.len(), 1, "警告行须先入环: {hit:?}");
    assert!(hit[0].contains(" WARN component=rrd boot="), "{hit:?}");
}

/// 回填跨轮转（批740）：当前文件不足 cap 时补读 `.1` 尾部；合并序 = 当前代
/// 新→旧、再上一代新→旧，push_front 后旧代在前、当前代在后。
#[test]
fn backfill_rotated_order() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let dir = std::env::temp_dir().join(format!("rr3-rrd-backfill-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cur = dir.join("rrd.log");
    let old = dir.join("rrd.log.1");
    std::fs::write(&cur, "n1\nn2\n").unwrap();
    std::fs::write(&old, "o1\no2\n").unwrap();
    let new = rr3_backfill_order(&cur, 8);
    let prev = rr3_backfill_order(&old, 8 - new.len());
    assert_eq!(new, vec!["n2", "n1"], "当前代最新在前");
    assert_eq!(prev, vec!["o2", "o1"], "上一代最新在前");
    assert_eq!(
        rr3_backfill_merged(new, prev, 8),
        vec!["n2", "n1", "o2", "o1"],
        "合并序：当前代新→旧，再上一代新→旧"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

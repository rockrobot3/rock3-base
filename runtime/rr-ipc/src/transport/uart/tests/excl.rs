// SPDX-License-Identifier: Apache-2.0
//! 排他开口账本用例：同进程重入与跨进程 holder 探针。

use super::pty::pty_pair_with_path;
use crate::transport::uart::Rr3UartConn;
use std::format;
use std::io::Read as _;

/// 排他开口·同进程重入（批G G0 守门用例）：同一节点同进程两次 open 都放行
/// ——桥 rx/tx 双开（open_uart_pair）是仓内合法形状，flock 账本只对跨进程
/// 生效。走真实 open(path) 入口。
///
/// 重开的有界重试（批N21 件一拆修）：并行测试里本用例与跨进程用例的
/// spawn 同刻竞争——`Command::spawn` 复制父进程 fd 表的瞬间，fork 副本
/// 持有本进程 guard fd 的 open file description 引用，把 flock 锁扣到
/// 子进程 exec 完成（O_CLOEXEC 生效）才放——毫秒级窗口撞上"账退尽后
/// 重开"即 EAGAIN。这是 macOS posix_spawn 语义的固有瞬态（lsof 抓不到
/// 锁主：诊断窗内 exec 已完成、fd 已关），不是账本泄漏；有界重试即过。
/// 真泄漏形状（退账漏 close）锁是永久的，重试恒败照常 panic——守门不弱化。
#[test]
fn uart_pair_reentrant() {
    let (_master, _slave_keepalive, slave_path) = pty_pair_with_path();
    let _rx = Rr3UartConn::open(&slave_path).expect("首次 open 必须成功");
    let _tx = Rr3UartConn::open(&slave_path).expect("同进程双开（桥 rx/tx 形状）必须放行");
    // 双双 drop 退账到零，随后第三次 open 仍须成功（账目可复用，无泄漏）。
    drop(_rx);
    drop(_tx);
    let mut _again = None;
    for attempt in 0..10 {
        match Rr3UartConn::open(&slave_path) {
            Ok(conn) => {
                _again = Some(conn);
                break;
            }
            Err(e) if format!("{e}").contains("flock 排他") && attempt < 9 => {
                std::eprintln!(
                    "uart 重入用例：重开撞上并发 spawn 的 flock 瞬态（第 {} 次），有界重试",
                    attempt + 1
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => panic!("账退尽后重开必须成功: {e}"),
        }
    }
    assert!(
        _again.is_some(),
        "有界重试后重开仍失败＝锁非瞬态（账本泄漏形状）"
    );
}

fn excl_holder_probe() -> bool {
    if std::env::var("RR3_UART_EXCL_PROBE").as_deref() != Ok("holder") {
        return false;
    }
    let path = std::env::var("RR3_UART_EXCL_PATH").expect("holder 必须拿到 pty 路径");
    let conn = Rr3UartConn::open(std::path::Path::new(&path)).expect("holder open 必须成功");
    let ready = std::env::var("RR3_UART_EXCL_READY").expect("holder 必须拿到就绪文件路径");
    std::fs::write(&ready, b"R").expect("holder 写就绪文件失败");
    let mut b = [0u8; 1];
    let _ = std::io::stdin().read(&mut b); // 父进程关 stdin 即收兵
    drop(conn);
    true
}

fn spawn_excl_holder(slave_path: &std::path::Path, ready: &std::path::Path) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "transport::uart::tests::excl::uart_excl_cross_rej",
            "--exact",
            "--nocapture",
        ])
        .env("RR3_UART_EXCL_PROBE", "holder")
        .env("RR3_UART_EXCL_PATH", slave_path)
        .env("RR3_UART_EXCL_READY", ready)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn 自身测试二进制失败")
}

fn wait_excl_ready(
    child: &mut std::process::Child,
    ready: &std::path::Path,
    slave_path: &std::path::Path,
) {
    // 等就绪文件（holder 持锁成功的信号），10s 上限。
    let mut ready_seen = false;
    for _ in 0..200 {
        if ready.exists() {
            ready_seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if matches!(child.try_wait(), Ok(Some(_))) || !ready_seen {
        let _ = std::fs::remove_file(ready);
        panic!("holder 子进程 10s 内未就绪（pty 路径：{slave_path:?}）");
    }
}

fn assert_excl_error(err: std::io::Error) {
    let msg = format!("{err}");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::Other,
        "跨进程被拒必须 Other+文案点名（实得 {msg}）"
    );
    assert!(
        msg.contains("flock 排他"),
        "错误文案必须点名 flock 排他：{msg}"
    );
}

/// 排他开口·跨进程被拒（批G G0 守门用例，批E E7 实锤）：另一进程持锁时本
/// 进程 open 必须以文案点名拒绝——E7 "残留旧桥静默截流" 的现场形状。
/// 子进程探针：复用本测试二进制，holder 模式下按父进程传入的 pty 路径 open，
/// 就绪文件握手（harness 自身的 stdout 输出不可作握手信道），父进程关 stdin
/// 即收兵。
#[test]
fn uart_excl_cross_rej() {
    let (_master, _slave_keepalive, slave_path) = pty_pair_with_path();
    if excl_holder_probe() {
        return;
    }
    let ready = std::env::temp_dir().join(format!("rr3-excl-probe-{}.r", std::process::id()));
    let _ = std::fs::remove_file(&ready);
    let mut child = spawn_excl_holder(&slave_path, &ready);
    wait_excl_ready(&mut child, &ready, &slave_path);
    match Rr3UartConn::open(&slave_path) {
        Ok(_) => {
            drop(child.stdin.take());
            let _ = child.wait();
            let _ = std::fs::remove_file(&ready);
            panic!("跨进程二次 open 必须被拒（flock 排他）");
        }
        Err(err) => assert_excl_error(err),
    }
    drop(child.stdin.take()); // 关 stdin 收兵
    let _ = child.wait();
    let _ = std::fs::remove_file(&ready);
}

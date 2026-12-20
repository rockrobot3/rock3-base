// SPDX-License-Identifier: Apache-2.0
//! 写面用例（批901 自 `conn.rs` 拆出）：空片写不产线上字节、写预算命中/
//! 正常/取消三档、注入构造失败归还 fd。共享构造器 `hdr`/`frame` 与 pty
//! 夹具在父分册；本册只钉写路径的线上行为，判据逐字不变。

use super::super::pty::{pty_pair, rr3_mark_recent};
use super::{frame, hdr};
use crate::transport::buf::Rr3FrameBuf;
use crate::transport::frame::rr3_frame_to_bytes;
use crate::transport::uart::{c_poll, PollFd, Rr3UartConn, POLLIN, RR3_UART_BAUD_DEFAULT};
use crate::transport::Rr3TransportConn;
use std::format;
use std::io::Read;
use std::os::unix::io::{AsRawFd, IntoRawFd};
use std::vec;

/// 空片写是纯空操作（批650）：前导只护正式字节——`write(&[])` 不得在线上留
/// 半个字节，也不得借机睡出间隔。旧实现在"空闲"档会先发 `\n` 再回报 0。
#[test]
fn write_empty_no_preamble() {
    let (master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.last_tx = None; // 空闲档：空写若走前导，master 端立即可读
    use std::io::Write as _;
    assert_eq!(conn.write(&[]).expect("空写必须成功"), 0);
    let mut pfd = PollFd {
        fd: master.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    };
    // SAFETY：pfd 活到调用返回，fd 由 master 持有。
    let r = unsafe { c_poll(&mut pfd, 1, 100) };
    assert_eq!(r, 0, "空写不得产生任何线上字节（旧实现在此收到前导 \\n）");
}

/// 写预算命中（批652）：master 不消费时发送队列必满，带预算的写必须在预算内
/// 以 TimedOut 醒来（旧实现会在内核发送队列上永久阻塞）。循环写至多 2MiB——
/// pty 发送队列远小于该量，未命中即失败。
#[test]
fn write_timeout_hits() {
    use std::io::Write as _;
    let (_master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_wr_timeout_ms(100);
    let chunk = [0u8; 4096];
    let mut total = 0usize;
    let mut last = None;
    for _ in 0..512 {
        let t0 = std::time::Instant::now();
        match conn.write(&chunk) {
            Ok(n) => {
                total += n;
                continue;
            }
            Err(e) => {
                last = Some((e, t0.elapsed()));
                break;
            }
        }
    }
    let Some((e, dt)) = last else {
        panic!("2MiB 未灌满发送队列（已写 {total}B）：写预算未生效（旧实现会永久阻塞）");
    };
    assert_eq!(
        e.kind(),
        std::io::ErrorKind::TimedOut,
        "写预算耗尽必须 TimedOut: {e}"
    );
    assert!(
        format!("{e}").contains("写超时"),
        "错误文案必须点名写超时：{e}"
    );
    assert!(
        dt >= std::time::Duration::from_millis(80),
        "必须等满预算才回错={dt:?}"
    );
    assert!(
        dt < std::time::Duration::from_secs(2),
        "预算未按时生效={dt:?}"
    );
}

/// 预算档不改变正常路径（批652）：小帧在预算内立即写出，master 读回逐字节一致。
#[test]
fn write_timeout_normal() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_wr_timeout_ms(1000);
    let back = frame(hdr(3), b"wto");
    rr3_mark_recent(&mut conn);
    conn.rr3_send_buf(Rr3FrameBuf::try_from(&back).unwrap())
        .unwrap();
    let want = rr3_frame_to_bytes(&back).unwrap();
    let mut echo = vec![0u8; want.len()];
    master.read_exact(&mut echo).unwrap();
    assert_eq!(echo, want, "写预算档下正常帧必须逐字节不变");
}

/// 预算可取消（批652）：`0` 回缺省纯阻塞档（字段归 None），随后正常写不受影响。
#[test]
fn write_timeout_off() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_wr_timeout_ms(100);
    conn.rr3_wr_timeout_ms(0);
    assert!(conn.wr_timeout.is_none(), "0 必须回缺省档（None）");
    use std::io::Write as _;
    rr3_mark_recent(&mut conn);
    assert_eq!(conn.write(b"z").unwrap(), 1, "取消预算后小写必须完整落笔");
    let mut one = [0u8; 1];
    master.read_exact(&mut one).unwrap();
    assert_eq!(one, [b'z']);
}

/// 超 i32::MAX 的预算钳到 i32::MAX（u32→i32 直接截断会变负，超时语义反转）。
#[test]
fn write_timeout_clamps_huge() {
    let (_master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_wr_timeout_ms(u32::MAX);
    assert_eq!(conn.wr_timeout, Some(i32::MAX), "超界预算必须钳到 i32::MAX");
    conn.rr3_wr_timeout_ms(i32::MAX as u32 + 1);
    assert_eq!(conn.wr_timeout, Some(i32::MAX));
}

/// 取消预算后必须回缺省阻塞档（批659）：超时档写入会临时把 fd 切非阻塞、
/// 写完无条件恢复；取消预算后队列仍满时，写应重新"阻塞等"而不是立刻
/// `WouldBlock`。若漏恢复，本用例 300ms 内就会收到 `WouldBlock`。
#[test]
fn write_timeout_cancel_blocks() {
    use std::io::Write as _;
    let (master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_wr_timeout_ms(100);
    let chunk = [0u8; 4096];
    let mut hit = false;
    for _ in 0..512 {
        if conn.write(&chunk).is_err() {
            hit = true;
            break;
        }
    }
    assert!(hit, "2MiB 未灌满发送队列：写预算未生效");
    conn.rr3_wr_timeout_ms(0);
    let (tx, rx) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || {
        let _ = tx.send(conn.write(&[0x5Au8]));
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "取消预算后写必须阻塞（fd 未回阻塞档？）"
    );
    // 挂断放行：对端关闭即唤醒阻塞写（错误形状）。不用"读一段排空"放行——
    // Linux pty 的写唤醒阈值不保证一次 4096 读就够（批659 CI 实锤）。
    drop(master);
    let r = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("挂断后阻塞写必须醒来");
    assert!(r.is_err(), "对端关闭后阻塞写必须报错: {r:?}");
    let _ = h.join();
}

/// 注入构造失败必须归还 fd（批650）：`from_fd` 取得 fd 所有权，任何失败路径
/// 都要 close——生产 `open` 的失败契约在测试注入面同款。非 tty（socketpair）
/// 让 tcgetattr 必失败；旧实现 fd 留在进程里，对端写入还能成功。
#[test]
fn from_fd_err_releases() {
    use std::io::Write as _;
    let (a, mut b) = std::os::unix::net::UnixStream::pair().expect("socketpair 失败");
    assert!(Rr3UartConn::from_fd(a.into_raw_fd(), RR3_UART_BAUD_DEFAULT).is_err());
    assert!(
        b.write(&[1]).is_err(),
        "配置失败后 fd 必须已归还：对端写应 EPIPE（旧实现写成功）"
    );
    // 档位校验失败同样发生在取得所有权之后，fd 照样归还。
    let (a2, mut b2) = std::os::unix::net::UnixStream::pair().expect("socketpair 失败");
    assert!(Rr3UartConn::from_fd(a2.into_raw_fd(), 12345).is_err());
    assert!(
        b2.write(&[1]).is_err(),
        "波特率拒绝同样不得留下 fd：对端写应 EPIPE"
    );
}

// SPDX-License-Identifier: Apache-2.0
//! 连接读写面用例：帧往返/拒收/超时/前导/空写/注入构造。

// no_std 显式化（0.0.7 批B 口径）：std prelude 不随 `#![no_std]` 隐式注入
use super::pty::{pty_pair, pty_pair_with_path, rr3_mark_recent, set_read_timeout};
use crate::protocol::header::{opcode, Rr3HdrError, Rr3Header};
use crate::transport::buf::Rr3FrameBuf;
use crate::transport::frame::{rr3_frame_to_bytes, Rr3Frame, Rr3FrameError};
use crate::transport::uart::{
    c_poll, rr3_uart_baud_speed, PollFd, Rr3UartConn, POLLIN, RR3_UART_BAUD_DEFAULT,
};
use crate::transport::Rr3TransportConn;
use std::format;
use std::io::Read;
use std::os::unix::io::{AsRawFd, IntoRawFd};
use std::path::Path;
use std::vec;

fn hdr(payload_len: u32) -> Rr3Header {
    let mut h = Rr3Header::rr3_hdr_broadcast(opcode::SEND, payload_len);
    h.trace_id = 0x1234_5678;
    h.timestamp_ns = 100;
    h.src_task = 7;
    h
}

/// 构造与读回比对的帧：头里的 CRC 由载荷算出（线面真值，不是发送前的 0）
fn frame(header: Rr3Header, payload: &[u8]) -> Rr3Frame {
    let mut f = Rr3Frame {
        header,
        payload: payload.to_vec(),
    };
    f.header.payload_crc32 = crate::protocol::header::rr3_crc32(payload);
    f
}

/// 宿主往返必须能醒来：VMIN=0/VTIME 档下无数据静默即回错误（Closed 形状），
/// 而不是像缺省阻塞读那样永久挂住——板死/断线时调用线程必须能被释放。
#[test]
fn read_empty_recv() {
    let (_master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    conn.rr3_set_read_timeout(2).expect("设读超时失败");
    let t0 = std::time::Instant::now();
    let r = conn.rr3_recv_buf();
    let dt = t0.elapsed();
    assert!(r.is_err(), "无数据必须报错（不得假装收到帧）: {r:?}");
    assert!(
        dt >= std::time::Duration::from_millis(150),
        "不得提前返回（应等满静默窗口）={dt:?}"
    );
    assert!(
        dt < std::time::Duration::from_secs(2),
        "超时档未生效（仍在阻塞）={dt:?}"
    );
}

/// 空闲前导：`last_tx` 归 None（开口后首突发 / 长空闲）后首个写必须先出
/// 一个 `\n` 再出正式字节——帧失步根因处置的线上行为钉在这里（2026-10-30，
/// 判据实验与机理见 [`Rr3UartConn::tx_idle_preamble`]）。
#[test]
fn tx_idle_burst_idle() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    // 模拟"开口后从未写过"：from_fd 出厂置 Some(now)，这里显式归 None。
    conn.last_tx = None;
    let back = frame(hdr(3), b"abc");
    conn.rr3_send_buf(Rr3FrameBuf::try_from(&back).unwrap())
        .unwrap();
    use std::io::Read as _;
    let mut pre = [0u8; 1];
    master.read_exact(&mut pre).unwrap();
    assert_eq!(pre[0], 0x0A, "空闲后首突发必须以 \\n 前导开头");
    // 紧接着就是完整帧（2ms 间隔远小于 pty 读的阻塞窗）
    let want = rr3_frame_to_bytes(&back).unwrap();
    let mut echo = vec![0u8; want.len()];
    master.read_exact(&mut echo).unwrap();
    assert_eq!(echo, want, "前导之后正式帧必须逐字节完整");

    // 连续第二次发送：钉"刚写过"档（不依赖真实时钟的 20ms 窗），不得再插前导
    rr3_mark_recent(&mut conn);
    conn.rr3_send_buf(Rr3FrameBuf::try_from(&back).unwrap())
        .unwrap();
    let mut echo2 = vec![0u8; want.len()];
    master.read_exact(&mut echo2).unwrap();
    assert_eq!(echo2, want, "紧邻的第二次突发不得插前导");
}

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

/// 正常帧：整帧写入 → 整帧读回（阻塞路径）；反向发送同一条 blanket impl 面验证。
#[test]
fn uart_trip_frame() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    let f = frame(hdr(5), b"hello");
    let bytes = rr3_frame_to_bytes(&f).unwrap();
    use std::io::Write as _;
    master.write_all(&bytes).unwrap();

    let got = conn.rr3_recv_buf().expect("正常帧必须整帧读回");
    assert_eq!(
        Rr3Frame::try_from(got).unwrap(),
        f,
        "PTY 往返逐字节一致（raw 模式不得吃改写任何字节）"
    );

    // 反向：conn 发送（blanket impl → write_all + flush）→ master 读回
    let back = frame(hdr(3), b"abc");
    rr3_mark_recent(&mut conn);
    conn.rr3_send_buf(Rr3FrameBuf::try_from(&back).unwrap())
        .unwrap();
    let mut echo = vec![0u8; bytes_len(&back)];
    master.read_exact(&mut echo).unwrap();
    assert_eq!(echo, rr3_frame_to_bytes(&back).unwrap());
}

fn bytes_len(f: &Rr3Frame) -> usize {
    crate::protocol::header::RR3_IPC_HDR_SIZE + f.payload.len()
}

/// 坏 magic：头层拒收路径在真实 fd 上保持同语义（Header(BadMagic)），且
/// 拒收后连接不报废——后续正常帧照常收发。
#[test]
fn uart_rej_bad_resumes() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    let mut bad = hdr(2).to_bytes().to_vec();
    bad[0..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    use std::io::Write as _;
    master.write_all(&bad).unwrap();
    assert!(
        matches!(
            conn.rr3_recv_buf(),
            Err(Rr3FrameError::Header(Rr3HdrError::BadMagic { .. }))
        ),
        "坏 magic 必须被头层拒收"
    );

    let f = frame(hdr(1), b"z");
    master.write_all(&rr3_frame_to_bytes(&f).unwrap()).unwrap();
    let got = conn.rr3_recv_buf().expect("拒收后必须能重新同步收帧");
    assert_eq!(Rr3Frame::try_from(got).unwrap(), f);
}

/// 半帧：只写 64 字节即静默——读侧 VTIME 超时吐 0，read_fill 计数给出
/// `TornHeader { got: 64 }`（半帧不得当新帧起始）；随后整帧到达仍能整帧读回
/// （runbook ⑤ 的"注入后不死锁"要求在单测里的等价形状）。
#[test]
fn uart_rej_resyncs() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    set_read_timeout(&conn);
    let mut torn = hdr(9).to_bytes().to_vec();
    torn.truncate(64);
    use std::io::Write as _;
    master.write_all(&torn).unwrap();
    assert_eq!(
        conn.rr3_recv_buf(),
        Err(Rr3FrameError::TornHeader { got: 64 }),
        "半帧必须按已读计数拒收"
    );

    // 恢复阻塞语义再收完整帧（与真设备默认路径一致）
    let f = frame(hdr(4), b"res4");
    master.write_all(&rr3_frame_to_bytes(&f).unwrap()).unwrap();
    let got = conn.rr3_recv_buf().expect("半帧后新帧必须完整读回");
    assert_eq!(Rr3Frame::try_from(got).unwrap(), f);
}

/// 超时读（机制面新增护栏，d4 600s 实锤）：静默必须 `Ok(0)` 且**按时醒来**
/// （不死锁不空转）；来数据必须读到，且超时档读过的字节与原帧逐字节一致。
#[test]
fn uart_zero_then_data() {
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    let mut buf = [0u8; 64];
    let t0 = std::time::Instant::now();
    assert_eq!(
        conn.rr3_read_timeout(&mut buf, 80).unwrap(),
        0,
        "静默必须 Ok(0)（此刻无数据语义）"
    );
    assert!(
        t0.elapsed() >= std::time::Duration::from_millis(70),
        "必须等满超时才返回（未按时醒来 = 语义漂移）"
    );
    use std::io::Write as _;
    let f = frame(hdr(3), b"t/o");
    let bytes = rr3_frame_to_bytes(&f).unwrap();
    master.write_all(&bytes).unwrap();
    // 就绪读可能是部分读，循环收满整帧
    let mut got = std::vec::Vec::new();
    while got.len() < bytes.len() {
        let n = conn
            .rr3_read_timeout(&mut buf, 2000)
            .expect("有数据必须能读");
        assert!(n > 0, "有数据不得 Ok(0)");
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, bytes, "超时档读出的字节必须与原帧逐字节一致");
}

/// 挂断 ≠ 超时（批620）：master 关闭后 poll 立即报 HUP，旧实现把 read 的 0 当
/// `Ok(0)`（"此刻无数据"），调用方零读计数循环会以 poll 返回速度空转，只能靠
/// 静默阈值兜底重连；现在显式 BrokenPipe，走既有的"读失败 → 重连"路径。
#[test]
fn hangup_not_timeout() {
    let (master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    drop(master);
    let mut buf = [0u8; 8];
    let e = conn
        .rr3_read_timeout(&mut buf, 200)
        .expect_err("挂断不得报 Ok(0)（空转形状）");
    assert_eq!(
        e.kind(),
        std::io::ErrorKind::BrokenPipe,
        "挂断必须走读失败路径: {e}"
    );
}

/// 零读分类（批665）：poll 就绪后的 read 归零只可能是 EOF——revents 仅含
/// POLLIN 的零读不得再按 `Ok(0)`"此刻无数据"上交（桥/音频的零读拍会以 poll
/// 立即返回的速度空转）；三种 revents 形状必须同判 `BrokenPipe`。
#[test]
fn zero_read_is_eof() {
    use crate::transport::uart::{rr3_zero_read, POLLERR, POLLHUP, POLLNVAL};
    for revents in [0i16, POLLIN, POLLHUP | POLLERR | POLLNVAL] {
        let e = rr3_zero_read(revents).expect_err("零读不得报 Ok(0)（空转形状）");
        assert_eq!(
            e.kind(),
            std::io::ErrorKind::BrokenPipe,
            "revents={revents:#06x} 必须走读失败路径: {e}"
        );
    }
}

/// 设备不存在 → open 报 IO 错（错误路径不 panic、不静默）。
#[test]
fn uart_rej_miss_device() {
    assert!(Rr3UartConn::open(Path::new("/nonexistent/rr3-uart-test")).is_err());
}

/// 开口即净（批D1 敞口处置的守门用例）：开口**之前**积压在输入队列的垃圾
/// （坏 magic 头字节，CP2102 残留同形）必须被 configure 的 tcflush 冲掉——
/// 随后开口写入的完整帧整帧读回，垃圾不得混入。走真实 open(path) 入口。
#[test]
fn uart_open_input() {
    let (mut master, _slave_keepalive, slave_path) = pty_pair_with_path();
    use std::io::Write as _;
    // 残留字节：一条坏 magic 头 + 尾巴（若不被冲掉，开口首读必 BadMagic）
    let mut stale = hdr(4).to_bytes().to_vec();
    stale[0..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    stale.extend_from_slice(b"leftover");
    master.write_all(&stale).unwrap();
    // 开口（configure 末尾 tcflush(TCIFLUSH) 冲队列）
    let mut conn = Rr3UartConn::open_with_baud(&slave_path, RR3_UART_BAUD_DEFAULT)
        .expect("按路径 open pty slave 失败");
    // 开口后的新帧必须整帧读回（残留不得当帧前缀混入）
    let f = frame(hdr(5), b"fresh");
    master.write_all(&rr3_frame_to_bytes(&f).unwrap()).unwrap();
    let got = conn.rr3_recv_buf().expect("开口后首帧必须完整读回");
    assert_eq!(
        Rr3Frame::try_from(got).unwrap(),
        f,
        "开口前积压字节必须被 tcflush 净化，开口后字节零改写"
    );
}

/// 波特率档位表：三档内放行，档位外拒绝（静默换档是线路事故）。
#[test]
fn uart_baud_table() {
    assert!(rr3_uart_baud_speed(115200).is_ok());
    assert!(rr3_uart_baud_speed(9600).is_ok());
    assert!(rr3_uart_baud_speed(921600).is_ok());
    assert!(rr3_uart_baud_speed(0).is_err());
    assert!(
        rr3_uart_baud_speed(230400).is_err(),
        "档位动物园不得静默扩张"
    );
}

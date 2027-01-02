// SPDX-License-Identifier: Apache-2.0
//! 连接读写面用例：帧往返/拒收/超时唤醒/前导/零读与挂断；写面另册见
//! `write`（空片写/写预算/注入构造归还，批901 拆出）。

// no_std 显式化（0.0.7 批B 口径）：std prelude 不随 `#![no_std]` 隐式注入
use super::pty::{pty_pair, pty_pair_with_path, rr3_mark_recent, set_read_timeout};
use crate::protocol::header::{opcode, Rr3HdrError, Rr3Header};
use crate::transport::buf::Rr3FrameBuf;
use crate::transport::frame::{rr3_frame_to_bytes, Rr3Frame, Rr3FrameError};
use crate::transport::uart::{rr3_uart_baud_speed, Rr3UartConn, POLLIN, RR3_UART_BAUD_DEFAULT};
use crate::transport::Rr3TransportConn;
use std::io::Read;
use std::path::Path;
use std::vec;

mod write;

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

/// 音频应答行按总预算封口：板慢滴流（无换行）不得把每字节超时累加成总超时。
#[test]
fn audio_line_budget() {
    use crate::audio_session::rr3_read_line_until;
    use std::io::Write as _;
    use std::time::{Duration, Instant};
    let (mut master, mut conn) = pty_pair(RR3_UART_BAUD_DEFAULT);
    let drip = std::thread::spawn(move || {
        for _ in 0..10 {
            if master.write_all(b"x").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });
    let started = Instant::now();
    let err = rr3_read_line_until(&mut conn, started + Duration::from_millis(150))
        .expect_err("慢滴流必须按总预算超时");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "耗时 {:?}",
        started.elapsed()
    );
    let _ = drip.join();
}

/// 波特率档位表：五档（115200/9600/921600/1500000/2000000）内放行，档位外拒绝
/// （静默换档是线路事故）。
#[test]
fn uart_baud_table() {
    for baud in [115200u32, 9600, 921600, 1_500_000, 2_000_000] {
        assert!(rr3_uart_baud_speed(baud).is_ok(), "{baud} 档应放行");
    }
    assert!(rr3_uart_baud_speed(0).is_err());
    assert!(
        rr3_uart_baud_speed(230400).is_err(),
        "档位动物园不得静默扩张"
    );
}

/// 已打开 fd 的 raw 配置面（诊断工具复用）：裸 open 的 tty 缺省停在规范模式/
/// 缺省速率，rr3_uart_raw_fd 配成 raw 8N1 + 指定波特率并撤 O_NONBLOCK；档位表
/// 外仍拒，且不冲输入队列（配置前已进队的字节保留）。
#[test]
fn raw_fd_configure() {
    use crate::transport::uart::{
        c_fcntl, c_tcgetattr, rr3_uart_raw_fd, Termios, B115200, F_GETFL, O_NONBLOCK, VMIN, VTIME,
    };
    use std::io::{Read as _, Write as _};
    use std::os::unix::io::AsRawFd;
    let (mut master, slave, _path) = pty_pair_with_path();
    let fd = slave.as_raw_fd();
    assert!(rr3_uart_raw_fd(fd, 230400).is_err(), "档位表外拒");
    master.write_all(b"pre").unwrap();
    rr3_uart_raw_fd(fd, RR3_UART_BAUD_DEFAULT).expect("raw 配置失败");
    let mut t = Termios::zeroed();
    assert_eq!(unsafe { c_tcgetattr(fd, &mut t) }, 0);
    // raw：ISIG|ICANON|ECHO（两平台同低位 0x1|0x2|0x8）与 OPOST（0x1）清零
    assert_eq!(t.c_lflag & 0xB, 0, "raw 必须摘除 ISIG/ICANON/ECHO");
    assert_eq!(t.c_oflag & 0x1, 0, "raw 必须摘除 OPOST");
    #[cfg(target_os = "linux")]
    {
        const CBAUD: u32 = 0o10017;
        const CIBAUD: u32 = CBAUD << 16;
        assert_eq!(t.c_cflag & CBAUD, B115200, "输出波特率缺省档（CBAUD）");
        assert_eq!(
            t.c_cflag & CIBAUD,
            B115200 << 16,
            "输入波特率缺省档（CIBAUD）"
        );
    }
    #[cfg(target_os = "macos")]
    {
        assert_eq!(t.c_ispeed, B115200, "输入波特率缺省档");
        assert_eq!(t.c_ospeed, B115200, "输出波特率缺省档");
    }
    assert_eq!(t.c_cc[VMIN], 1);
    assert_eq!(t.c_cc[VTIME], 0);
    let flags = unsafe { c_fcntl(fd, F_GETFL) };
    assert_eq!(flags & O_NONBLOCK, 0, "配置后撤除非阻塞位");
    let mut buf = [0u8; 3];
    let mut s = slave.try_clone().unwrap();
    s.read_exact(&mut buf).expect("配置前入队字节不得被冲掉");
    assert_eq!(&buf, b"pre");
}

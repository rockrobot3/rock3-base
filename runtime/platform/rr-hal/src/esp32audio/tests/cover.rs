// SPDX-License-Identifier: Apache-2.0
//! esp32audio 覆盖补充单测：错误面/统计窗与伪串口音频流端到端。

use super::*;

/// 未 open 读、配置漂移、开口失败三路错误面：显式回错不挂死、不回落假数据。
#[test]
fn source_error_paths() {
    use crate::Rr3AudioSource;
    let mut src = Rr3Esp32UartAudioSource::rr3_esp32_source_new(
        std::path::PathBuf::from("/nonexistent/rr3-audio-device"),
        115200,
    );
    let mut buf = [0i16; 4];
    let err = src.read(&mut buf).unwrap_err();
    assert!(
        matches!(err, Rr3HalError::InvalidParam(ref t) if t.rr3_err_text_as_str().contains("open")),
        "{err}"
    );
    let mono = Rr3AudioCfg {
        sample_rate_hz: 16000,
        channels: 1,
        bit_depth: 16,
    };
    assert!(matches!(src.open(mono), Err(Rr3HalError::InvalidParam(_))));
    assert!(matches!(src.open(board_cfg()), Err(Rr3HalError::Busy)));
}

/// 统计窗落账：本窗增量 + 生命周期累计 + 水位推进（二次调用无新增量）。
#[test]
fn stat_tick_window_marks() {
    use std::sync::atomic::Ordering;
    let core = rr3_core_test(2, 16);
    core.chunks.store(10, Ordering::Relaxed);
    core.errs.store(2, Ordering::Relaxed);
    core.reconnects.store(1, Ordering::Relaxed);
    let mut mark = Rr3StatMark::default();
    rr3_stat_tick(&core, &mut mark);
    rr3_stat_tick(&core, &mut mark);
    core.chunks.fetch_add(5, Ordering::Relaxed);
    rr3_stat_tick(&core, &mut mark);
    assert_eq!(core.chunks.load(Ordering::Relaxed), 15);
}

/// 伪串口端到端：假板按行协议完成 AUDIO OFF/ON 握手 → 推 Event 音频帧 →
/// 宿主读线程拆帧入环；旁路命令经同一 UART 写出请求帧（fire-and-forget）。
#[cfg(target_os = "linux")]
mod pty {
    use super::super::*;
    use crate::esp32audio::{Rr3Esp32UartAudioSource, Rr3PeriphCmd, RR3_HOST_TASK};
    use crate::Rr3AudioSource;
    use rr_ipc::{rr3_frame_to_bytes, FrameAssembler, Rr3PayloadType};
    use serde_json::Value;
    use std::ffi::{c_void, CStr};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::raw::c_char;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};

    extern "C" {
        fn openpty(
            amaster: *mut i32,
            aslave: *mut i32,
            name: *mut c_char,
            termp: *const c_void,
            winp: *const c_void,
        ) -> i32;
    }

    fn pty_fixture() -> (File, File, std::path::PathBuf) {
        let (mut master, mut slave) = (0i32, 0i32);
        let mut name = [0 as c_char; 128];
        // SAFETY：出参均为本栈合法指针，termp/winp 传 NULL 取缺省。
        let rc = unsafe {
            openpty(
                &mut master,
                &mut slave,
                name.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(rc, 0, "openpty 失败: {}", std::io::Error::last_os_error());
        let path = std::path::PathBuf::from(
            unsafe { CStr::from_ptr(name.as_ptr()) }
                .to_str()
                .expect("pty 路径 UTF-8"),
        );
        // SAFETY：openpty 返回的 fd 各由 File 唯一接管。
        let m = unsafe { File::from_raw_fd(master) };
        let s = unsafe { File::from_raw_fd(slave) };
        (m, s, path)
    }

    fn poll_read(master: &mut File, buf: &mut [u8], wait_ms: i32) -> Option<usize> {
        let mut pfd = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY：单元素 pollfd 合法，超时毫秒。
        if unsafe { libc::poll(&mut pfd, 1, wait_ms) } <= 0 {
            return None;
        }
        match master.read(buf) {
            Ok(0) | Err(_) => None,
            Ok(n) => Some(n),
        }
    }

    fn read_line(master: &mut File, stop: &AtomicBool, pending: &mut Vec<u8>) -> Option<String> {
        loop {
            if let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = pending.drain(..=pos).collect();
                let mut s = String::from_utf8_lossy(&line[..line.len() - 1]).to_string();
                if s.ends_with('\r') {
                    s.pop();
                }
                return Some(s);
            }
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let mut raw = [0u8; 512];
            let Some(n) = poll_read(master, &mut raw, 50) else {
                continue;
            };
            pending.extend_from_slice(&raw[..n]);
        }
    }

    fn wait_nonempty(
        master: &mut File,
        stop: &AtomicBool,
        pending: &mut Vec<u8>,
    ) -> Option<String> {
        loop {
            let line = read_line(master, stop, pending)?;
            if !line.trim().is_empty() {
                return Some(line);
            }
        }
    }

    fn handshake(master: &mut File, stop: &AtomicBool, pending: &mut Vec<u8>) {
        let off = wait_nonempty(master, stop, pending).expect("收到 AUDIO OFF");
        assert_eq!(off.trim(), "AUDIO OFF");
        master.write_all(b"OK audio off\n").expect("回 OFF 应答");
        let on = wait_nonempty(master, stop, pending).expect("收到 AUDIO ON");
        assert_eq!(on.trim(), "AUDIO ON");
        master.write_all(b"OK audio on\n").expect("回 ON 应答");
        let pcm = [1u8, 0, 2, 0, 3, 0, 4, 0];
        let frame = board_like_frame(1, &pcm, RR3_HOST_TASK);
        let bytes = rr3_frame_to_bytes(&frame).expect("音频帧编码");
        master.write_all(&bytes).expect("推音频帧");
    }

    fn drain_cmds(
        master: &mut File,
        stop: &AtomicBool,
        pending: &mut Vec<u8>,
        tx: &mpsc::Sender<Value>,
    ) {
        let mut asm = FrameAssembler::new();
        if !pending.is_empty() {
            asm.feed(pending);
            pending.clear();
        }
        while !stop.load(Ordering::Relaxed) {
            let mut raw = [0u8; 4096];
            if let Some(n) = poll_read(master, &mut raw, 50) {
                asm.feed(&raw[..n]);
            }
            loop {
                match asm.pull() {
                    Ok(Some((_, payload))) => {
                        let (ty, body) = rr3_body_split(&payload).expect("命令体前缀");
                        if ty == Rr3PayloadType::Request {
                            let v: Value = serde_json::from_slice(&body).expect("命令体 JSON");
                            let _ = tx.send(v);
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
    }

    #[test]
    fn audio_stream_and_cmd() {
        let (master, keep, path) = pty_fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Value>();
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut master = master;
            let mut pending = Vec::new();
            handshake(&mut master, &flag, &mut pending);
            drain_cmds(&mut master, &flag, &mut pending, &tx);
        });
        let (mut source, producer) = Rr3Esp32UartAudioSource::rr3_esp32_source_cmd(path, 115200);
        source.open(board_cfg()).expect("打开 esp32 音频源");
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut got = Vec::new();
        while got.is_empty() && Instant::now() < deadline {
            let mut buf = [0i16; 16];
            let n = source.read(&mut buf).expect("读采样");
            got.extend_from_slice(&buf[..n]);
            if got.is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(got, vec![1, 2, 3, 4], "环内采样与板形帧 PCM 一致");
        producer.rr3_cmd_push(Rr3PeriphCmd::ServoPan(77));
        let v = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("假板收到旁路命令请求帧");
        assert_eq!(v["method"], "rr3.call");
        assert_eq!(v["params"]["topic"], crate::esp32_uart::RR3_SERVO_TOPIC);
        assert_eq!(v["params"]["args"]["angle_deg"], 77);
        drop(source);
        drop(keep);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("假板线程");
    }
}

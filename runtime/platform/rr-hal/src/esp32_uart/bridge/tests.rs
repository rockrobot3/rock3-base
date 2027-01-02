// SPDX-License-Identifier: Apache-2.0
//! 桥面连接盒状态面单测（不触串口）：失败计数/留痕节流/成功清零，构造与
//! 等价状态机可独立验证。

use std::path::PathBuf;

use super::*;

#[test]
fn bad_counts_and_ok_resets() {
    let mut c = Rr3BridgeConn::rr3_bridge_conn_new(PathBuf::from("/dev/null"), 115200);
    assert_eq!(c.fails, 0);
    c.rr3_bad("门一失败");
    assert_eq!(c.fails, 1, "首败必打并计数");
    c.rr3_bad("门二失败");
    assert_eq!(c.fails, 2);
    for i in 0..8 {
        c.rr3_bad(format!("连续失败 {i}"));
    }
    assert_eq!(c.fails, 10);
    c.rr3_ok();
    assert_eq!(c.fails, 0, "全链成功清零");
    c.rr3_ok();
    assert_eq!(c.fails, 0, "无失败时成功不重复打恢复行");
}

#[test]
fn fail_log_throttle_contract() {
    assert!(crate::esp32_uart::rr3_bridge_log_due(1));
    assert!(!crate::esp32_uart::rr3_bridge_log_due(2));
    let every = crate::esp32_uart::RR3_BRIDGE_LOG_EVERY;
    assert!(crate::esp32_uart::rr3_bridge_log_due(every));
    assert!(!crate::esp32_uart::rr3_bridge_log_due(every + 1));
}

/// 无设备路径：开口失败即折 Busy（不静默退化、不睡 settle 窗）。
#[test]
fn missing_device_fails_busy() {
    use crate::esp32_uart::Rr3Esp32UartServo;
    use crate::Rr3PwmServo;
    let mut servo = Rr3Esp32UartServo::rr3_esp32_servo_baud(
        PathBuf::from("/nonexistent/rr3-bridge-device"),
        "pan",
        115200,
    );
    assert!(matches!(servo.set_angle(90), Err(crate::Rr3HalError::Busy)));
}

/// 伪串口对拍夹具（Linux glibc 内置 openpty）：宿主侧经真实 `open_with_baud`
/// 走 termios/flock/窗口配置，假板侧按 rr-ipc 帧协议应答。
#[cfg(target_os = "linux")]
mod pty {
    use super::*;
    use crate::esp32_uart::{
        Rr3Esp32UartDisplay, Rr3Esp32UartServo, RR3_FACE_TOPIC, RR3_PERIPH_TASK, RR3_SERVO_TOPIC,
    };
    use crate::{Rr3Display, Rr3PwmServo};
    use rr_ipc::{
        opcode, rr3_body_encode, rr3_body_split, rr3_frame_to_bytes, FrameAssembler, Rr3Frame,
        Rr3Header, Rr3PayloadType,
    };
    use serde_json::{json, Value};
    use std::ffi::{c_void, CStr};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::raw::c_char;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;

    extern "C" {
        fn openpty(
            amaster: *mut i32,
            aslave: *mut i32,
            name: *mut c_char,
            termp: *const c_void,
            winp: *const c_void,
        ) -> i32;
    }

    struct PtyFixture {
        master: File,
        keep: File,
        path: PathBuf,
    }

    fn pty_fixture() -> PtyFixture {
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
        let path = PathBuf::from(
            unsafe { CStr::from_ptr(name.as_ptr()) }
                .to_str()
                .expect("pty 路径 UTF-8"),
        );
        // SAFETY：openpty 返回的 fd 各由 File 唯一接管。
        let master = unsafe { File::from_raw_fd(master) };
        let keep = unsafe { File::from_raw_fd(slave) };
        PtyFixture { master, keep, path }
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

    fn board_result(topic: &str, args: &Value) -> Value {
        if topic == RR3_SERVO_TOPIC {
            if args["release"].as_bool() == Some(true) {
                return json!({ "released": true });
            }
            let deg = match args.get("angle_deg").and_then(Value::as_i64) {
                Some(100) => 80,
                Some(v) => v,
                None => 90,
            };
            return json!({ "angle_deg": deg });
        }
        if topic == RR3_FACE_TOPIC {
            return json!({ "applied": true });
        }
        json!({})
    }

    fn board_reply(id: u64, method: &str, params: &Value) -> Value {
        let result = if method == "rr3.call" {
            let topic = params["topic"].as_str().unwrap_or("");
            board_result(topic, &params["args"])
        } else {
            json!({})
        };
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    fn write_reply(master: &mut File, v: Value) {
        let payload = rr3_body_encode(Rr3PayloadType::Response, v.to_string().as_bytes());
        let mut hdr = Rr3Header::rr3_hdr_broadcast(opcode::SEND, payload.len() as u32);
        hdr.src_task = RR3_PERIPH_TASK;
        hdr.dst_task = crate::esp32_uart::RR3_TASK_HOST;
        let frame = Rr3Frame {
            header: hdr,
            payload,
        };
        let bytes = rr3_frame_to_bytes(&frame).expect("响应帧编码");
        master.write_all(&bytes).expect("响应写出");
    }

    fn fake_board(mut master: File, stop: Arc<AtomicBool>, tx: mpsc::Sender<Value>) {
        let mut asm = FrameAssembler::new();
        let mut raw = [0u8; 4096];
        while !stop.load(Ordering::Relaxed) {
            let Some(n) = poll_read(&mut master, &mut raw, 50) else {
                continue;
            };
            asm.feed(&raw[..n]);
            loop {
                match asm.pull() {
                    Ok(Some((_, payload))) => {
                        let (ty, body) = rr3_body_split(&payload).expect("请求体前缀");
                        assert_eq!(ty, Rr3PayloadType::Request);
                        let v: Value = serde_json::from_slice(&body).expect("请求体 JSON");
                        let id = v["id"].as_u64().expect("请求 id");
                        let method = v["method"].as_str().expect("请求 method");
                        let _ = tx.send(v.clone());
                        write_reply(&mut master, board_reply(id, method, &v["params"]));
                    }
                    Ok(None) => break,
                    Err(e) => panic!("请求帧解析失败: {e:?}"),
                }
            }
        }
    }

    fn spawn_board(
        master: File,
        stop: &Arc<AtomicBool>,
    ) -> (thread::JoinHandle<()>, mpsc::Receiver<Value>) {
        let (tx, rx) = mpsc::channel();
        let flag = Arc::clone(stop);
        (thread::spawn(move || fake_board(master, flag, tx)), rx)
    }

    /// 舵机桥全往返：首次 ensure（开连接 + settle + 定档）→ 设角回显一致 →
    /// 回读 → 回显不一致拒（连接不死）→ 释放确认。
    #[test]
    fn servo_pty_roundtrip() {
        let PtyFixture { master, keep, path } = pty_fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (h, rx) = spawn_board(master, &stop);
        let mut servo = Rr3Esp32UartServo::rr3_esp32_servo_baud(path, "pan", 115200);
        servo.set_angle(90).expect("设角回显一致");
        assert_eq!(servo.angle().expect("回读角"), 90);
        assert!(servo.set_angle(100).is_err(), "回显不一致须拒");
        assert_eq!(servo.angle().expect("拒后同一连接仍可用"), 90);
        servo.stop().expect("释放确认");
        drop(servo);
        drop(keep);
        stop.store(true, Ordering::Relaxed);
        h.join().expect("假板线程");
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        assert!(n >= 5, "至少 5 次请求往返，实际 {n}");
    }

    /// 显示桥全往返：未证链路时 frame 先发全黑探活帧，draw 后 frame 返回缓存。
    #[test]
    fn display_pty_roundtrip() {
        let PtyFixture { master, keep, path } = pty_fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (h, _rx) = spawn_board(master, &stop);
        let mut disp = Rr3Esp32UartDisplay::rr3_esp32_disp_baud(path, 115200);
        assert_eq!(disp.frame().expect("探活帧"), [0u8; 8]);
        let frame = [0x81, 0x42, 0, 0, 0, 0, 0, 0];
        disp.draw(&frame).expect("出帧");
        assert_eq!(disp.frame().expect("缓存帧"), frame);
        drop(disp);
        drop(keep);
        stop.store(true, Ordering::Relaxed);
        h.join().expect("假板线程");
    }
}

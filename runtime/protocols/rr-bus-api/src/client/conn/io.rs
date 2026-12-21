// SPDX-License-Identifier: Apache-2.0
//! 连接写面与收尾：建连接句柄（写超时 + 独立 shutdown 句柄）、持锁写帧、无锁收尾。

use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rr_ipc::{Rr3Frame, RR3_FRAMING_PLEN_CAP_DEFAULT};

use super::Rr3Inner;

/// 建连接三句柄：reader 用原句柄、写面用 `writer`、收尾用独立 `ctl`（shutdown
/// 不经 `sock` 锁）；写超时设在共享 socket 上，对端不读时写必在时限内失败。
pub(super) fn rr3_open_sock(
    path: &str,
    write_timeout: Duration,
) -> Result<(UnixStream, UnixStream, UnixStream), String> {
    let stream = UnixStream::connect(path).map_err(|e| format!("连总线 {path} 失败: {e}"))?;
    let writer = stream
        .try_clone()
        .map_err(|e| format!("try_clone 失败: {e}"))?;
    let ctl = stream
        .try_clone()
        .map_err(|e| format!("try_clone 失败: {e}"))?;
    writer
        .set_write_timeout(Some(write_timeout))
        .map_err(|e| format!("设写超时失败: {e}"))?;
    Ok((stream, writer, ctl))
}

impl Rr3Inner {
    /// 写一帧（持 `sock` 锁保证帧级原子）。超 1MiB 策略帽先在源头拒；写超时
    /// （Linux 报 WouldBlock / 部分平台报 TimedOut）点名并收尾连接——可能已写出
    /// 半帧，继续写只会让对端按错位长度解析后续字节。
    pub(in crate::client) fn rr3_write_frame(&self, mut frame: Rr3Frame) -> Result<(), String> {
        let plen = frame.payload.len();
        if plen > RR3_FRAMING_PLEN_CAP_DEFAULT {
            return Err(format!(
                "载荷 {plen}B 超总线帧上界 {RR3_FRAMING_PLEN_CAP_DEFAULT}B（rrd 读侧会拒收并断链）"
            ));
        }
        frame.header.payload_len = plen as u32;
        let res = {
            let mut guard = self.sock.lock().unwrap_or_else(|p| p.into_inner());
            rr_ipc::rr3_frame_write_io(&mut *guard, &frame)
        };
        match res {
            Ok(()) => Ok(()),
            Err(e) if rr3_wr_timeout(&e) => {
                self.rr3_shutdown();
                Err(format!(
                    "写帧超时（{}ms 内对端不收，载荷 {plen}B）: {e}",
                    self.wr_timeout.as_millis()
                ))
            }
            Err(e) => Err(format!("写帧失败: {e}")),
        }
    }

    /// 无锁收尾：置 stop + 经独立 `ctl` 句柄 shutdown，唤醒阻塞读写（Drop /
    /// 心跳失败 / 写超时 / 启动失败收尾共用）。
    pub(super) fn rr3_shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.ctl.shutdown(std::net::Shutdown::Both);
    }
}

/// SO_SNDTIMEO 在 Linux 报 WouldBlock、部分平台报 TimedOut：两类同判写超时。
fn rr3_wr_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

// SPDX-License-Identifier: Apache-2.0
//! uds 客户端连接面（批989 自 uds.rs 按职责拆出）：有界 connect 机制。
//!
//! 裸阻塞 connect 在对端 backlog 满时可无限挂起（Linux）：accept 线程卡死而
//! 看门狗线程仍按拍喂狗的组合里，rrd 对外"健康"、模块却静默停在 connect 上
//! 零日志——"卡住不知道在哪"的典型形状。本件把 connect 系统调用纳入与
//! 注册等待同族的上界；impl 挂回 [`Rr3UdsListener`]（同 crate 内 impl 块
//! 不受模块边界约束），对调用方的类型面与函数面径不变。

use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use alloc::format;

use super::uds::Rr3UdsListener;

/// 客户端连接上界（批989）：connect 系统调用与注册等待同族量级（5s）。
/// 上界把"对端 backlog 满时无限阻塞"这一面关死。
pub const RR3_CONNECT_DEADLINE: Duration = Duration::from_secs(5);

impl Rr3UdsListener {
    /// 客户端连接入口（M3 起的模块、`rock3-tools/sim/rr3-sim` 的假设备都走这里）。
    pub fn rr3_connect(path: &Path) -> io::Result<UnixStream> {
        Self::rr3_connect_deadline(path, RR3_CONNECT_DEADLINE)
    }

    /// 有界连接（批989）：connect 系统调用纳入与注册等待同族的上界。
    ///
    /// 超时回 [`io::ErrorKind::TimedOut`] 并点名对端 accept 面；连接线程
    /// detach，对端恢复后其连接完成即随 drop 关闭（内核排队面由进程退出
    /// 回收）。
    pub fn rr3_connect_deadline(path: &Path, timeout: Duration) -> io::Result<UnixStream> {
        let (tx, rx) = std::sync::mpsc::channel();
        let sock_path = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(UnixStream::connect(&sock_path));
        });
        rx.recv_timeout(timeout).unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "连 {} 超时（{timeout:?}）——对端 accept 面疑似卡死或 backlog 满",
                    path.display()
                ),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Rr3TransportEndpoint;

    /// 唯一临时路径：进程号 + 自增计数，免引外部依赖（uds.rs 同款）。
    fn tmp_sock(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "rr3-ipc-uds-{}-{}-{}.sock",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// 有界连接的快速路径（批989）：正常监听端 connect 经 deadline 包装仍即时成功。
    #[test]
    fn connect_deadline_fast() {
        let p = tmp_sock("deadline-fast");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = Rr3UdsListener::rr3_bind(&p).expect("bind 应成功");
        let c = Rr3UdsListener::rr3_connect_deadline(&p, Duration::from_secs(1))
            .expect("有界连活端应成功");
        drop(c);
        drop(listener);
        let _ = std::fs::remove_file(&p);
    }

    /// 有界连接的超时分支（批989，Linux backlog 语义）：不 accept 的监听端
    /// backlog 128 格，成功的 UDS connect 即时完成并占格（fd 关闭才腾格）——
    /// 探针即灌满器：持住每一发成功的有界连接，满格后下一发自然翻 TimedOut。
    /// 首版用阻塞 connect 灌满，第 129 发恰是"无限挂起"的被修形状自身
    /// （本机 macOS 不编译该测试、CI ubuntu 首拍即红——平台盲区由执法腿
    /// 抓回，根因修复改探针自灌）。macOS 满背压语义不同，只在 Linux 拍执法。
    #[test]
    #[cfg(target_os = "linux")]
    fn connect_deadline_timeout() {
        use std::os::unix::net::UnixListener;

        let p = tmp_sock("deadline-hang");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = UnixListener::bind(&p).expect("bind 应成功");
        let mut held = Vec::new();
        let mut full = false;
        for _ in 0..200 {
            match Rr3UdsListener::rr3_connect_deadline(&p, Duration::from_millis(50)) {
                Ok(s) => held.push(s), // 占住一格，继续灌
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    full = true;
                    break;
                }
                Err(e) => panic!("灌满期出现非预期错误: {e}"),
            }
        }
        assert!(full, "backlog 未按预期灌满（backlog 128 语义变化?）");
        let err = Rr3UdsListener::rr3_connect_deadline(&p, Duration::from_millis(300))
            .expect_err("backlog 满时必须限时失败");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(
            err.to_string().contains("accept 面疑似卡死"),
            "点名文案缺失: {err}"
        );
        assert!(held.len() > 8, "满格前应成功入队多条，实得 {}", held.len());
        drop(held);
        drop(listener);
        let _ = std::fs::remove_file(&p);
    }
}

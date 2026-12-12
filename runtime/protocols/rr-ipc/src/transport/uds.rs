// SPDX-License-Identifier: Apache-2.0
//! uds 传输：M2 唯一落地实现（ADR-0006 §5 / ADR-0008）。
//!
//! `Rr3UdsListener` 实现 [`Rr3TransportEndpoint`] + [`Rr3TransportListener`]，
//! `type Conn = UnixStream`——连接侧由 `transport/mod.rs` 对一切 `Read + Write + Send`
//! 的 blanket [`Rr3TransportConn`] 实现覆盖，不另写包装类型。rrd 服务侧因此可以拿到
//! `UnixStream` 具体类型继续走 socket 专有门（读超时 / shutdown），conn.rs 一行不动。
//!
//! cfg(unix)：uds 依赖 `std::os::unix::net`。Windows 侧本模块不参与编译——
//! 与 rrd 的 `conn` / `daemon` 同一条 cfg 边界（见 `rock3-docs/status.md` 能力表口径）。

use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use alloc::format;

use crate::transport::{Rr3TransportEndpoint, Rr3TransportListener};

/// uds 监听端点。
pub struct Rr3UdsListener {
    inner: UnixListener,
}

impl Rr3TransportEndpoint for Rr3UdsListener {
    /// 删上一次运行残留的 socket 文件。不存在 = 已干净，`Ok(())`。
    /// 路径上不是套接字（普通文件/目录/符号链接）= 部署事故：拒删并点名
    /// （批609 的守卫下沉到本方法，任何调用顺序都不会误删用户数据）。
    fn rr3_cleanup(path: &Path) -> io::Result<()> {
        Self::rr3_sock_guard(path)?;
        let Err(e) = std::fs::remove_file(path) else {
            return Ok(());
        };
        if e.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        Err(e)
    }

    /// `UnixListener::bind`。调用前先 `rr3_cleanup`：uds 不允许 bind 到已存在的路径。
    ///
    /// 建后立刻把 socket 收成属主 0600（批629）：bind 的 mode 受进程 umask 影响
    /// （常见 0755），到调用方按部署策略放宽（rrd 的 `rr3_socket_acl_grant` 给
    /// 0660）之前，存在"任何本地用户可连"的窗口——已建立的连接不会因事后 chmod
    /// 被收回。机制层先给最紧，放宽是调用方的策略。
    fn rr3_bind(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let inner = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self { inner })
    }
}

impl Rr3TransportListener for Rr3UdsListener {
    type Conn = UnixStream;

    fn rr3_accept(&self) -> io::Result<UnixStream> {
        self.inner.accept().map(|(s, _)| s)
    }
}

impl Rr3UdsListener {
    /// 独占 bind（0.0.8d 审计 B-9）：先探测路径是否被**存活**实例占用——connect
    /// 成功 = 有活的守护在听，返回 AddrInUse 拒绝启动（双实例夺活实例端点的裂脑
    /// 就此禁绝：旧实例的 supervisor/在册表照跑，新实例却抢走模块连接面，两套
    /// 状态各说各话）；内核明确"无监听者"（ConnectionRefused/NotFound）= 残留死
    /// 文件，清掉再 bind（原无条件 cleanup 语义并入）。**其余探测失败不证明无主**
    /// （EACCES 是端点属主权限、EMFILE 是本进程 fd 耗尽）——这类失败下删文件会
    /// 夺走活实例的端点，fail-closed 原样交回原因。两个实例恰在"探测-清-bind"
    /// 窗口内同时启动的理论竞态仍有残余（UDS 无抽象命名空间），由部署面单实例
    /// 约束（systemd/装机脚本）兜底。
    pub fn rr3_bind_exclusive(path: &Path) -> io::Result<Self> {
        // 探测三态线性化：活实例 / 无主可接管 / 不可证明（fail-closed）。旧写法用
        // 带守卫的 match 臂把"无主"与"其余失败"揉在一处，判定点更多也更难读。
        let probe = match UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "探测到存活实例占用该路径——禁止双实例启动",
                ))
            }
            Err(e) => e,
        };
        if !matches!(
            probe.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
        ) {
            return Err(io::Error::new(
                probe.kind(),
                format!(
                    "探测 {} 失败（{probe}），无法证明无主，拒绝清理接管",
                    path.display()
                ),
            ));
        }
        Self::rr3_cleanup(path)?;
        Self::rr3_bind(path)
    }

    /// 端点路径形状守卫（`rr3_cleanup` 内部单点，批648 自独占 bind 下沉）：路径上
    /// 允许的是套接字文件或空位。普通文件/目录/符号链接出现在这里 = 部署事故
    /// （`--socket` 指错），删掉可能毁用户数据——fail-closed 点名，交人工处置
    /// （批609）。
    fn rr3_sock_guard(path: &Path) -> io::Result<()> {
        use std::os::unix::fs::FileTypeExt;
        match std::fs::symlink_metadata(path) {
            Ok(md) if !md.file_type().is_socket() => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} 存在但不是套接字（部署事故），拒绝删除接管",
                    path.display()
                ),
            )),
            _ => Ok(()),
        }
    }

    /// 客户端连接入口（M3 起的模块、`rock3-tools/sim/rr3-sim` 的假设备都走这里）。
    pub fn rr3_connect(path: &Path) -> io::Result<UnixStream> {
        UnixStream::connect(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::header::{opcode, rr3_crc32, Rr3Header};
    use crate::transport::buf::Rr3FrameBuf;
    use crate::transport::frame::Rr3Frame;
    use crate::transport::{Rr3TransportConn, Rr3TransportEndpoint, Rr3TransportListener};

    /// 唯一临时路径：进程号 + 自增计数，免引外部依赖
    fn tmp_sock(tag: &str) -> std::path::PathBuf {
        use std::format;
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "rr3-ipc-uds-{}-{}-{}.sock",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn hdr(payload_len: u32) -> Rr3Header {
        Rr3Header::rr3_hdr_broadcast(opcode::SEND, payload_len)
    }

    /// cleanup 对不存在的路径不报错；残留 socket 删干净；普通文件拒删且原样保留
    /// （批648：守卫下沉到 cleanup 自身，任何调用顺序都不误删用户数据）
    #[test]
    fn uds_cleanup_guard() {
        let p = tmp_sock("cleanup");
        Rr3UdsListener::rr3_cleanup(&p).expect("不存在也须 Ok");
        {
            let _l = Rr3UdsListener::rr3_bind(&p).expect("造残留 socket");
        }
        assert!(p.exists(), "drop 后 socket 文件残留");
        Rr3UdsListener::rr3_cleanup(&p).expect("残留 socket 须被清掉");
        assert!(!p.exists());
        std::fs::write(&p, b"ops data").expect("造普通文件");
        let e = Rr3UdsListener::rr3_cleanup(&p).expect_err("普通文件必须拒删");
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
        assert_eq!(std::fs::read(&p).expect("普通文件须留存"), b"ops data");
        let _ = std::fs::remove_file(&p);
    }

    /// bind → accept → 客户端 send_buf / 服务端 recv_buf：整帧往返，所有权随值移交
    #[test]
    fn uds_trip_traits() {
        let p = tmp_sock("roundtrip");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = Rr3UdsListener::rr3_bind(&p).expect("bind 应成功");
        let server = std::thread::spawn(move || {
            let mut conn = listener.rr3_accept().expect("accept 应成功");
            conn.rr3_recv_buf().expect("recv 应成功")
        });
        let mut client = Rr3UdsListener::rr3_connect(&p).expect("connect 应成功");
        let mut buf = Rr3FrameBuf::rr3_new(hdr(5));
        buf.rr3_payload_mut().copy_from_slice(b"hello");
        // 故意不 seal：send_buf 必须幂等补 seal，发出去的不是全 0 头
        client.rr3_send_buf(buf).expect("send 应成功");
        let got = server.join().expect("服务线程不该 panic");
        assert_eq!(got.rr3_payload(), b"hello");
        // send_buf 幂等 seal 时把 CRC 算进头：期望头必须带 CRC（不是 0）
        let mut want = hdr(5);
        want.payload_crc32 = rr3_crc32(b"hello");
        assert_ne!(want.payload_crc32, 0, "带载荷的头 CRC 必须非零");
        assert_eq!(*got.rr3_header(), want);
        let _ = std::fs::remove_file(&p);
    }

    /// 值视图（Rr3Frame）→ 缓冲 → uds → 读回：与既有帧层互操作
    #[test]
    fn uds_value_unchanged() {
        let p = tmp_sock("valueframe");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = Rr3UdsListener::rr3_bind(&p).unwrap();
        let server = std::thread::spawn(move || {
            let mut conn = listener.rr3_accept().unwrap();
            Rr3Frame::try_from(conn.rr3_recv_buf().unwrap()).unwrap()
        });
        let mut client = Rr3UdsListener::rr3_connect(&p).unwrap();
        let mut f = Rr3Frame {
            header: hdr(3),
            payload: b"abc"[..].to_vec(),
        };
        f.header.payload_crc32 = rr3_crc32(&f.payload);
        client
            .rr3_send_buf(Rr3FrameBuf::try_from(&f).unwrap())
            .unwrap();
        let back = server.join().unwrap();
        assert_eq!(back.header.payload_crc32, rr3_crc32(b"abc"));
        assert_eq!(back, f);
        let _ = std::fs::remove_file(&p);
    }

    /// bind 后权限即收 0600（批629）：调用方放宽到 0660 之前，不留给"任何本地
    /// 用户可连"的窗口（bind 的 mode 受 umask 影响，常见 0755）。
    #[test]
    fn bind_mode_owner() {
        use std::os::unix::fs::PermissionsExt;
        let p = tmp_sock("mode");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let live = Rr3UdsListener::rr3_bind(&p).expect("bind 应成功");
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "socket 建后须先收属主");
        drop(live);
        let _ = std::fs::remove_file(&p);
    }

    /// 对端先写半帧头再关闭：recv 报 TornHeader，不得当新帧起始
    #[test]
    fn uds_rej_torn_header() {
        let p = tmp_sock("torn");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = Rr3UdsListener::rr3_bind(&p).unwrap();
        let server = std::thread::spawn(move || {
            let mut conn = listener.rr3_accept().unwrap();
            conn.rr3_recv_buf()
        });
        let mut client = Rr3UdsListener::rr3_connect(&p).unwrap();
        use std::io::Write;
        let mut torn = hdr(3).to_bytes().to_vec();
        torn.truncate(64);
        client.write_all(&torn).unwrap();
        drop(client);
        let err = server.join().unwrap().unwrap_err();
        assert!(matches!(
            err,
            crate::transport::frame::Rr3FrameError::TornHeader { got: 64 }
        ));
        let _ = std::fs::remove_file(&p);
    }

    /// 对端干净关闭：recv 报 Closed
    #[test]
    fn uds_recv_closed() {
        let p = tmp_sock("closed");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let listener = Rr3UdsListener::rr3_bind(&p).unwrap();
        let server = std::thread::spawn(move || {
            let mut conn = listener.rr3_accept().unwrap();
            conn.rr3_recv_buf()
        });
        let client = Rr3UdsListener::rr3_connect(&p).unwrap();
        drop(client);
        let err = server.join().unwrap().unwrap_err();
        assert_eq!(err, crate::transport::frame::Rr3FrameError::Closed);
        let _ = std::fs::remove_file(&p);
    }

    /// B-9：存活实例在听 = 独占 bind 拒且不得动活的端点文件，活实例照常服务。
    /// 先消费掉 `rr3_bind_exclusive` 探测时排进 accept 队列的那条连接，再连新客户端
    /// ——若把 listener 移进线程只 accept 一次，闭包结束即 drop listener，第 209 行
    /// 的新连接会与"监听端已关闭"竞态（macOS 上实锤 ConnectionRefused 偶发）。
    #[test]
    fn bind_listener() {
        let p = tmp_sock("excl-live");
        Rr3UdsListener::rr3_cleanup(&p).unwrap();
        let live = Rr3UdsListener::rr3_bind(&p).expect("先起一个活实例");
        let err = match Rr3UdsListener::rr3_bind_exclusive(&p) {
            Err(e) => e,
            Ok(_) => panic!("存活实例在听时必须拒绝独占 bind"),
        };
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "存活实例必须拒");
        assert!(p.exists(), "拒绝不得删活实例的端点文件");
        let probe = live.rr3_accept().expect("活实例 accept 应成功");
        let _c = Rr3UdsListener::rr3_connect(&p).expect("活实例仍可连");
        drop(probe);
        drop(live);
        let _ = std::fs::remove_file(&p);
    }

    /// B-9：残留死 socket（实例已亡、文件还在）= 清掉后正常 bind（接续原 cleanup 语义）
    /// 等"垂死窗口"关闭（批982）：drop 后内核关闭 listen fd 有延迟（qemu 单核
    /// 模拟下尤甚——批951/批982 两拍 CI flake），窗口内 connect 仍成功，会被
    /// `rr3_bind_exclusive` 的探测误判"存活实例"而拒启。等 connect 翻 refused
    /// 再进入断言，模拟崩溃现场的语义不变；生产侧 fail-closed 语义不动
    /// （拒启是安全方向，rrd.service Restart 自愈重试）。
    fn wait_probe_dead(p: &Path) {
        for _ in 0..200 {
            match UnixStream::connect(p) {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return,
                Ok(s) => drop(s),
                Err(_) => return,
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// B-9：残留死 socket（实例已亡、文件还在）= 清掉后正常 bind（接续原 cleanup 语义）
    #[test]
    fn bind_stale_socket() {
        let p = tmp_sock("excl-stale");
        {
            let _s = Rr3UdsListener::rr3_bind(&p).expect("先绑一次");
        }
        assert!(p.exists(), "drop 后 socket 文件残留（模拟崩溃现场）");
        wait_probe_dead(&p);
        let live = Rr3UdsListener::rr3_bind_exclusive(&p).expect("残留须被清掉并成功 bind");
        drop(live);
        let _ = std::fs::remove_file(&p);
    }

    /// 批609：端点路径被普通文件占用（`--socket` 指错）= 部署事故——拒启且**不得
    /// 删除**（旧实现把 connect 的一切失败读成"死文件"，会顺手删掉用户数据）。
    #[test]
    fn bind_non_socket_kept() {
        let p = tmp_sock("excl-file");
        std::fs::write(&p, b"ops data").expect("造普通文件");
        let err = match Rr3UdsListener::rr3_bind_exclusive(&p) {
            Err(e) => e,
            Ok(_) => panic!("普通文件占位时必须拒启"),
        };
        let msg = std::format!("{err}");
        assert!(msg.contains("拒绝"), "错误文案必须点名拒绝接管: {msg}");
        assert_eq!(
            std::fs::read(&p).expect("普通文件须原样留存"),
            b"ops data",
            "拒启不得删除非套接字文件"
        );
        let _ = std::fs::remove_file(&p);
    }
}

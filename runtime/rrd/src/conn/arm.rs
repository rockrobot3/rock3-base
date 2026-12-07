// SPDX-License-Identifier: Apache-2.0
//! 连接建立窗口的套接字配置（自 `conn.rs` 抽出，批777）：写超时、注册前读超时
//! 与"对端已走"的静默分类。父模块只留连接主流程与收尾。

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Rr3ConnCtx, Rr3End, RR3_FAN_WRITE_TIMEOUT};
use crate::rr3_lock;

/// 连接建立窗口的套接字配置：写超时 + 注册前读超时。
///
/// macOS 对**已断开**的 UNIX socket 设 `SO_SNDTIMEO`/`SO_RCVTIMEO` 返回 EINVAL
/// （Linux 允许，随后读首帧得 EOF）——bind 独占探测与一次性客户端早退都是正常形状，
/// 不能写成连接故障；`rr3_arm_err` 先探对端再决定静默还是点名。
pub(super) fn rr3_conn_arm(
    stream: &UnixStream,
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
) -> Result<(), Rr3End> {
    if let Err(e) = rr3_lock(out).set_write_timeout(Some(RR3_FAN_WRITE_TIMEOUT)) {
        return Err(rr3_arm_err(stream, "set_write_timeout 失败", e));
    }
    let ms = ctx.pre_register_timeout_ms.max(1);
    if let Err(e) = stream.set_read_timeout(Some(Duration::from_millis(ms))) {
        return Err(rr3_arm_err(stream, "set_read_timeout 失败", e));
    }
    Ok(())
}

/// 设超时失败时的分类：对端已走 = `Quiet`（静默），否则点名原错误。
fn rr3_arm_err(stream: &UnixStream, what: &str, e: std::io::Error) -> Rr3End {
    if rr3_peer_gone(stream) {
        Rr3End::Quiet
    } else {
        Rr3End::Note(format!("{what}: {e}"))
    }
}

/// 对端是否在服务开始前已经走掉（探针连接/早退客户端）：非阻塞 peek 见 EOF 即真。
///
/// macOS 对**已断开**的 UNIX socket 设 `SO_SNDTIMEO` 返回 EINVAL（Linux 允许，随后
/// 读首帧得 EOF）——bind 独占探测与一次性客户端早退都是正常形状，不能写成连接故障。
/// 只在"设超时失败"这条错误路径调用。peek 到在途数据（返回值 1）**不算走**：客户端
/// 可能发完请求立刻关闭，请求仍应被读完并应答/记账（应答写失败由写路径单独点名）。
pub(super) fn rr3_peer_gone(stream: &UnixStream) -> bool {
    use std::os::unix::io::AsRawFd;
    let mut b = [0u8; 1];
    // SAFETY: fd 来自存活的本函数参数（UnixStream 持有），缓冲区长度为 1 且栈上有效；
    // MSG_PEEK 不消费字节、MSG_DONTWAIT 不改 fd 的阻塞态，调用不引入别名或生命周期问题。
    let n = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            b.as_mut_ptr().cast(),
            b.len(),
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    n == 0
}

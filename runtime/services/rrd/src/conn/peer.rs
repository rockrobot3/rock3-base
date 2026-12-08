// SPDX-License-Identifier: Apache-2.0
//! 已注册连接的身份（自 `conn.rs` 抽出，批765）：任务号、登记名、写死标志与
//! 拒收点名计数。身份一经握手成功即固定，构造只走 [`Rr3Peer::rr3_new`] 单点。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// 一条已注册连接的身份证
pub(super) struct Rr3Peer {
    pub(super) task: u64,
    pub(super) name: String,
    /// 写向坏死标志（批615）：任何一次写失败（含写超时与部分写）都可能把字节流
    /// 截在帧中间——此后这条 socket 上的任何写入都不可信，对端会按错位的长度前缀
    /// 解析后面的字节。writer 线程与应答路径都在失败时置位，读者线程在每帧处理前
    /// 检查并按"连接断开"收尾（走标准死亡记账），不在残帧流上继续补应答。
    write_dead: Arc<AtomicBool>,
    /// 心跳被拒累计（批764）：拒心跳是**周期**事件（心跳间隔级），逐颗一行会在
    /// 模块卡住时把日志环冲垮；点名按第 1 次与其后每 64 次（与拒绝记账同节奏）。
    pub(super) beat_rej: AtomicU64,
    /// 发布体形状被拒累计（批765）：坏形发布可能出现在热路径上，逐帧一行同样
    /// 会冲垮日志环；点名节奏同 `beat_rej`（共用 `rr3_rej_due`）。
    pub(super) pub_bad: AtomicU64,
}

impl Rr3Peer {
    /// 构造已注册连接的身份（构造单点）：任务号、登记名、写死标志共享，拒收
    /// 计数从 0 起（批764）。
    pub(super) fn rr3_new(task: u64, name: String, write_dead: Arc<AtomicBool>) -> Self {
        Self {
            task,
            name,
            write_dead,
            beat_rej: AtomicU64::new(0),
            pub_bad: AtomicU64::new(0),
        }
    }

    /// 标记写向已坏（幂等）：writer 与应答路径共用这一个位。
    pub(super) fn rr3_mark_write_dead(&self) {
        self.write_dead.store(true, Ordering::Relaxed);
    }

    /// 写向是否已坏：读者线程的收尾判据。
    pub(super) fn rr3_write_dead(&self) -> bool {
        self.write_dead.load(Ordering::Relaxed)
    }
}

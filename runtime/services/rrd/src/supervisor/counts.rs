// SPDX-License-Identifier: Apache-2.0
//! supervisor 现行计数（批1212）：计划 / 活 / 待启三格。
//!
//! 为什么单点：这三格此前只进**周期摘要行**（窗口缺省 10min 一行），运维手里有总线时
//! 不会去翻日志——`rr3-ctl status` 因此答不出"现在欠着什么计划、有几个待启"。本模块把
//! 三格做成进程级只读快照：supervisor 线程每拍写一次（三个 `usize` 的原子存），
//! ctl.status 读一次，热路径上没有锁、没有分配。
//!
//! 语义（与摘要行同名同义）：`jobs` = 计划表里的 spawn 计划数；`alive` = 已起未收尸的
//! 子进程数；`due` = 退避表里到期待执行的重启数。三格都是"瞬时欠账"，不是累计计数。

use std::sync::atomic::{AtomicUsize, Ordering};

static RR3_SUP_JOBS: AtomicUsize = AtomicUsize::new(0);
static RR3_SUP_ALIVE: AtomicUsize = AtomicUsize::new(0);
static RR3_SUP_DUE: AtomicUsize = AtomicUsize::new(0);

/// 写入本拍三格（supervisor 线程每拍调用一次；顺序无关，读者拿到的至多是上一拍的值）。
pub fn rr3_sup_counts_set(sizes: (usize, usize, usize)) {
    RR3_SUP_JOBS.store(sizes.0, Ordering::Relaxed);
    RR3_SUP_ALIVE.store(sizes.1, Ordering::Relaxed);
    RR3_SUP_DUE.store(sizes.2, Ordering::Relaxed);
}

/// 读三格（ctl.status 用）。只读快照，不保证三格出自同一拍——三格本来就是"欠账面"，
/// 差一拍不影响判读，不为此加锁。
pub fn rr3_sup_counts() -> (usize, usize, usize) {
    (
        RR3_SUP_JOBS.load(Ordering::Relaxed),
        RR3_SUP_ALIVE.load(Ordering::Relaxed),
        RR3_SUP_DUE.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 写入即读出（三格各走各的位，不串）。
    #[test]
    fn counts_roundtrip() {
        rr3_sup_counts_set((3, 5, 1));
        assert_eq!(rr3_sup_counts(), (3, 5, 1), "三格各归各位");
        rr3_sup_counts_set((0, 6, 0));
        assert_eq!(rr3_sup_counts(), (0, 6, 0), "稳态欠账为 0");
    }
}

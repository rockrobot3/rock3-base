// SPDX-License-Identifier: Apache-2.0
//! esp32audio 核心测试构造口（仅测试面，覆盖率扫面排除）：给 ingest 纯逻辑单测
//! 提供不触设备的最小 Rr3Esp32AudioCore。

use super::*;

pub(crate) fn rr3_core_test(channels: u8, cap: usize) -> Rr3Esp32AudioCore {
    Rr3Esp32AudioCore {
        path: PathBuf::new(),
        baud: 0,
        channels,
        ring: Mutex::new(Rr3AudioRing::rr3_ring_new(cap)),
        stop: AtomicBool::new(false),
        cmd: None,
        chunks: AtomicU64::new(0),
        errs: AtomicU64::new(0),
        reconnects: AtomicU64::new(0),
    }
}

// SPDX-License-Identifier: Apache-2.0
//! # rr-bus
//!
//! 总线**语义常量 re-export 层**：真值在 `rr-core`（0.0.5 第 II 轮批D₁，ADR-0018
//! 裁定 1），本 crate re-export 保持既有 import 路径逐字不变（`rrd`/`tools` 的
//! `use rr_bus::…` 零波及）。
//!
//! **std 承载客户端已迁 `rr-bus-api`**（基-35 窄化②，批N9 件一，照 `rr-hal-api`
//! ＋`⑨-w` 先例）：五单元承载面直依契约 crate，不再绑本 crate；客户端（连接 →
//! 注册 → 心跳 → 发布 / `rr3.call` / 收帧）见 `rr-bus-api::client`。

pub use rr_core::{
    rr3_event_compose, rr3_frame_compose, rr3_task_kind, Rr3TaskKind, RR3_BROADCAST_DST_TASK,
    RR3_BUS_CONTRACT_VERSION, RR3_METHOD_CALL, RR3_PAYLOAD_EVENT, RR3_PAYLOAD_REQUEST,
    RR3_PAYLOAD_RESPONSE, RR3_PRIORITY_MAX, RR3_PRIORITY_MIN, RR3_TASK_FIRST_MODULE, RR3_TASK_RRD,
    RR3_TOPIC_SEP, RR3_TRACE_ID_DIRECT,
};

#[cfg(test)]
mod tests {
    use super::*;

    // canonical 用例住 rr-core（语义随下沉迁去，见 rr-core 的 task_id_disjoint /
    // priority_window_band）；本模块只留本 crate 专有的 re-export 面判据。

    #[test]
    fn bus_contract_version() {
        assert_eq!(RR3_BUS_CONTRACT_VERSION, 1);
    }

    /// re-export 与 rr-core 真值一致（下沉后防两册漂移）
    #[test]
    fn reexports_rr_truth() {
        assert_eq!(rr_core::RR3_TASK_RRD, RR3_TASK_RRD);
        assert_eq!(rr_core::RR3_METHOD_CALL, RR3_METHOD_CALL);
        assert_eq!(rr_core::RR3_TOPIC_SEP, RR3_TOPIC_SEP);
    }
}

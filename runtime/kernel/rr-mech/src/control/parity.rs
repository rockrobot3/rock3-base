// SPDX-License-Identifier: Apache-2.0
//! 批G G1：安全核逐拍对拍向量（点验矩阵 ⑤ 列载体，architecture §12.6；
//! 0.0.7 方案 §3/§4 批G 行——⑤ 判据：板上真跑输出与宿主面 bit-for-bit 相同，
//! 用例带两条腿：**确定性腿** = 板输出 == 宿主输出（同一输入序列，宿主在
//! harness 里用同一 runner 跑），**契约期望腿** = 期望值来自裁定语义（下方
//! [`RR3_PARITY_EXPECTED`] 手推，语义即父文件 `control.rs` 上方各原语的单元用例 +
//! 模块头"裁定 5"两句话）。
//!
//! 单源纪律：输入序列与期望向量只在这里一份；宿主（rr3-sentinel-harness）与
//! 板上（espidf-sentinel）各自消费同一 runner [`rr3_parity_run`] 跑
//! **真实原语**——板上固件不得直接回显 EXPECTED，那等于自欺（⑤ 列要的是行为
//! 证据，不是复读机）。
//!
//! 全整数、时钟 u64 ms 注入——Rust 整数语义在 xtensa LX6 与宿主一致，无浮点
//! 无平台差，bit-for-bit 可比成立的前提即裁定 5 的"不读墙上时钟、不睡眠、
//! 纯计算"。定长数组零堆，bare/rtos 档同吃（机制核无全局分配器假设）。
//!
//! 固件/宿主侧序列化各做（serde_json::json! 手工展开——机制核零 serde 依赖是
//! ⑧-b 依赖闭包门硬项）。

use super::{
    rr3_reflex_plan, rr3_reflex_rate_hz, rr3_reflex_saturated, rr3_travel_clamp, Rr3LowEdge,
    Rr3RateGate, Rr3ReflexCfg, Rr3SaturationDetector,
};

/// 套件版本（响应体 `v` 字段；向量/语义改动即 bump，防新旧错配误对拍）。
pub const RR3_PARITY_VERSION: u32 = 1;

/// 一轮全量输出（定长数组，no_std 兼容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3ParityOutputs {
    /// 限速门放行序列（[`RR3_RATE_NOW_MS`] × [`RR3_RATE_MIN_INTERVAL_MS`]）
    pub rate: [bool; 8],
    /// 低电边沿越阈序列（[`RR3_LOW_VOLTAGES`] × [`RR3_LOW_THRESHOLD_MV`]）
    pub low: [bool; 8],
    /// 饱和 episode 通告序列（[`RR3_SAT_WINDOWS`]，need 由用例一的 plan 派生
    /// ——与 rr3-act 反射环装配同构：先 plan 再 detector）
    pub sat: [bool; 6],
    /// 节拍方案三例：(window_ms, need, expect) × [`RR3_SAT_CFGS`]
    pub plan: [(u64, u32, u64); 3],
    /// 窗结算判定三例（[`RR3_WSAT_TICKS`]）
    pub wsat: [bool; 3],
    /// 速率折算三例（[`RR3_RHZ_CASES`]）
    pub rhz: [u64; 3],
    /// 限位钳位五例（含端点颠倒，[`RR3_CLAMP_CASES`]）
    pub clamp: [u16; 5],
}

// ----- 输入序列（每条注释即语义出处：本文件上方单元用例） -----
/// 限速门：首拍必放 / 窗内限 / 恰到窗放 / 窗从上次放行起算（50ms 档）。
pub const RR3_RATE_MIN_INTERVAL_MS: u64 = 50;
pub const RR3_RATE_NOW_MS: [u64; 8] = [1_000, 1_010, 1_049, 1_050, 1_060, 1_100, 1_101, 1_150];
/// 低电边沿：恰等阈值算越阈（≤）/ 段内不重报 / 严格大于才重新武装。
pub const RR3_LOW_THRESHOLD_MV: u16 = 3_300;
pub const RR3_LOW_VOLTAGES: [u16; 8] = [3_900, 3_300, 3_250, 3_200, 3_300, 3_301, 3_200, 3_200];
/// 饱和 episode：连续 need 窗才首报一次 / episode 内不重复 / 非饱和窗复位。
pub const RR3_SAT_WINDOWS: [bool; 6] = [true, true, true, false, true, true];
/// 节拍方案三例（window 粒度 250ms 上限 / need 向上取整 / expect 半拍线）。
pub const RR3_SAT_CFGS: [Rr3ReflexCfg; 3] = [
    Rr3ReflexCfg {
        loop_hz: 1000,
        saturate_notice_ms: 500,
    },
    Rr3ReflexCfg {
        loop_hz: 1000,
        saturate_notice_ms: 100,
    },
    Rr3ReflexCfg {
        loop_hz: 100,
        saturate_notice_ms: 500,
    },
];
/// 窗结算：恰半拍不算饱和 / 低于半拍即饱和 / 0 tick 必饱和。
pub const RR3_WSAT_TICKS: [(u64, u64); 3] = [(125, 250), (124, 250), (0, 250)];
/// 速率折算：常规 / 0 tick / window=0 防除零（畸形输入向"不动作"收敛）。
pub const RR3_RHZ_CASES: [(u64, u64); 3] = [(250, 250), (0, 250), (10, 0)];
/// 钳位：界内恒等 / 钳下界 / 钳上界 / 端点颠倒收敛最保守端 ×2。
pub const RR3_CLAMP_CASES: [(u16, u16, u16); 5] = [
    (90, 0, 180),
    (5, 45, 135),
    (200, 45, 135),
    (10, 135, 45),
    (200, 135, 45),
];

/// **契约期望腿**：手推自裁定语义（与上方单元用例同源），不是跑出来的。
/// runner 实跑 ≠ 此向量 = 期望推错或原语语义漂移，宿主先红（守门）。
pub const RR3_PARITY_EXPECTED: Rr3ParityOutputs = Rr3ParityOutputs {
    rate: [true, false, false, true, false, true, false, true],
    low: [false, true, false, false, false, false, true, false],
    sat: [false, true, false, false, false, true],
    plan: [(250, 2, 250), (100, 1, 100), (250, 2, 25)],
    wsat: [false, true, true],
    rhz: [1000, 0, 0],
    clamp: [90, 45, 135, 45, 135],
};

/// 真跑一轮（宿主与板上同一份代码）：各原语按输入序列过一遍，返回实际输出。
pub fn rr3_parity_run() -> Rr3ParityOutputs {
    let mut gate = Rr3RateGate::rr3_gate_new(RR3_RATE_MIN_INTERVAL_MS);
    let mut rate = [false; 8];
    for (i, now) in RR3_RATE_NOW_MS.iter().enumerate() {
        rate[i] = gate.rr3_gate_allow(*now);
    }
    let mut edge = Rr3LowEdge::rr3_low_edge_new(RR3_LOW_THRESHOLD_MV);
    let mut low = [false; 8];
    for (i, mv) in RR3_LOW_VOLTAGES.iter().enumerate() {
        low[i] = edge.rr3_low_edge_cross(*mv);
    }
    let (window_ms, need, _expect) = rr3_reflex_plan(&RR3_SAT_CFGS[0]);
    let _ = window_ms;
    let mut det = Rr3SaturationDetector::rr3_detector_new(need);
    let mut sat = [false; 6];
    for (i, s) in RR3_SAT_WINDOWS.iter().enumerate() {
        sat[i] = det.rr3_detector_feed(*s);
    }
    let mut plan = [(0u64, 0u32, 0u64); 3];
    for (i, cfg) in RR3_SAT_CFGS.iter().enumerate() {
        plan[i] = rr3_reflex_plan(cfg);
    }
    let mut wsat = [false; 3];
    for (i, (ticks, expect)) in RR3_WSAT_TICKS.iter().enumerate() {
        wsat[i] = rr3_reflex_saturated(*ticks, *expect);
    }
    let mut rhz = [0u64; 3];
    for (i, (ticks, window)) in RR3_RHZ_CASES.iter().enumerate() {
        rhz[i] = rr3_reflex_rate_hz(*ticks, *window);
    }
    let mut clamp = [0u16; 5];
    for (i, (angle, lo, hi)) in RR3_CLAMP_CASES.iter().enumerate() {
        clamp[i] = rr3_travel_clamp(*angle, *lo, *hi);
    }
    Rr3ParityOutputs {
        rate,
        low,
        sat,
        plan,
        wsat,
        rhz,
        clamp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 期望腿守门：runner 实跑必须逐位等于契约期望（宿主面上的第一道门，
    /// 板上对拍之前的预检——期望推错或原语语义漂移都在这里先红）。
    #[test]
    fn parity_expected() {
        assert_eq!(
            rr3_parity_run(),
            RR3_PARITY_EXPECTED,
            "实跑必须逐位等于契约期望（期望腿守门）"
        );
    }
}

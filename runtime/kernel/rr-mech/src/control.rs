// SPDX-License-Identifier: Apache-2.0
//! 控制原语与安全核的机制核切片（ADR-0018 裁定 5）。
//!
//! 宪法两句：
//! 1. **控制原语与安全核是不读墙上时钟、不睡眠、时钟与输入由外部注入的纯计算**——
//!    同一张控制图在 Linux 实时环与裸机定时器里跑，行为逐拍一致（执行局部性是机制，
//!    行为图是策略）；
//! 2. **安全核不可被策略改写，永远包住任何控制图**——限位钳位是最后一道（上游裁决
//!    被绕过时仍不越行程），低电边沿与饱和通告语义钉死在状态机内。
//!
//! 四件原语的真值自模块面迁入（模块侧 re-export 保既有路径）：`Rr3RateGate`（servo/
//! state 限速流）、`Rr3LowEdge`（battery/low 边沿）、饱和检测三件（反射环：
//! `Rr3ReflexCfg`/`rr3_reflex_plan`/`Rr3SaturationDetector`）+ 限位钳位
//! [`rr3_travel_clamp`]（rr3-act 两路落角前接线）。时钟一律 `u64` 毫秒注入；零策略载荷。

/// servo/state 限速门：状态变化必发布，但两次发布至少隔 `min_interval_ms`。
/// 被限掉的这一次**不缓存不补发**——下一次发布自然携带最新角度：流是摘要，
/// 不是逐拍镜像（命令面本就 <100Hz，限速只挡突发连发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3RateGate {
    min_interval_ms: u64,
    last_ms: Option<u64>,
}

impl Rr3RateGate {
    pub fn rr3_gate_new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_ms: None,
        }
    }

    /// `now_ms` 注入而非内部取时钟（裁定 5）。放行即记账（返回 true 的同时
    /// 刷新 last）。
    pub fn rr3_gate_allow(&mut self, now_ms: u64) -> bool {
        if let Some(t) = self.last_ms {
            if now_ms.saturating_sub(t) < self.min_interval_ms {
                return false;
            }
        }
        self.last_ms = Some(now_ms);
        true
    }
}

/// 低电边沿机：armed 时电压跌破阈值 → 报一次并解除武装；电压回到阈值**之上**
/// （严格大于，恰好等于阈值仍算低电段内）→ 重新武装。状态只有这一位。
/// 安全核语义：武装本身**不是**事件——[`Rr3LowEdge::rr3_low_edge_cross`]
/// 返回 true 的唯一含义是"发布 battery/low"；[`Rr3LowEdge::rr3_low_edge_recover`]
/// 返回 true 的唯一含义是"发布 battery/ok"（批N5 件二笔3，§17 运维留痕
/// "low_power 旗补解除路径"——低电段的恢复沿自此有显式读出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3LowEdge {
    low_voltage_mv: u16,
    armed: bool,
}

impl Rr3LowEdge {
    pub fn rr3_low_edge_new(low_voltage_mv: u16) -> Self {
        Self {
            low_voltage_mv,
            armed: true,
        }
    }

    /// 每拍采样喂一次电压。返回 true = 此刻应发布 battery/low（本次低电段的首拍）。
    pub fn rr3_low_edge_cross(&mut self, voltage_mv: u16) -> bool {
        if self.armed && voltage_mv <= self.low_voltage_mv {
            self.armed = false;
            return true;
        }
        if voltage_mv > self.low_voltage_mv {
            self.armed = true;
        }
        false
    }

    /// 恢复沿（批N5 件二笔3）：解除武装中且电压严格大于阈值 → 置回 armed，
    /// 返回 true = 此刻应发布 battery/ok（本次低电段的恢复首拍，段内不重发）。
    /// 恰等阈值仍是低电段内（与 [`Rr3LowEdge::rr3_low_edge_cross`] 的回阈口径同源）。
    ///
    /// **喂入次序契约：先 `rr3_low_edge_recover` 后 `rr3_low_edge_cross`、同一采样
    /// 值**——`rr3_low_edge_cross` 的再武装分支同样会置 `armed`，先喂它会把恢复沿
    /// 悄悄吞掉（本方法见 `!armed` 不成立而返回 false），battery/ok 就丢了。两个
    /// 写入点方向相反（一个武装→解除、一个解除→武装），语义各由本类型钉死，调用方
    /// 只能喂输入不能改语义（裁定 5）。
    pub fn rr3_low_edge_recover(&mut self, voltage_mv: u16) -> bool {
        if !self.armed && voltage_mv > self.low_voltage_mv {
            self.armed = true;
            return true;
        }
        false
    }

    /// 读出当前是否处于低电段（`armed` 的反面；回阈 + 迟滞语义与
    /// [`Rr3LowEdge::rr3_low_edge_cross`] 同源，本方法只加**读出面**不改判定——
    /// 写入点 = `rr3_low_edge_cross` 与 `rr3_low_edge_recover` 各管一个方向）。供
    /// 消费点（低电禁动闸门的 bare 本地兜底 / 观测）读状态，不新增第三个边沿判定
    /// 点（0.0.5 §20 ② ①）。
    pub fn rr3_low_edge_is_low(&self) -> bool {
        !self.armed
    }
}

/// 低电禁动闸门（安全核原语，0.0.5 批M MC-5；方案 §20 第 2 条裁定 A-5/P-8/L-8 三单合一；
/// 批N3 件三按全案 §6 复位语义④改形——复位保守默认）。
///
/// **两位状态，零判定载荷**：本型不读电压、不持阈值——判定来源由承载层注入，
/// 一个事实一个真值点：
/// - **host 档**：承载层消费 rrd 的 `rr3-runtime/system/power` 低电旗广播（触发源
///   唯一，件内不再判定电压），低电 → [`Rr3LowGate::rr3_low_gate_trip`]；
/// - **bare 档**：安全核段本地采样过 [`Rr3LowEdge`]（回阈 + 迟滞），越阈 → trip、
///   回阈 → [`Rr3LowGate::rr3_low_gate_release`]，并出 `RR3G` 守护行。
///
/// 复位语义④（§6）：**闸门复位后默认不开闸**——构造即闭锁且未武装，须先取到
/// 一次合法轨压样本（喂入侧裁定新鲜度）经 [`Rr3LowGate::rr3_low_gate_arm`] 武装，
/// 解禁才被受理；闭锁（trip）同时**撤销武装**——让旗升起的轨压事实已过时，再解禁
/// 须要闭锁后的新样本。"未武装不得解禁"是代码拒动，不是文档建议。
///
/// 解禁**不自动重放**被拒的令（拒因回显，由上层决定是否重发）：闸门只是状态位，
/// 不缓存不重放。妆面（led/face）不受辖——禁动它们只增加卡死面积。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3LowGate {
    blocked: bool,
    /// 合法轨压样本资格位（复位语义④）：false 时 release 一律拒
    armed: bool,
}

impl Rr3LowGate {
    /// 复位即闭锁且未武装（§6 复位语义④：默认不开闸）——"起手即开"由承载层
    /// 显式武装 + 解禁表达，不再是无声的缺省。
    pub fn rr3_low_gate_new() -> Self {
        Self {
            blocked: true,
            armed: false,
        }
    }

    /// 武装（喂入侧取到一次合法轨压样本后调用；样本新鲜度 `age_ms ≤ max_age_ms`
    /// 由喂入侧对账，机制只持资格位，零判定载荷）。
    pub fn rr3_low_gate_arm(&mut self) {
        self.armed = true;
    }

    /// 闭锁执行面。返回是否发生翻转（false→true 才是真边沿，供日志/计数去抖）。
    /// 多闭锁是安全向（重复广播不翻转）；闭锁同时撤销武装——再解禁须闭锁后的
    /// 新样本（复位语义④）。
    pub fn rr3_low_gate_trip(&mut self) -> bool {
        let flip = !self.blocked;
        self.blocked = true;
        self.armed = false;
        flip
    }

    /// 解禁执行面（回阈 + 迟滞解禁的落点）。返回是否发生翻转（true→false）。
    /// **未武装一律拒**（返回 false 保持闭锁）——没取到合法样本就没有"回阈"可言。
    pub fn rr3_low_gate_release(&mut self) -> bool {
        if !self.armed {
            return false;
        }
        let flip = self.blocked;
        self.blocked = false;
        flip
    }

    pub fn rr3_low_gate_armed(&self) -> bool {
        self.armed
    }

    pub fn rr3_low_gate_blocked(&self) -> bool {
        self.blocked
    }
}

/// 反射环 config `[rr3-act.reflex]` 的形状（机制核只认参数不认来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3ReflexCfg {
    pub loop_hz: u32,
    /// 连续饱和持续多久才发一次通告（episode 内不重复）
    pub saturate_notice_ms: u64,
}

/// 饱和判定的节拍方案（纯函数）：
/// 速率窗 250ms 粒度（低于 saturate_notice_ms，单拍抖动在窗内被平均掉；
/// notice 更小时压到与它同宽，保证"连续 need 窗"不越过 notice 承诺）；
/// 窗内实跑 tick 数低于半拍才算饱和（sleep 粒度的系统性超期不算）。
/// 返回 (window_ms, need_windows, expect_ticks_per_window)。
pub fn rr3_reflex_plan(cfg: &Rr3ReflexCfg) -> (u64, u32, u64) {
    let loop_hz = cfg.loop_hz.max(1) as u64;
    let window_ms = 250u64.min(cfg.saturate_notice_ms.max(1));
    let need = cfg
        .saturate_notice_ms
        .max(1)
        .div_ceil(window_ms)
        .min(u32::MAX as u64) as u32;
    let expect = (loop_hz * window_ms / 1000).max(1);
    (window_ms, need, expect)
}

/// 一窗的饱和判定（纯函数）：实跑 tick 数低于期望半拍即饱和。
/// 用 div_ceil 表达"低于半拍"：expect=1 时半拍为 0.5，0 tick 才算饱和；
/// 旧式 `ticks < expect/2` 在 expect=1 时退化成 `ticks < 0` 永不饱和。
pub fn rr3_reflex_saturated(ticks: u64, expect_ticks: u64) -> bool {
    ticks < expect_ticks.div_ceil(2)
}

/// 窗内实测速率折算（纯函数）：window_ms=0 视为无有效窗口，报 0——畸形输入
/// 往"不触发动作"方向收敛（安全核不得自毁，也不得虚报速率）。乘法饱和，
/// 极大 ticks 不因溢出回绕或 panic。
pub fn rr3_reflex_rate_hz(ticks: u64, window_ms: u64) -> u64 {
    if window_ms == 0 {
        return 0;
    }
    ticks.saturating_mul(1000) / window_ms
}

/// 饱和 episode 状态机（纯逻辑，无时钟依赖）：
/// 连续 need 个饱和窗 → 恰好翻出一次 true（episode 首次）；episode 内后续
/// 饱和窗不再重复；一个非饱和窗即清零复位，再饱和重新计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3SaturationDetector {
    need: u32,
    run: u32,
    fired: bool,
}

impl Rr3SaturationDetector {
    pub fn rr3_detector_new(need_windows: u32) -> Self {
        Self {
            need: need_windows.max(1),
            run: 0,
            fired: false,
        }
    }

    /// feed 一窗的饱和判定结果，返回"此刻是否要发通告"。
    pub fn rr3_detector_feed(&mut self, saturated: bool) -> bool {
        if !saturated {
            self.run = 0;
            self.fired = false;
            return false;
        }
        self.run = self.run.saturating_add(1);
        if !self.fired && self.run >= self.need {
            self.fired = true;
            return true;
        }
        false
    }
}

/// 限位钳位（安全核原语）：任何角度进执行器前钳进行程 `[travel_min, travel_max]`。
/// 即使上游裁决被绕过（裸机控制图直接算出角度），输出也不越行程——安全核
/// 永远包住控制图（裁定 5）。行程端点颠倒时仍收敛到有效区间（取两者较小值
/// 为下界），**饱和到最保守端点**，绝不 panic（安全核不得自毁）。
/// 域泛型：u16 用于 raw/旧面，i16 用于规范逻辑角（tilt 可负），语义同一。
pub fn rr3_travel_clamp<T: Ord + Copy>(angle_deg: T, travel_min: T, travel_max: T) -> T {
    let (lo, hi) = if travel_min <= travel_max {
        (travel_min, travel_max)
    } else {
        (travel_max, travel_min)
    };
    angle_deg.clamp(lo, hi)
}

#[cfg(test)]
mod tests;

pub mod parity;

// SPDX-License-Identifier: Apache-2.0
//! OTA 启动确认健康门状态机（0.0.8 R3-b）：纯逻辑、无平台依赖，板侧与夹具共用。
//!
//! 判据：periph-ready、服务/音频就绪、配置加载门、对话面 idle 全部满足并持续
//! `RR3_OTA_CONFIRM_STABLE_MS` 才确认；任一条件失效重置稳定窗；从首次 tick 起
//! `RR3_OTA_CONFIRM_TIMEOUT_MS` 未确认即超时放弃（不确认，由引导器回滚）。
//! factory 槽只报告不确认；非待确认槽幂等返回 AlreadyValid。

/// 稳定窗默认 10s。
pub const RR3_OTA_CONFIRM_STABLE_MS: u64 = 10_000;
/// 确认超时默认 30s。
pub const RR3_OTA_CONFIRM_TIMEOUT_MS: u64 = 30_000;

/// 板侧健康快照（由 ESP 固件按运行面采集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rr3OtaHealth {
    pub periph_ready: bool,
    pub services_ready: bool,
    pub audio_ready: bool,
    pub config_ok: bool,
    pub dialog_idle: bool,
    pub factory: bool,
    pub pending_verify: bool,
}

/// 确认门状态（状态面/面板展示用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3OtaGateState {
    Pending,
    Confirmed,
    Factory,
    TimedOut,
    AlreadyValid,
}

impl Rr3OtaGateState {
    /// 状态面中文词（待确认/已确认/已回滚）。
    pub fn rr3_word(self) -> &'static str {
        match self {
            Rr3OtaGateState::Pending => "待确认",
            Rr3OtaGateState::Confirmed | Rr3OtaGateState::AlreadyValid => "已确认",
            Rr3OtaGateState::Factory => "出厂槽(不确认)",
            Rr3OtaGateState::TimedOut => "未确认(待回滚)",
        }
    }

    /// 稳定枚举名（日志/JSON 机读）。
    pub fn rr3_name(self) -> &'static str {
        match self {
            Rr3OtaGateState::Pending => "pending",
            Rr3OtaGateState::Confirmed => "confirmed",
            Rr3OtaGateState::Factory => "factory",
            Rr3OtaGateState::TimedOut => "timed_out",
            Rr3OtaGateState::AlreadyValid => "already_valid",
        }
    }
}

/// 单次 tick 的裁决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3OtaAction {
    Wait(&'static str),
    Confirm,
    FactoryReport,
    AlreadyValid,
    TimedOut(&'static str),
    Done,
}

/// 健康门状态机：调用方按固定周期喂 now_ms 与健康快照。
#[derive(Debug, Clone)]
pub struct Rr3OtaGate {
    start_ms: u64,
    stable_ms: u64,
    timeout_ms: u64,
    stable_since: Option<u64>,
    state: Rr3OtaGateState,
    reason: &'static str,
    done: bool,
}

fn rr3_health_reason(h: &Rr3OtaHealth) -> Result<(), &'static str> {
    if !h.periph_ready {
        return Err("periph-ready");
    }
    if !h.services_ready {
        return Err("services");
    }
    if !h.audio_ready {
        return Err("audio");
    }
    if !h.config_ok {
        return Err("config");
    }
    if !h.dialog_idle {
        return Err("dialog-idle");
    }
    Ok(())
}

impl Rr3OtaGate {
    /// 以默认 10s/30s 建门；首次调用时以 now_ms 为起点。
    pub fn rr3_new(start_ms: u64) -> Self {
        Self::rr3_with_windows(
            start_ms,
            RR3_OTA_CONFIRM_STABLE_MS,
            RR3_OTA_CONFIRM_TIMEOUT_MS,
        )
    }

    /// 自定义稳定窗/超时（测试夹具用）。
    pub fn rr3_with_windows(start_ms: u64, stable_ms: u64, timeout_ms: u64) -> Self {
        Self {
            start_ms,
            stable_ms,
            timeout_ms,
            stable_since: None,
            state: Rr3OtaGateState::Pending,
            reason: "pending",
            done: false,
        }
    }

    pub fn rr3_state(&self) -> Rr3OtaGateState {
        self.state
    }

    pub fn rr3_reason(&self) -> &'static str {
        self.reason
    }

    /// 喂一次健康快照；幂等（done 后恒回 Done，不再改状态）。
    pub fn rr3_tick(&mut self, now_ms: u64, h: &Rr3OtaHealth) -> Rr3OtaAction {
        if self.done {
            return Rr3OtaAction::Done;
        }
        if h.factory {
            self.state = Rr3OtaGateState::Factory;
            self.reason = "factory-slot";
            self.done = true;
            return Rr3OtaAction::FactoryReport;
        }
        if !h.pending_verify {
            self.state = Rr3OtaGateState::AlreadyValid;
            self.reason = "already-valid";
            self.done = true;
            return Rr3OtaAction::AlreadyValid;
        }
        let bad = rr3_health_reason(h).err();
        if let Some(r) = bad {
            return self.rr3_fail_or_wait(now_ms, r);
        }
        let since = *self.stable_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= self.stable_ms {
            self.state = Rr3OtaGateState::Confirmed;
            self.reason = "stable";
            self.done = true;
            return Rr3OtaAction::Confirm;
        }
        self.reason = "stabilizing";
        Rr3OtaAction::Wait("stabilizing")
    }

    fn rr3_fail_or_wait(&mut self, now_ms: u64, reason: &'static str) -> Rr3OtaAction {
        self.stable_since = None;
        self.reason = reason;
        if now_ms.saturating_sub(self.start_ms) >= self.timeout_ms {
            self.state = Rr3OtaGateState::TimedOut;
            self.done = true;
            return Rr3OtaAction::TimedOut(reason);
        }
        Rr3OtaAction::Wait(reason)
    }
}

#[cfg(test)]
mod tests;

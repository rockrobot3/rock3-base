// SPDX-License-Identifier: Apache-2.0
//! rr-dialog-runner 单测：脚本化端口、能力规划、取消 token 与黄金向量复放。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::vec::Vec;

use rr_cloud_proto::Rr3ErrKind;
use rr_dialog_mech::Rr3CancelReason;
use serde_json::Value;

use super::*;

mod golden;

pub(crate) fn rr3_kind(name: &str) -> Rr3ErrKind {
    match name {
        "timeout" | "network_timeout" => Rr3ErrKind::Timeout,
        "connect" => Rr3ErrKind::Connect,
        "network" => Rr3ErrKind::Network,
        "rate_limited" => Rr3ErrKind::RateLimited,
        "auth" => Rr3ErrKind::Auth,
        "client" => Rr3ErrKind::Client,
        "quota" => Rr3ErrKind::Quota,
        "server" => Rr3ErrKind::Server,
        "http_other" => Rr3ErrKind::HttpOther,
        "bad_json" => Rr3ErrKind::BadJson,
        "cancelled" => Rr3ErrKind::Cancelled,
        "unknown" => Rr3ErrKind::Unknown,
        other => panic!("未知错误种类 {other}"),
    }
}

pub(crate) fn rr3_reason(name: &str) -> Rr3CancelReason {
    match name {
        "user" => Rr3CancelReason::User,
        "deadline" => Rr3CancelReason::Deadline,
        "shutdown" => Rr3CancelReason::Shutdown,
        other => panic!("未知取消原因 {other}"),
    }
}

pub(crate) fn rr3_caps(v: &Value) -> Rr3TurnCaps {
    Rr3TurnCaps {
        asr: v["asr"].as_bool().unwrap_or(false),
        intent: v["intent"].as_bool().unwrap_or(false),
        llm: v["llm"].as_bool().unwrap_or(false),
        tts: v["tts"].as_bool().unwrap_or(false),
        playout: v["playout"].as_bool().unwrap_or(false),
        actions: v["actions"].as_bool().unwrap_or(false),
        verify: v["verify"].as_bool().unwrap_or(false),
        action_phase: match v["action_phase"].as_str().unwrap_or("intent") {
            "say" => Rr3ActionPhase::Say,
            _ => Rr3ActionPhase::Intent,
        },
        barge_in: match v["barge_in"].as_str().unwrap_or("none") {
            "echo_guard" => Rr3BargeMode::EchoGuard,
            "aec" => Rr3BargeMode::Aec,
            _ => Rr3BargeMode::None,
        },
    }
}

/// 脚本化端口：按向量脚本逐步推进时钟并回放结果，记录预算与事件。
pub(crate) struct Rr3ScriptPort {
    clock: Cell<u64>,
    script: BTreeMap<String, Vec<Value>>,
    pos: RefCell<BTreeMap<String, usize>>,
    pub(crate) budgets: RefCell<BTreeMap<String, Vec<u32>>>,
    pub(crate) events: RefCell<Vec<Rr3RunEvent>>,
}

impl Rr3ScriptPort {
    pub(crate) fn rr3_new(v: &Value) -> Self {
        let mut script = BTreeMap::new();
        if let Some(obj) = v["script"].as_object() {
            for (k, val) in obj {
                let list = val.as_array().cloned().unwrap_or_default();
                script.insert(k.clone(), list);
            }
        }
        Self {
            clock: Cell::new(0),
            script,
            pos: RefCell::new(BTreeMap::new()),
            budgets: RefCell::new(BTreeMap::new()),
            events: RefCell::new(Vec::new()),
        }
    }

    fn rr3_take(&self, key: &str) -> Value {
        let idx = {
            let mut pos = self.pos.borrow_mut();
            let e = pos.entry(key.to_string()).or_insert(0);
            let i = *e;
            *e += 1;
            i
        };
        let list = self
            .script
            .get(key)
            .unwrap_or_else(|| panic!("缺脚本 {key}"));
        list.get(idx)
            .unwrap_or_else(|| panic!("脚本 {key} 缺第 {idx} 步"))
            .clone()
    }

    fn rr3_call(
        &self,
        key: &str,
        budget: Option<u32>,
        cancel: &Rr3CancelToken,
    ) -> Result<Value, Rr3PortErr> {
        if let Some(b) = budget {
            self.budgets
                .borrow_mut()
                .entry(key.to_string())
                .or_default()
                .push(b);
        }
        let step = self.rr3_take(key);
        let ms = step["ms"].as_u64().unwrap_or(0);
        if let Some(name) = step["cancel"].as_str() {
            cancel.cancel(rr3_reason(name));
            self.clock.set(self.clock.get() + ms);
            return Err(Rr3PortErr::new(Rr3ErrKind::Cancelled));
        }
        if let Some(b) = budget {
            if ms > u64::from(b) {
                self.clock.set(self.clock.get() + u64::from(b));
                return Err(Rr3PortErr::new(Rr3ErrKind::Timeout));
            }
        }
        self.clock.set(self.clock.get() + ms);
        if let Some(kind) = step["err"].as_str() {
            return Err(Rr3PortErr::new(rr3_kind(kind)));
        }
        Ok(step)
    }
}

impl Rr3TurnPorts for Rr3ScriptPort {
    fn clock_ms(&self) -> u64 {
        self.clock.get()
    }

    fn asr(
        &mut self,
        _pcm: &[u8],
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<String, Rr3PortErr> {
        let v = self.rr3_call("asr", Some(budget_ms), cancel)?;
        Ok(v["ok"].as_str().unwrap_or_default().to_string())
    }

    fn intent(
        &mut self,
        _text: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3ActSet, Rr3PortErr> {
        let v = self.rr3_call("intent", Some(budget_ms), cancel)?;
        let mut set = Rr3ActSet::empty();
        if let Some(arr) = v["acts"].as_array() {
            for a in arr {
                let id = a["id"].as_u64().unwrap_or(0) as u16;
                let arg = a["arg"].as_i64().unwrap_or(0) as i32;
                let _ = set.rr3_push(Rr3Action { id, arg });
            }
        }
        Ok(set)
    }

    fn llm(
        &mut self,
        _text: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<String, Rr3PortErr> {
        let v = self.rr3_call("llm", Some(budget_ms), cancel)?;
        Ok(v["ok"].as_str().unwrap_or_default().to_string())
    }

    fn tts(
        &mut self,
        _unit: &str,
        budget_ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<u32, Rr3PortErr> {
        let v = self.rr3_call("tts", Some(budget_ms), cancel)?;
        Ok(v["ok"].as_u64().unwrap_or(0) as u32)
    }

    fn play(
        &mut self,
        _trace: u64,
        _unit: u32,
        _total: u32,
        _ms: u32,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3PlayAck, Rr3PortErr> {
        let v = self.rr3_call("play", None, cancel)?;
        Ok(match v["ack"].as_str().unwrap_or("played") {
            "played" => Rr3PlayAck::Played,
            "queued" => Rr3PlayAck::Queued,
            "stopped" => Rr3PlayAck::Stopped,
            "timeout" => Rr3PlayAck::Timeout,
            other => panic!("未知播报回执 {other}"),
        })
    }

    fn stop_playout(
        &mut self,
        _trace: u64,
        _seal: bool,
        _wait_ms: u32,
    ) -> Result<Rr3StopAck, Rr3PortErr> {
        let v = self.rr3_take("stop");
        self.clock
            .set(self.clock.get() + v["ms"].as_u64().unwrap_or(0));
        Ok(Rr3StopAck {
            stopped: v["ack"].as_str().unwrap_or("stopped") == "stopped",
            played_ms: v["played"].as_u64().unwrap_or(0) as u32,
        })
    }

    fn actions(&mut self, _acts: &[Rr3Action], cancel: &Rr3CancelToken) -> Result<(), Rr3PortErr> {
        let _ = self.rr3_call("actions", None, cancel)?;
        Ok(())
    }

    fn verify(
        &mut self,
        _req: &Rr3VerifyReq,
        cancel: &Rr3CancelToken,
    ) -> Result<Rr3VerifyAck, Rr3PortErr> {
        let _ = self.rr3_call("verify", None, cancel)?;
        Ok(Rr3VerifyAck::Verified)
    }

    fn emit(&mut self, ev: Rr3RunEvent) {
        self.events.borrow_mut().push(ev);
    }

    fn wait_ms(&mut self, ms: u32, _cancel: &Rr3CancelToken) -> Result<(), Rr3PortErr> {
        self.clock.set(self.clock.get() + u64::from(ms));
        Ok(())
    }
}

#[test]
fn contract_defaults_sync() {
    let caps = Rr3TurnCaps::full();
    assert_eq!(caps.action_phase, Rr3ActionPhase::Intent);
    assert_eq!(caps.barge_in, Rr3BargeMode::EchoGuard);
    assert_eq!(Rr3ActionPhase::rr3_from_name("say"), Rr3ActionPhase::Say);
    assert_eq!(
        Rr3BargeMode::rr3_from_name("echo_guard"),
        Rr3BargeMode::EchoGuard
    );
    assert_eq!(RR3_BACKOFF_MS, 200);
    let contract = include_str!("../../../../../rock3-contracts/capability/chain-contract.toml");
    assert!(contract.contains("action_phase = \"intent\""));
    assert!(contract.contains("barge_in_default = \"echo_guard\""));
    assert!(contract.contains("retry_backoff_ms = 200"));
}

#[test]
fn caps_plan_missing() {
    let mut caps = Rr3TurnCaps::full();
    caps.tts = false;
    let plan = Rr3StagePlan::rr3_from(&caps);
    assert_eq!(plan.tts, Rr3Plan::Skipped);
    assert_eq!(plan.play, Rr3Plan::Skipped);
    assert_eq!(plan.asr, Rr3Plan::Run);
    caps.llm = false;
    assert_eq!(Rr3StagePlan::rr3_from(&caps).llm, Rr3Plan::Unsupported);
    let none = Rr3TurnCaps {
        asr: false,
        intent: false,
        llm: false,
        tts: false,
        playout: false,
        actions: false,
        verify: false,
        action_phase: Rr3ActionPhase::Intent,
        barge_in: Rr3BargeMode::None,
    };
    let plan = Rr3StagePlan::rr3_from(&none);
    assert_eq!(plan.asr, Rr3Plan::Skipped);
    assert_eq!(plan.llm, Rr3Plan::Unsupported);
    assert_eq!(plan.act, Rr3Plan::Skipped);
    assert_eq!(plan.verify, Rr3Plan::Skipped);
}

#[test]
fn cancel_token_wins() {
    let token = Rr3CancelToken::new(1000, 500);
    assert_eq!(token.poll(1200), None);
    assert_eq!(token.remain_ms(1200), 300);
    assert!(token.cancel(Rr3CancelReason::User));
    assert!(!token.cancel(Rr3CancelReason::Shutdown));
    assert_eq!(token.poll(1200), Some(Rr3CancelReason::User));
    assert_eq!(token.poll(9999), Some(Rr3CancelReason::User));
    let token = Rr3CancelToken::new(1000, 500);
    assert_eq!(token.poll(1500), Some(Rr3CancelReason::Deadline));
    assert_eq!(token.reason(), Some(Rr3CancelReason::Deadline));
    let token = Rr3CancelToken::new(1000, 500);
    token.set_deadline(5000);
    assert_eq!(token.poll(3000), None);
    assert_eq!(token.poll(5000), Some(Rr3CancelReason::Deadline));
}

mod edge;

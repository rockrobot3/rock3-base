// SPDX-License-Identifier: Apache-2.0
//! 云调用策略契约测试（S39-1）：重试/退避/超时/坏 JSON/取消/幂等正文。

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec;
use core::cell::Cell;

use super::*;

struct MockT {
    script: VecDeque<Result<Rr3CloudResp, Rr3TransportErr>>,
    seen: Vec<(u8, Vec<u8>, u32)>,
    trip: Option<Rc<Cell<bool>>>,
}

impl MockT {
    fn new(script: Vec<Result<Rr3CloudResp, Rr3TransportErr>>) -> Self {
        Self {
            script: script.into_iter().collect(),
            seen: Vec::new(),
            trip: None,
        }
    }
}

impl Rr3Transport for MockT {
    fn rr3_send(&mut self, req: &Rr3CloudReq) -> Result<Rr3CloudResp, Rr3TransportErr> {
        self.seen
            .push((req.attempt, req.body.clone(), req.timeout_ms));
        if let Some(c) = &self.trip {
            c.set(true);
        }
        self.script
            .pop_front()
            .unwrap_or(Err(Rr3TransportErr::Network("脚本耗尽".to_string())))
    }
}

struct MockS {
    slept: Vec<u32>,
    trip: Option<Rc<Cell<bool>>>,
}

impl MockS {
    fn new() -> Self {
        Self {
            slept: Vec::new(),
            trip: None,
        }
    }
}

impl Rr3Sleeper for MockS {
    fn rr3_sleep(&mut self, ms: u32) {
        self.slept.push(ms);
        if let Some(c) = &self.trip {
            c.set(true);
        }
    }
}

struct MockC {
    flag: Rc<Cell<bool>>,
}

impl MockC {
    fn new() -> Self {
        Self {
            flag: Rc::new(Cell::new(false)),
        }
    }
}

impl Rr3Cancel for MockC {
    fn rr3_cancelled(&self) -> bool {
        self.flag.get()
    }
}

fn ok(status: i32, body: &str) -> Result<Rr3CloudResp, Rr3TransportErr> {
    Ok(Rr3CloudResp {
        status,
        body: body.as_bytes().to_vec(),
    })
}

#[test]
fn policy_default_cap() {
    let p = Rr3CloudPolicy::rr3_policy_default();
    assert_eq!(p.max_attempts, 3);
    assert_eq!(rr3_backoff_ms(&p, 1), 200);
    assert_eq!(rr3_backoff_ms(&p, 2), 400);
    assert_eq!(rr3_backoff_ms(&p, 3), 800);
    let mut capped = p;
    capped.max_backoff_ms = 500;
    assert_eq!(rr3_backoff_ms(&capped, 3), 500);
    assert_eq!(Rr3CloudPolicy::rr3_policy_new(0, 1234).max_attempts, 1);
    assert_eq!(Rr3CloudPolicy::rr3_policy_new(0, 1234).timeout_ms, 1234);
}

#[test]
fn retry_5xx_same_body() {
    let mut t = MockT::new(vec![ok(503, ""), ok(200, r#"{"ok":true}"#)]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_new(3, 900);
    let r = rr3_cloud_call(&mut t, &p, "对话接口", b"{\"m\":1}", &c, &mut s).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(t.seen.len(), 2);
    assert_eq!(t.seen[0].0, 1);
    assert_eq!(t.seen[1].0, 2);
    assert_eq!(t.seen[0].1, t.seen[1].1);
    assert_eq!(t.seen[0].2, 900);
    assert_eq!(t.seen[1].2, 900, "小超时重试不得被下限放大");
    assert_eq!(s.slept.iter().sum::<u32>(), 200, "退避总量守恒（分片睡）");
    assert_eq!(rr3_resp_json(&r).unwrap()["ok"], true);
}

#[test]
fn retry_timeout_shrinks_with_floor() {
    assert_eq!(rr3_retry_timeout_ms(8000, 1), 8000);
    assert_eq!(rr3_retry_timeout_ms(8000, 2), 4000);
    assert_eq!(rr3_retry_timeout_ms(8000, 9), 4000);
    assert_eq!(rr3_retry_timeout_ms(3000, 2), 2000);
    assert_eq!(rr3_retry_timeout_ms(900, 2), 900);
    let mut t = MockT::new(vec![ok(503, ""), ok(503, ""), ok(200, "{}")]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_new(3, 8000);
    let _ = rr3_cloud_call(&mut t, &p, "识别接口", b"x", &c, &mut s).unwrap();
    let got: Vec<u32> = t.seen.iter().map(|x| x.2).collect();
    assert_eq!(got, vec![8000, 4000, 4000], "重试超时按尝试档递减");
}

#[test]
fn rate_limit_backoff() {
    let mut t = MockT::new(vec![ok(429, ""), ok(429, ""), ok(429, "")]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_default();
    let e = rr3_cloud_call(&mut t, &p, "识别接口", b"x", &c, &mut s).unwrap_err();
    assert_eq!(
        e,
        Rr3CloudErr::Http {
            status: 429,
            class: Rr3HttpClass::RateLimited
        }
    );
    assert_eq!(t.seen.len(), 3);
    assert_eq!(s.slept.iter().sum::<u32>(), 600, "两次退避总量 200+400");
    assert!(rr3_err_text(&e).contains("429"));
    assert!(rr3_err_text(&e).contains("限流"));
}

#[test]
fn auth_fail_no_retry() {
    let mut t = MockT::new(vec![ok(401, ""), ok(200, "")]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_default();
    let e = rr3_cloud_call(&mut t, &p, "合成接口", b"x", &c, &mut s).unwrap_err();
    assert!(matches!(
        e,
        Rr3CloudErr::Http {
            class: Rr3HttpClass::Auth,
            ..
        }
    ));
    assert_eq!(t.seen.len(), 1);
    assert!(s.slept.is_empty());
    assert!(rr3_err_text(&e).contains("鉴权失败"));
}

#[test]
fn timeout_net_retry() {
    let mut t = MockT::new(vec![
        Err(Rr3TransportErr::Timeout),
        Err(Rr3TransportErr::Network("reset".to_string())),
        ok(200, "{}"),
    ]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_default();
    let r = rr3_cloud_call(&mut t, &p, "对话接口", b"x", &c, &mut s).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(s.slept.iter().sum::<u32>(), 600, "两次退避总量 200+400");
    assert!(rr3_err_text(&Rr3CloudErr::Timeout).contains("超时"));
    assert!(rr3_err_retryable(&Rr3CloudErr::Transport("e".to_string())));
}

#[test]
fn bad_json_nonretry() {
    let r = Rr3CloudResp {
        status: 200,
        body: b"not json".to_vec(),
    };
    let e = rr3_resp_json(&r).unwrap_err();
    assert!(matches!(e, Rr3CloudErr::BadJson(_)));
    assert!(!rr3_err_retryable(&e));
    assert!(rr3_err_text(&e).contains("非 JSON"));
}

#[test]
fn cancel_start_retry() {
    let mut t = MockT::new(vec![ok(200, "{}")]);
    let mut s = MockS::new();
    let c = MockC::new();
    c.flag.set(true);
    let p = Rr3CloudPolicy::rr3_policy_default();
    let e = rr3_cloud_call(&mut t, &p, "对话接口", b"x", &c, &mut s).unwrap_err();
    assert_eq!(e, Rr3CloudErr::Cancelled);
    assert!(t.seen.is_empty());

    let mut t2 = MockT::new(vec![ok(503, ""), ok(200, "{}")]);
    let c2 = MockC::new();
    t2.trip = Some(c2.flag.clone());
    let e2 = rr3_cloud_call(&mut t2, &p, "对话接口", b"x", &c2, &mut s).unwrap_err();
    assert_eq!(e2, Rr3CloudErr::Cancelled);
    assert_eq!(t2.seen.len(), 1);
    assert!(s.slept.is_empty());
}

/// 退避期间取消：分片休眠片间查取消，急停不必等满长退避窗。
#[test]
fn cancel_mid_backoff() {
    let mut t = MockT::new(vec![ok(503, ""), ok(200, "{}")]);
    let mut s = MockS::new();
    let c = MockC::new();
    s.trip = Some(c.flag.clone());
    let p = Rr3CloudPolicy {
        base_backoff_ms: 4_000,
        max_backoff_ms: 5_000,
        ..Rr3CloudPolicy::rr3_policy_default()
    };
    let e = rr3_cloud_call(&mut t, &p, "对话接口", b"x", &c, &mut s).unwrap_err();
    assert_eq!(e, Rr3CloudErr::Cancelled);
    assert_eq!(t.seen.len(), 1, "取消后不得再发起下一尝试");
    let total: u32 = s.slept.iter().sum();
    assert!(
        total <= RR3_SLEEP_STEP_MS,
        "退避首片后即响应取消，不等满 4000ms: slept={total}"
    );
}

#[test]
fn never_cancel_impl() {
    assert!(!Rr3NeverCancel.rr3_cancelled());
    Rr3NoSleep.rr3_sleep(10);
    assert!(rr3_err_retryable(&Rr3CloudErr::Http {
        status: 503,
        class: Rr3HttpClass::Server
    }));
    assert!(!rr3_err_retryable(&Rr3CloudErr::Http {
        status: 400,
        class: Rr3HttpClass::Client
    }));
}

#[test]
fn quota_402_text() {
    let e = Rr3CloudErr::Http {
        status: 402,
        class: Rr3HttpClass::Client,
    };
    assert_eq!(rr3_kind_of_cloud(&e), Rr3ErrKind::Quota);
    assert!(!rr3_err_retryable(&e), "额度不足不重试");
    let text = rr3_err_text(&e);
    assert!(text.contains("额度不足"), "402 须点额度而非参数: {text}");
    assert!(!text.contains("检查参数"), "402 不得误导查参数: {text}");
}

#[test]
fn policy_asr_contract_delays() {
    let p = rr3_policy_asr();
    assert_eq!(p.max_attempts, 3);
    assert_eq!(rr3_backoff_ms(&p, 1), 500);
    assert_eq!(rr3_backoff_ms(&p, 2), 1_500);
    let h = rr3_policy_host();
    assert_eq!(h.max_attempts, 2);
    assert_eq!(rr3_backoff_ms(&h, 1), 500);
    assert_eq!(rr3_backoff_ms(&h, 2), 500);
}

#[test]
fn fatal_is_nonretry_and_shared_fail() {
    let mut t = MockT::new(vec![
        Err(Rr3TransportErr::Fatal("PCM 源长度不符".to_string())),
        ok(200, "{}"),
    ]);
    let mut s = MockS::new();
    let c = MockC::new();
    let p = Rr3CloudPolicy::rr3_policy_default();
    let e = rr3_cloud_call(&mut t, &p, "识别接口", b"x", &c, &mut s).unwrap_err();
    assert!(matches!(e, Rr3CloudErr::Fatal(_)));
    assert!(!rr3_err_retryable(&e));
    assert_eq!(t.seen.len(), 1, "Fatal 不得重试");
    let http = Rr3CloudErr::Http {
        status: 500,
        class: Rr3HttpClass::Server,
    };
    let f = rr3_cloud_fail("识别接口", "ASR", &http, 3);
    assert_eq!(f.kind, Rr3ErrKind::Server);
    assert_eq!(f.status, 500);
    assert_eq!(f.raw, "识别接口 HTTP 500（ASR 共尝试 3 次）");
}

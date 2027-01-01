// SPDX-License-Identifier: Apache-2.0
//! 云调用统一策略（S39-1）：超时/重试/退避/取消/错误分类与 `Transport` 契约。
//! host 与 ESP 只实现收发与休眠，策略与判据单点在此；零 IO、零平台依赖。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde_json::Value;

use crate::contract_gen::*;
use crate::error::{Rr3ErrKind, Rr3TransportError};

/// 默认最大尝试次数（首轮 + 2 次重试）。
pub const RR3_CLOUD_ATTEMPTS_DEFAULT: u8 = 3;
/// 默认单次请求超时（毫秒）。
pub const RR3_CLOUD_TIMEOUT_MS_DEFAULT: u32 = 15_000;
/// 默认退避基数（毫秒）。
pub const RR3_CLOUD_BACKOFF_MS_DEFAULT: u32 = 200;
/// 默认退避上限（毫秒）。
pub const RR3_CLOUD_BACKOFF_MAX_MS: u32 = 5_000;
/// 退避分片粒度（毫秒）：长退避窗按片睡，片间查取消，急停不必等满窗。
pub const RR3_SLEEP_STEP_MS: u32 = 50;

/// 单次尝试超时预算（N-21 双栈同口径）：首调全额，重试减半且介于契约下限
/// [`RR3_CONTRACT_RETRY_MIN_MS`] 与首调全额之间（小超时不得被下限放大）。
pub fn rr3_retry_timeout_ms(timeout_ms: u64, attempt: u8) -> u64 {
    if attempt <= 1 {
        return timeout_ms;
    }
    (timeout_ms / 2)
        .max(RR3_CONTRACT_RETRY_MIN_MS)
        .min(timeout_ms)
}

/// HTTP 失败分类（决定是否可重试与提示口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Rr3HttpClass {
    RateLimited,
    Auth,
    Client,
    Server,
    Other,
}

const RR3_CLASS_ROWS: [(Rr3HttpClass, &str, &str); 5] = [
    (Rr3HttpClass::RateLimited, "限流", "退避后重试"),
    (Rr3HttpClass::Auth, "鉴权失败", "检查密钥/令牌"),
    (Rr3HttpClass::Client, "请求被拒", "检查参数/模型名"),
    (Rr3HttpClass::Server, "服务端错误", "可重试"),
    (Rr3HttpClass::Other, "异常状态", "检查链路"),
];

/// 统一云调用错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3CloudErr {
    Cancelled,
    Timeout,
    Transport(String),
    Fatal(String),
    Http { status: i32, class: Rr3HttpClass },
    BadJson(String),
}

/// 调用策略（可被 host/ESP 配置注入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3CloudPolicy {
    pub max_attempts: u8,
    pub timeout_ms: u32,
    pub base_backoff_ms: u32,
    pub max_backoff_ms: u32,
    pub retry_ms: &'static [u32],
}

impl Rr3CloudPolicy {
    pub fn rr3_policy_default() -> Self {
        Self {
            max_attempts: RR3_CLOUD_ATTEMPTS_DEFAULT,
            timeout_ms: RR3_CLOUD_TIMEOUT_MS_DEFAULT,
            base_backoff_ms: RR3_CLOUD_BACKOFF_MS_DEFAULT,
            max_backoff_ms: RR3_CLOUD_BACKOFF_MAX_MS,
            retry_ms: &[],
        }
    }

    pub fn rr3_policy_new(max_attempts: u8, timeout_ms: u32) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            timeout_ms,
            ..Self::rr3_policy_default()
        }
    }
}

/// 请求（传输层只读；重试时正文逐字节不变，`attempt` 从 1 递增）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3CloudReq {
    pub interface: String,
    pub body: Vec<u8>,
    pub timeout_ms: u32,
    pub attempt: u8,
}

/// 传输层应答（只承载状态码与原始字节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3CloudResp {
    pub status: i32,
    pub body: Vec<u8>,
}

/// 传输层失败（仅传输事实，策略裁决归本模块）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3TransportErr {
    Timeout,
    Network(String),
    Fatal(String),
    Cancelled,
}

/// 传输层契约：host 与 ESP 各自实现，不做重试与分类。
pub trait Rr3Transport {
    fn rr3_send(&mut self, req: &Rr3CloudReq) -> Result<Rr3CloudResp, Rr3TransportErr>;
}

/// 休眠契约（测试注入假时钟，固件注入延时）。
pub trait Rr3Sleeper {
    fn rr3_sleep(&mut self, ms: u32);
}

/// 取消契约（轮次取消/急停经此传入）。
pub trait Rr3Cancel {
    fn rr3_cancelled(&self) -> bool;
}

/// 不睡眠（单测/禁退避场景）。
pub struct Rr3NoSleep;

impl Rr3Sleeper for Rr3NoSleep {
    fn rr3_sleep(&mut self, _ms: u32) {}
}

/// 永不取消。
pub struct Rr3NeverCancel;

impl Rr3Cancel for Rr3NeverCancel {
    fn rr3_cancelled(&self) -> bool {
        false
    }
}

/// 契约注入的 ASR 退避表（与 `RR3_CONTRACT_ASR_RETRY_MS` 同源，长度漂移编译期报错）。
const RR3_ASR_DELAYS: [u32; RR3_CONTRACT_ASR_RETRY_MS.len()] = [
    RR3_CONTRACT_ASR_RETRY_MS[0] as u32,
    RR3_CONTRACT_ASR_RETRY_MS[1] as u32,
];

/// 通用云调用策略（LLM/TTS 与 host 一致：契约尝试数 + 固定短歇）。
pub fn rr3_policy_host() -> Rr3CloudPolicy {
    Rr3CloudPolicy {
        max_attempts: RR3_CONTRACT_HOST_ATTEMPTS as u8,
        timeout_ms: RR3_CONTRACT_HTTP_TIMEOUT_MS as u32,
        base_backoff_ms: RR3_CONTRACT_RETRY_DELAY_MS as u32,
        max_backoff_ms: RR3_CONTRACT_RETRY_DELAY_MS as u32,
        retry_ms: &[],
    }
}

/// ASR 策略（双栈同源：契约尝试数 + 契约退避序列）。
pub fn rr3_policy_asr() -> Rr3CloudPolicy {
    Rr3CloudPolicy {
        max_attempts: RR3_CONTRACT_ASR_ATTEMPTS as u8,
        timeout_ms: RR3_CONTRACT_HTTP_TIMEOUT_MS as u32,
        base_backoff_ms: RR3_CONTRACT_RETRY_DELAY_MS as u32,
        max_backoff_ms: RR3_CONTRACT_RETRY_DELAY_MS as u32,
        retry_ms: &RR3_ASR_DELAYS,
    }
}

/// 第 `attempt` 次失败后的退避（契约表优先，否则指数退避，封顶 `max_backoff_ms`）。
pub fn rr3_backoff_ms(policy: &Rr3CloudPolicy, attempt: u8) -> u32 {
    let idx = usize::from(attempt.saturating_sub(1));
    if let Some(ms) = policy.retry_ms.get(idx) {
        return *ms;
    }
    let shift = u32::from(attempt.saturating_sub(1)).min(16);
    policy
        .base_backoff_ms
        .saturating_mul(1u32 << shift)
        .min(policy.max_backoff_ms)
}

fn rr3_auth_status(status: i32) -> bool {
    status == 401 || status == 403
}

fn rr3_http_class(status: i32) -> Rr3HttpClass {
    if status == 429 {
        return Rr3HttpClass::RateLimited;
    }
    if rr3_auth_status(status) {
        return Rr3HttpClass::Auth;
    }
    if (400..500).contains(&status) {
        return Rr3HttpClass::Client;
    }
    if (500..600).contains(&status) {
        return Rr3HttpClass::Server;
    }
    Rr3HttpClass::Other
}

/// 状态码裁决：2xx 通过，其余折带分类的 HTTP 错误。
pub fn rr3_classify_status(status: i32) -> Result<(), Rr3CloudErr> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    Err(Rr3CloudErr::Http {
        status,
        class: rr3_http_class(status),
    })
}

/// HTTP 状态码 → 结构化种类（`status <= 0` 为传输无响应）。
pub fn rr3_kind_of_status(status: i32) -> Rr3ErrKind {
    const KINDS: [Rr3ErrKind; 5] = [
        Rr3ErrKind::RateLimited,
        Rr3ErrKind::Auth,
        Rr3ErrKind::Client,
        Rr3ErrKind::Server,
        Rr3ErrKind::HttpOther,
    ];
    if status <= 0 {
        return Rr3ErrKind::Network;
    }
    if status == 402 {
        return Rr3ErrKind::Quota;
    }
    KINDS[rr3_http_class(status) as usize]
}

/// 可重试种类判据（唯一真值）：超时/连接/网络、429、5xx；鉴权与 4xx 不重试。
pub fn rr3_kind_retryable(kind: Rr3ErrKind) -> bool {
    matches!(
        kind,
        Rr3ErrKind::Timeout
            | Rr3ErrKind::Connect
            | Rr3ErrKind::Network
            | Rr3ErrKind::RateLimited
            | Rr3ErrKind::Server
            | Rr3ErrKind::HttpOther
    )
}

/// 策略错误 → 种类（机制错误码/日志分类用，不读文案）。
pub fn rr3_kind_of_cloud(e: &Rr3CloudErr) -> Rr3ErrKind {
    match e {
        Rr3CloudErr::Cancelled => Rr3ErrKind::Cancelled,
        Rr3CloudErr::Timeout => Rr3ErrKind::Timeout,
        Rr3CloudErr::Transport(_) => Rr3ErrKind::Network,
        Rr3CloudErr::Fatal(_) => Rr3ErrKind::Unknown,
        Rr3CloudErr::Http { status, .. } => rr3_kind_of_status(*status),
        Rr3CloudErr::BadJson(_) => Rr3ErrKind::BadJson,
    }
}

/// 策略错误 → 传输层结构化错误（对外返回面统一形状）。
pub fn rr3_err_of_cloud(e: &Rr3CloudErr) -> Rr3TransportError {
    let status = match e {
        Rr3CloudErr::Http { status, .. } => *status,
        _ => 0,
    };
    Rr3TransportError::rr3_new(rr3_kind_of_cloud(e), status, rr3_err_text(e))
}

/// 可重试判据（纯函数，kind 驱动）：文本仅入日志，不参与分类。
pub fn rr3_cloud_retryable(kind: Rr3ErrKind) -> bool {
    rr3_kind_retryable(kind)
}

/// 可重试判据（策略错误）：由种类派生，与 `rr3_cloud_retryable` 同源。
pub fn rr3_err_retryable(e: &Rr3CloudErr) -> bool {
    rr3_kind_retryable(rr3_kind_of_cloud(e))
}

fn rr3_class_row(c: Rr3HttpClass) -> (&'static str, &'static str) {
    RR3_CLASS_ROWS
        .iter()
        .find(|(k, _, _)| *k == c)
        .map(|(_, n, h)| (*n, *h))
        .unwrap_or(("未知", "检查链路"))
}

fn rr3_http_text(status: i32, class: Rr3HttpClass) -> String {
    if status == 402 {
        return "云 HTTP 402（额度不足：检查账户余额/配额）".to_string();
    }
    let (name, hint) = rr3_class_row(class);
    format!("云 HTTP {status}（{name}：{hint}）")
}

/// 统一错误文案（详细且可定位，不含密钥）。
pub fn rr3_err_text(e: &Rr3CloudErr) -> String {
    match e {
        Rr3CloudErr::Cancelled => "云请求已取消".to_string(),
        Rr3CloudErr::Timeout => "云请求超时".to_string(),
        Rr3CloudErr::Transport(m) => format!("云传输失败: {m}"),
        Rr3CloudErr::Fatal(m) => m.clone(),
        Rr3CloudErr::BadJson(m) => format!("云应答非 JSON: {m}"),
        Rr3CloudErr::Http { status, class } => rr3_http_text(*status, *class),
    }
}

/// 2xx 应答体解析为 JSON（坏 JSON 折不可重试的 `BadJson`）。
pub fn rr3_resp_json(resp: &Rr3CloudResp) -> Result<Value, Rr3CloudErr> {
    serde_json::from_slice(&resp.body).map_err(|e| Rr3CloudErr::BadJson(format!("{e}")))
}

fn rr3_send_err(e: Rr3TransportErr) -> Rr3CloudErr {
    match e {
        Rr3TransportErr::Timeout => Rr3CloudErr::Timeout,
        Rr3TransportErr::Network(m) => Rr3CloudErr::Transport(m),
        Rr3TransportErr::Fatal(m) => Rr3CloudErr::Fatal(m),
        Rr3TransportErr::Cancelled => Rr3CloudErr::Cancelled,
    }
}

fn rr3_attempt(
    transport: &mut dyn Rr3Transport,
    policy: &Rr3CloudPolicy,
    interface: &str,
    body: &[u8],
    attempt: u8,
) -> Result<Rr3CloudResp, Rr3CloudErr> {
    let req = Rr3CloudReq {
        interface: interface.to_string(),
        body: body.to_vec(),
        timeout_ms: rr3_retry_timeout_ms(u64::from(policy.timeout_ms), attempt) as u32,
        attempt,
    };
    let resp = transport.rr3_send(&req).map_err(rr3_send_err)?;
    rr3_classify_status(resp.status)?;
    Ok(resp)
}

fn rr3_wait_retry(
    policy: &Rr3CloudPolicy,
    attempt: u8,
    attempts: u8,
    cancel: &dyn Rr3Cancel,
    sleeper: &mut dyn Rr3Sleeper,
) -> Result<(), Rr3CloudErr> {
    if attempt >= attempts {
        return Ok(());
    }
    let mut left = rr3_backoff_ms(policy, attempt);
    while left > 0 {
        if cancel.rr3_cancelled() {
            return Err(Rr3CloudErr::Cancelled);
        }
        let step = left.min(RR3_SLEEP_STEP_MS);
        sleeper.rr3_sleep(step);
        left -= step;
    }
    Ok(())
}

/// 统一调用循环：每次尝试前查取消，失败按可重试判据退避，耗尽回最后一次错误。
pub fn rr3_cloud_call(
    transport: &mut dyn Rr3Transport,
    policy: &Rr3CloudPolicy,
    interface: &str,
    body: &[u8],
    cancel: &dyn Rr3Cancel,
    sleeper: &mut dyn Rr3Sleeper,
) -> Result<Rr3CloudResp, Rr3CloudErr> {
    let attempts = policy.max_attempts.max(1);
    let mut last = Rr3CloudErr::Transport("未发起请求".to_string());
    for attempt in 1..=attempts {
        if cancel.rr3_cancelled() {
            return Err(Rr3CloudErr::Cancelled);
        }
        let err = match rr3_attempt(transport, policy, interface, body, attempt) {
            Ok(r) => return Ok(r),
            Err(e) => e,
        };
        if !rr3_err_retryable(&err) {
            return Err(err);
        }
        last = err;
        rr3_wait_retry(policy, attempt, attempts, cancel, sleeper)?;
    }
    Err(last)
}

mod fail;
pub use fail::*;

#[cfg(test)]
mod tests;

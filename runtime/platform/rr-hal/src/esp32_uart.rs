// SPDX-License-Identifier: Apache-2.0
//! ESP32 外设桥后端：舵机/显示两能力面的 UART 能力帧承载（板上外设不进城）。
//!
//! 帧面仍走 JSON-RPC（`method=rr3.call`，主题在 `params.topic`），复用在册 `rr3-act/
//! servo/command` 与 `rr3-interact/face/expression`，payload 与模块应答体同源——三面零改动。
//!
//! 连接模型是长连接：`open_with_baud` 经 rr-ipc 排他开口（flock），第二个 opener 当场拒
//! （fail-closed）。open 自带 TCIFLUSH；macOS CP2102 的 DTR/RTS 翻转会复位板子，open 后须
//! 等 [`RR3_OPEN_SETTLE_MS`] 再发首帧。读侧带应答窗口 [`RR3_REPLY_WAIT_DS`]，耗尽回
//! Closed——缺省阻塞读会让 HAL/面板线程永久挂死；写侧同带预算 [`RR3_WRITE_WAIT_MS`]，
//! 发送队列满时写线程同样能醒（批652）。
//!
//! 帧头位形：下行 `src=1`/`dst=2`（[`RR3_PERIPH_TASK`]）；应答 `src=2/dst=1`、`trace_id`
//! 原样回带。位形/主题/信封真值单点在 `rr-periph-proto`。慢速事件级：set_angle/draw 一次
//! round-trip ~26ms（115200/300B），远低于 100Hz 事务上限。

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::{Rr3Display, Rr3FaceFrame, Rr3HalError, Rr3PwmServo};
use rr_ipc::{
    rr3_body_split, Rr3Frame, Rr3FrameBuf, Rr3PayloadType, Rr3TransportConn, Rr3UartConn,
    RR3_METHOD_SET_BINDINGS,
};
use serde_json::{json, Value};

// 协议共享面（ADR-0024）：task 位形/主题/magic/波特率缺省/env 名/请求组帧/应答
// 解析的真值单点在 rr-periph-proto（宿主与固件双向复用）；本模块 re-export 保
// 既有 `rr_hal::esp32_uart::*` 路径——调用方与测试零改动。
pub(crate) use rr_periph_proto::consts::RR3_TASK_HOST;
pub use rr_periph_proto::consts::{
    RR3_BRIDGE_BAUD, RR3_FACE_TOPIC, RR3_HAL_PERIPH_BAUD_ENV, RR3_HAL_PERIPH_UART_ENV,
    RR3_PERIPH_TASK, RR3_SERVO_TOPIC,
};
pub use rr_periph_proto::host_call::{rr3_bridge_call, rr3_bridge_req_body, rr3_bridge_req_frame};
pub use rr_periph_proto::response::rr3_bridge_decode;

/// open 后的启动窗口：DTR/RTS 翻转复位板子（E7），ESP32 上电到帧面就绪的
/// 等待（esp-idf 启动 + OLED init 的实测时长量级，1.2s 留裕量）。
const RR3_OPEN_SETTLE_MS: u64 = 1200;

/// 应答等待窗口（十分之一秒；50 = 5s）：板侧正常应答在毫秒级，最长延迟来源是
/// 控制面每轮先排空的音频分片（4×59ms @1.5M ≈ 236ms）与 outbox 回包，5s 留足
/// 一个量级。窗口耗尽即判"板侧无应答/链路断"，报废连接下次重开——**不许**让
/// 调用线程无限等（拔线/板死时 HAL 面与面板 RPC 会整条挂死）。
const RR3_REPLY_WAIT_DS: u8 = 50;

/// 写侧等待预算（毫秒；批652）：请求帧 ≤数百字节，115200 下 <50ms，1s 留一个
/// 量级以上余量。板死且内核发送队列满时，缺省阻塞写会把调用线程永久挂死——
/// 与应答窗口同一条"不许无限等"纪律，耗尽即报废连接下次重开。
const RR3_WRITE_WAIT_MS: u32 = 1000;

/// 连接级失败留痕周期（次；批801）：出帧节拍 250ms 的消费面下，坏板每拍失败
/// 一次，逐调用留痕会写穿 per-unit 日志——与音频流重连打点
/// （`esp32audio::core::rr3_recon_log_now`）同款"首见＋每 N 次"纪律。
const RR3_BRIDGE_LOG_EVERY: u64 = 64;

/// 留痕闸门（纯函数）：自上次成功起第 1 次必打，其后每
/// [`RR3_BRIDGE_LOG_EVERY`] 次一条（中间失败只计数）。
fn rr3_bridge_log_due(n: u64) -> bool {
    n == 1 || n % RR3_BRIDGE_LOG_EVERY == 0
}

/// ESP32 档舵机轴 env 键：`pan` / `tilt`（板上双轴云台 ↔ 宿主单轴 trait 的
/// 映射面，缺省 `pan`；板侧帧面另有 `axis` 参数可逐调用覆盖）。真值单点已上移
/// 契约层（rr-hal-api `RR3_PERIPH_AXIS_ENV`，批N3 件五——rrd 装配链同键选轴档案），
/// 本地 re-export 保既有路径。
pub use rr_hal_api::RR3_PERIPH_AXIS_ENV as RR3_HAL_PERIPH_AXIS_ENV;

mod bind;
mod bridge;
pub use crate::periph_env::rr3_periph_env;
use bind::*;
pub use bind::{rr3_axis_parse, rr3_baud_parse};
use bridge::Rr3BridgeConn;

/// 锁面：HAL trait 的 `&self` 读面（angle/frame）也要求触链路——Mutex 内部可
/// 变性同时覆盖读/写两面的连接重建。模块调用面单线程，无争用，锁只作形状。
fn lock<'a, T>(m: &'a Mutex<T>) -> std::sync::MutexGuard<'a, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// ---------------------------------------------------------------------------
// 舵机桥档：Rr3PwmServo 经 rr3-act/servo/command 帧
// ---------------------------------------------------------------------------

/// ESP32 舵机桥后端：`set_angle` 发 `{"angle_deg":N,"axis":axis}`（写），
/// `angle` 发 `{"axis":axis}`（无 angle_deg=回读——schema 的读形状）。
pub struct Rr3Esp32UartServo {
    conn: Mutex<Rr3BridgeConn>,
    axis: &'static str,
}

impl Rr3Esp32UartServo {
    /// 波特率显式档（批D②）：env [`RR3_HAL_PERIPH_BAUD_ENV`] 的解析结果经此处入 conn。
    pub fn rr3_esp32_servo_baud(path: PathBuf, axis: &'static str, baud: u32) -> Self {
        Self {
            conn: Mutex::new(Rr3BridgeConn::rr3_bridge_conn_new(path, baud)),
            axis,
        }
    }
}

impl Rr3PwmServo for Rr3Esp32UartServo {
    fn set_angle(&mut self, deg: i16) -> Result<(), Rr3HalError> {
        let mut conn = lock(&self.conn);
        let result = conn.rr3_call(
            RR3_SERVO_TOPIC,
            &json!({ "angle_deg": deg, "axis": self.axis }),
        )?;
        rr3_echo_check(&mut conn, &result, deg)?;
        conn.rr3_ok();
        Ok(())
    }

    fn angle(&self) -> Result<i16, Rr3HalError> {
        let mut conn = lock(&self.conn);
        let result = conn.rr3_call(RR3_SERVO_TOPIC, &json!({ "axis": self.axis }))?;
        let deg = rr3_angle_of(&mut conn, &result)?;
        conn.rr3_ok();
        Ok(deg)
    }

    fn stop(&mut self) -> Result<(), Rr3HalError> {
        let mut conn = lock(&self.conn);
        let result = conn.rr3_call(
            RR3_SERVO_TOPIC,
            &json!({ "axis": self.axis, "release": true }),
        )?;
        let released = result
            .get("released")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !released {
            return Err(Rr3HalError::Unsupported("外设桥未确认舵机释放"));
        }
        conn.rr3_ok();
        Ok(())
    }

    fn readback_observed(&self) -> bool {
        true
    }
}

/// 回显一致性：板侧生效角必须与设定角逐度一致（round-trip 判据的协议面）。
fn rr3_echo_check(conn: &mut Rr3BridgeConn, result: &Value, deg: i16) -> Result<(), Rr3HalError> {
    if result.get("angle_deg").and_then(Value::as_i64) != Some(i64::from(deg)) {
        conn.rr3_bad(format!(
            "舵机回显不一致（设 {deg}，回 {:?}）",
            result.get("angle_deg")
        ));
        return Err(Rr3HalError::Busy);
    }
    Ok(())
}

/// 回读角：缺键或越 i16 即经闸门点名回 Busy。
fn rr3_angle_of(conn: &mut Rr3BridgeConn, result: &Value) -> Result<i16, Rr3HalError> {
    result
        .get("angle_deg")
        .and_then(Value::as_i64)
        .and_then(|v| i16::try_from(v).ok())
        .ok_or_else(|| {
            conn.rr3_bad("舵机回读缺 angle_deg 或越 i16");
            Rr3HalError::Busy
        })
}

// ---------------------------------------------------------------------------
// 显示桥档：Rr3Display 经 rr3-interact/face/expression 帧（HAL 渲染变体）
// ---------------------------------------------------------------------------

/// ESP32 显示桥后端：`draw` 发 `{"frame":[8u8]}`（位图，板侧 8x8→64x64 放大
/// 渲染到 OLED 中央）；`frame` 返回本地缓存——探活语义见 impl 注记。
pub struct Rr3Esp32UartDisplay {
    conn: Mutex<Rr3BridgeConn>,
    last: Mutex<Rr3FaceFrame>,
    probed: Mutex<bool>,
}

impl Rr3Esp32UartDisplay {
    /// 波特率显式档（批D②）：env [`RR3_HAL_PERIPH_BAUD_ENV`] 的解析结果经此处入 conn。
    pub fn rr3_esp32_disp_baud(path: PathBuf, baud: u32) -> Self {
        Self {
            conn: Mutex::new(Rr3BridgeConn::rr3_bridge_conn_new(path, baud)),
            last: Mutex::new([0; 8]),
            probed: Mutex::new(false),
        }
    }
}

impl Rr3Display for Rr3Esp32UartDisplay {
    fn draw(&mut self, frame: &Rr3FaceFrame) -> Result<(), Rr3HalError> {
        let mut conn = lock(&self.conn);
        let result = conn.rr3_call(RR3_FACE_TOPIC, &json!({ "frame": frame }))?;
        rr3_applied_check(&mut conn, &result)?;
        *lock(&self.last) = *frame;
        // draw 成功 = 链路已证（四道应答门真 round-trip），frame() 不必再探活
        // ——探活帧是全黑位图，板侧当真渲染会擦掉屏上现帧（批C e2e 实证）。
        *lock(&self.probed) = true;
        conn.rr3_ok();
        Ok(())
    }

    /// 读回当前帧（HAL 契约：读回 == 上次 draw 的帧）。探活语义：链路未建立
    /// （从未 draw 过）时先发一条全黑帧 round-trip（rr3-interact 开机探活的真
    /// 验证——板不在位则 Busy 显式回错，探活 exit(1) 是预期语义，R11③ 口径），
    /// 之后恒返回缓存（节拍 250ms 的 draw 持续真发，链路活性由 draw 面兜底）。
    fn frame(&self) -> Result<Rr3FaceFrame, Rr3HalError> {
        self.rr3_probe()?;
        Ok(*lock(&self.last))
    }
}

/// 出帧应答门：缺 applied=true 即经闸门点名回 Busy。
fn rr3_applied_check(conn: &mut Rr3BridgeConn, result: &Value) -> Result<(), Rr3HalError> {
    if result.get("applied").and_then(Value::as_bool) != Some(true) {
        conn.rr3_bad("出帧应答缺 applied=true");
        return Err(Rr3HalError::Busy);
    }
    Ok(())
}

impl Rr3Esp32UartDisplay {
    /// 链路未证（从未 draw 过）时先发一条全黑探活帧；已证则直返。
    fn rr3_probe(&self) -> Result<(), Rr3HalError> {
        if *lock(&self.probed) {
            return Ok(());
        }
        let probe: Rr3FaceFrame = [0; 8];
        let mut conn = lock(&self.conn);
        let result = conn.rr3_call(RR3_FACE_TOPIC, &json!({ "frame": probe }))?;
        rr3_applied_check(&mut conn, &result)?;
        *lock(&self.probed) = true;
        conn.rr3_ok();
        Ok(())
    }
}

#[cfg(test)]
mod tests;

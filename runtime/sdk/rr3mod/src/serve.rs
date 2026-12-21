// SPDX-License-Identifier: Apache-2.0
//! serve 主循环骨架（0.0.8 方案 §2.5，ADR-0017 裁定 1 序列的后三段：poll_wait →
//! inbox 分发 → 传输性失败上抛）。poll_wait 作实参——五模块现值不同（rr3-act /
//! rr3-interact 250ms、rr3-connect / rr3-power 100ms、rr3-sense 等价 0），不进
//! 公共配置。逐步骤规格见 [`serve`] 行内注（实施照抄；现行五模块主循环的逐字
//! 语义）。

use std::time::{Duration, Instant};

use rr_core::RR3_METHOD_CALL;
use rr_ipc::{opcode, Rr3Frame, Rr3PayloadType};
use serde_json::{json, Value};

use crate::{BusHandle, Dispatcher};

/// 主循环骨架：死亡探针 → 分帧 → RPC/订阅分发 → 节拍。`Dispatcher` 只在主线程
/// 被 `&mut` 回调；传输性失败（应答写不出去 / `on_event` / `on_tick` 的 `Err`）
/// 经 `?` 上抛——"模块不装活着，死交给 supervisor 按 restart_policy=always 重启"
/// 语义随上抛路径单点化（装配段 main 收尾 ≤3 行：`eprintln!("rr3-<module> 退出:
/// {e}")` + `exit(1)`）。
pub fn serve(
    bus: BusHandle,
    dispatcher: &mut impl Dispatcher,
    poll_wait: Duration,
) -> Result<(), String> {
    loop {
        // 步骤 1：总线死亡探针——断开后 poll_wait 立即返回空 Vec，与"暂时没帧"
        // 不可区分，不探测就满转成僵尸。文案逐字保留（现行五模块同款）。
        if !bus.client.rr3_connected() {
            return Err("总线已断开（reader EOF）：交 supervisor 按 restart_policy 裁定".into());
        }
        // 步骤 2：分帧——单帧分派见 [`rr3_handle_frame`]。
        for frame in bus.client.rr3_poll_wait(poll_wait) {
            rr3_handle_frame(&bus, dispatcher, frame)?;
        }
        // 步骤 5：节拍——每圈一次（帧无关节拍）。
        dispatcher.on_tick(Instant::now(), &bus)?;
        // 步骤 6：回到 1。
    }
}

/// 运维计数键（随心跳上行，rrd 按 `rr3.ctl.counters` 聚合；键归属 rr3mod）：
/// 非 SEND 帧与坏载荷帧在主循环静默排空时的计数——对端异常时"模块没消息"
/// 必须有账可查，不与满箱丢帧（`inbox_backlog_drop`，rr-bus reader 侧）混算。
const RR3_COUNTER_FRAME_SKIP_OP: &str = "frame_skip_opcode";
const RR3_COUNTER_FRAME_SKIP_BODY: &str = "frame_skip_body";

/// 单帧分派（步骤 2–4）：非 SEND 或解不开只排空并计数（盲点补账，批974——
/// 此前零计数，对端持续发坏帧时主循环看似"没消息"而无账）；Request 走 RPC 面，
/// Event 走订阅面（topic 本地过滤是 Dispatcher 的职责），其余 payload 只排空。
fn rr3_handle_frame(
    bus: &BusHandle,
    dispatcher: &mut impl Dispatcher,
    frame: Rr3Frame,
) -> Result<(), String> {
    if frame.header.opcode != opcode::SEND {
        bus.client.rr3_counter_bump(RR3_COUNTER_FRAME_SKIP_OP, 1);
        return Ok(());
    }
    let Ok((ty, body)) = rr_bus_api::Rr3BusClient::rr3_frame_body(&frame) else {
        bus.client.rr3_counter_bump(RR3_COUNTER_FRAME_SKIP_BODY, 1);
        return Ok(());
    };
    if ty == Rr3PayloadType::Request {
        rr3_handle_rpc(bus, dispatcher, &frame, &body)
    } else if ty == Rr3PayloadType::Event {
        let topic = body.get("topic").and_then(Value::as_str).unwrap_or("");
        dispatcher.on_event(topic, &body, bus)
    } else {
        Ok(())
    }
}

/// RPC 面（步骤 3）：method == rr3.call → 剥 id / params.topic / params.args →
/// on_rpc；Err 折 `{"error": …}`；应答写不出去即传输性失败上抛。
fn rr3_handle_rpc(
    bus: &BusHandle,
    dispatcher: &mut impl Dispatcher,
    frame: &Rr3Frame,
    body: &Value,
) -> Result<(), String> {
    if body.get("method").and_then(Value::as_str) != Some(RR3_METHOD_CALL) {
        return Ok(());
    }
    let id = body.get("id").and_then(Value::as_u64).unwrap_or(0);
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    let topic = params.get("topic").and_then(Value::as_str).unwrap_or("");
    let args = params.get("args").cloned().unwrap_or(Value::Null);
    // trace_id=0（直连/广播）无回路，rr3_reply_call 必回 Err；此前该 Err 经 `?`
    // 上抛把整个模块退出。无回路请求在 on_rpc 前拒收并留日志，不崩溃。
    if frame.header.trace_id == 0 {
        eprintln!("rr3mod: 丢弃 trace_id=0 的 rr3.call（topic={topic:?} id={id}）：无回路无从应答");
        return Ok(());
    }
    let reply = dispatcher
        .on_rpc(topic, &args, bus)
        .unwrap_or_else(|e| json!({ "error": e }));
    bus.client.rr3_reply_call(frame.header.trace_id, id, reply)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{
        connect_client, rr3_wait_log, FakeMode, REQ_BAD_TOPIC, REQ_OK_TOPIC, RESP_ERROR_TEXT,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 记录型 Dispatcher（方案 §2.8-2 的 fake）：记回调序；`stop_after_ticks` 到点
    /// 由 on_tick 返 Err（测上抛路径）；`boom_event` 命中时 on_event 返 Err。
    ///
    /// **`stop_at: Some(..)` = "回调齐了才止步"模式**：预推帧由另一个线程写进 socket、
    /// 再由客户端读线程投递，`serve` 的 `poll_wait(0)` 在首拍可能一个帧都拿不到。若
    /// 终止条件仍按"第 N 拍"，夹具就隐含假设"帧已到达"，负载下随机早退（实测
    /// `serve_rpc_tick_order` 偶发 `rpcs=[]`）。故本模式下
    /// 止步条件改为"两 Event + 两 RPC 都已回调"，并用墙钟兜底（超时返**不同文案**，
    /// 让"夹具没等到帧"与"被测语义错"分得开）。
    struct RecordingDispatcher {
        events: Vec<String>,
        rpcs: Vec<(String, u64)>,
        ticks: AtomicU64,
        stop_after_ticks: u64,
        boom_event: &'static str,
        stop_at: Option<Instant>,
    }

    impl RecordingDispatcher {
        fn new(stop_after_ticks: u64, boom_event: &'static str) -> Self {
            Self {
                events: Vec::new(),
                rpcs: Vec::new(),
                ticks: AtomicU64::new(0),
                stop_after_ticks,
                boom_event,
                stop_at: None,
            }
        }

        /// 回调齐（2 Event + 2 RPC）即止步；3s 墙钟兜底。
        fn new_until_dispatched() -> Self {
            let mut d = Self::new(0, "");
            d.stop_at = Some(Instant::now() + Duration::from_secs(3));
            d
        }
    }

    impl Dispatcher for RecordingDispatcher {
        fn on_rpc(
            &mut self,
            topic: &str,
            _args: &Value,
            _bus: &BusHandle,
        ) -> Result<Value, String> {
            self.rpcs.push((topic.to_string(), self.rpcs.len() as u64));
            if topic == REQ_BAD_TOPIC {
                return Err(RESP_ERROR_TEXT.into());
            }
            Ok(json!({ "ok": topic }))
        }

        fn on_event(&mut self, topic: &str, _body: &Value, _bus: &BusHandle) -> Result<(), String> {
            self.events.push(topic.to_string());
            if topic == self.boom_event {
                return Err("事件处理失败".into());
            }
            Ok(())
        }

        fn on_tick(&mut self, _now: Instant, _bus: &BusHandle) -> Result<(), String> {
            let n = self.ticks.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(deadline) = self.stop_at {
                // 至少跑两圈再止步（本用例同时钉"on_tick 每圈一次"），且四个回调齐
                if n >= 2 && self.events.len() >= 2 && self.rpcs.len() >= 2 {
                    return Err("节拍止步".into());
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "夹具等帧超时（events={} rpcs={}，预推帧未到达）",
                        self.events.len(),
                        self.rpcs.len()
                    ));
                }
                return Ok(());
            }
            if self.stop_after_ticks > 0 && n >= self.stop_after_ticks {
                return Err("节拍止步".into());
            }
            Ok(())
        }
    }

    /// 方案 §2.8-2 主用例：回调序全钉——Request→on_rpc→reply 折返（Ok 与
    /// Err 折 {"error":…} 两形状）、Event→on_event、on_tick 每圈一次、
    /// on_tick 的 Err 上抛（serve 以该 Err 返回）。
    #[test]
    fn serve_rpc_tick_order() {
        let bus = connect_client("serve-order", FakeMode::Primed);
        let mut d = RecordingDispatcher::new_until_dispatched();
        // 5ms 不是"加大超时"：止步条件已改为"回调齐 + 至少两圈"，这里只是避免
        // poll_wait(0) 在等帧期间空转抢 CPU（并行测试下会拖慢同进程其他用例）
        let err = serve(bus.clone(), &mut d, Duration::from_millis(5)).unwrap_err();
        assert_eq!(
            err, "节拍止步",
            "on_tick 的 Err 应原样上抛（方案 §2.5 步骤 5）"
        );
        assert_eq!(
            d.events,
            vec!["rr3mod-t/echo".to_string(), "rr3mod-t/boom".to_string()],
            "Event 按 body.topic 进 on_event（本用例 boom 未标记，两条都进账）"
        );
        let topics: Vec<&str> = d.rpcs.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            topics,
            vec![REQ_OK_TOPIC, REQ_BAD_TOPIC],
            "两枚 rr3.call 按到帧序进 on_rpc"
        );
        assert!(d.ticks.load(Ordering::SeqCst) >= 2, "on_tick 每圈一次");
        // reply 折返两形状：Ok → result 原样；Err → {"error": …}（fake rrd 已记账：
        // 注册 req + 两枚 response）
        let log = rr3_wait_log("serve-order", 3);
        let ok_reply = log
            .iter()
            .find(|v| v["kind"] == "response" && v["id"] == 42)
            .expect("id=42 的应答应到 fake rrd");
        assert_eq!(
            ok_reply["result"],
            json!({ "ok": REQ_OK_TOPIC }),
            "on_rpc Ok → result 应答体"
        );
        let bad_reply = log
            .iter()
            .find(|v| v["kind"] == "response" && v["id"] == 43)
            .expect("id=43 的应答应到 fake rrd");
        assert_eq!(
            bad_reply["result"],
            json!({ "error": RESP_ERROR_TEXT }),
            "on_rpc Err 折 {{\"error\": …}}"
        );
    }

    /// 排空路计数（批974）：非 SEND 与坏 JSON 帧此前静默排空零账——负例夹具
    /// 预推两路各一帧，serve 止步后断言 `frame_skip_*` 各 1（对端异常时
    /// "模块没消息"有账可查，不与满箱丢帧混算）。
    #[test]
    fn serve_frame_skip_counters() {
        let bus = connect_client("serve-skip", FakeMode::SkipPrimed);
        let mut d = RecordingDispatcher::new(2, "");
        let err = serve(bus.clone(), &mut d, Duration::from_millis(5)).unwrap_err();
        assert_eq!(err, "节拍止步", "夹具止步语义不变");
        let snap = bus.client.rr3_counter_snap();
        assert_eq!(
            snap.get(RR3_COUNTER_FRAME_SKIP_OP),
            Some(&1),
            "非 SEND 帧排空须计数"
        );
        assert_eq!(
            snap.get(RR3_COUNTER_FRAME_SKIP_BODY),
            Some(&1),
            "坏载荷帧排空须计数"
        );
    }

    /// 方案 §2.8-2 补充：on_event 的 Err 上抛（传输性/设备级档）。预推帧序
    /// echo → boom：echo 正常进账后 boom 处置失败，serve 以该 Err 返回
    /// （后到两枚 rr3.call 不再处理——上抛即停圈）。
    #[test]
    fn serve_hand_error() {
        let bus = connect_client("serve-boom", FakeMode::Primed);
        let mut d = RecordingDispatcher::new(0, "rr3mod-t/boom");
        let err = serve(bus, &mut d, Duration::ZERO).unwrap_err();
        assert_eq!(err, "事件处理失败", "on_event 的 Err 应原样上抛");
        assert_eq!(
            d.events,
            vec!["rr3mod-t/echo".to_string(), "rr3mod-t/boom".to_string()]
        );
        assert!(d.rpcs.is_empty(), "上抛即停圈，boom 之后的帧不再分发");
    }

    /// 方案 §2.8-2 死亡探针：断开后 serve 返回，文案逐字（现行五模块同款）。
    #[test]
    fn serve_exact_text() {
        let bus = connect_client("serve-dead", FakeMode::DropAfterRegister);
        std::thread::sleep(Duration::from_millis(100)); // 放大 reader EOF 先于 serve 的窗口
        let mut d = RecordingDispatcher::new(0, "");
        let err = serve(bus, &mut d, Duration::ZERO).unwrap_err();
        assert_eq!(
            err, "总线已断开（reader EOF）：交 supervisor 按 restart_policy 裁定",
            "死亡探针文案逐字（方案 §2.5 步骤 1）"
        );
    }

    /// 记录型 Dispatcher（trace_id=0 用例）：首条 Event 到达后的下一拍止步。
    struct ZeroTraceDispatcher {
        events: usize,
        rpcs: usize,
    }

    impl Dispatcher for ZeroTraceDispatcher {
        fn on_rpc(
            &mut self,
            _topic: &str,
            _args: &Value,
            _bus: &BusHandle,
        ) -> Result<Value, String> {
            self.rpcs += 1;
            Ok(json!({ "ok": true }))
        }

        fn on_event(
            &mut self,
            _topic: &str,
            _body: &Value,
            _bus: &BusHandle,
        ) -> Result<(), String> {
            self.events += 1;
            Ok(())
        }

        fn on_tick(&mut self, _now: Instant, _bus: &BusHandle) -> Result<(), String> {
            if self.events >= 1 {
                return Err("节拍止步".into());
            }
            Ok(())
        }
    }

    /// trace_id=0 的 rr3.call 无回路：此前 on_rpc 后 rr3_reply_call 回 Err 经 `?`
    /// 退出模块；现在在 on_rpc 前拒收，主循环继续处理后续帧。
    #[test]
    fn serve_skip_zero_trace() {
        let bus = connect_client("serve-zero", FakeMode::ZeroTrace);
        let mut d = ZeroTraceDispatcher { events: 0, rpcs: 0 };
        let err = serve(bus, &mut d, Duration::from_millis(5)).unwrap_err();
        assert_eq!(err, "节拍止步", "无回路请求不得以应答错误退出进程");
        assert_eq!(d.rpcs, 0, "trace_id=0 须在 on_rpc 前拒收");
        assert_eq!(d.events, 1, "同连接后续帧须照常分发");
    }

    /// 方案 §2.8-4：BusHandle Clone 冒烟——Clone 后同连接语义（双句柄 publish
    /// 各自可用，fake rrd 记到两条 Event）。
    #[test]
    fn bus_clone_conn() {
        let bus = connect_client("serve-clone", FakeMode::Quiet);
        let bus2 = bus.clone();
        assert!(bus.connected() && bus2.connected(), "双句柄同连接同活");
        bus.publish("rr3mod-t/one", json!({ "n": 1 })).unwrap();
        bus2.publish("rr3mod-t/two", json!({ "n": 2 })).unwrap();
        bus.counter_bump("clone_smoke", 1);
        // 等到注册 req + 两条 Event 都进账（reader 异步，publish 返回≠对端读到）
        let log = rr3_wait_log("serve-clone", 3);
        let topics: Vec<&str> = log
            .iter()
            .filter(|v| v["kind"] == "event")
            .filter_map(|v| v["topic"].as_str())
            .collect();
        assert!(
            topics.contains(&"rr3mod-t/one") && topics.contains(&"rr3mod-t/two"),
            "双句柄 publish 各自可达 fake rrd: {topics:?}"
        );
    }

    /// 批N29 批4：wrap 构造口冒烟——裸 client（自建连接，无 bootstrap）经
    /// [`BusHandle::wrap`] 包进句柄后业务面可用（connected/publish 同活）。
    /// 面板线程宿主与单测夹具的同一构造路径。
    #[test]
    fn bus_wrap_smoke() {
        let client = crate::test_support::connect_raw("serve-wrap", FakeMode::Quiet);
        let bus = BusHandle::wrap(client);
        assert!(bus.connected(), "wrap 后句柄同连接同活");
        bus.publish("rr3mod-t/wrap", json!({ "n": 1 })).unwrap();
        let log = rr3_wait_log("serve-wrap", 2);
        let hit = log
            .iter()
            .any(|v| v["kind"] == "event" && v["topic"] == "rr3mod-t/wrap");
        assert!(hit, "wrap 句柄 publish 可达 fake rrd: {log:?}");
    }
}

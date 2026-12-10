// SPDX-License-Identifier: Apache-2.0
//! 业务发布面（自 `conn.rs` 抽出，批B12 件四）：上行 `Event` 的解析 → 三层归属门
//! → 排除发布者的广播 → 低电兜底。
//!
//! 判据原样搬移：归属检查仍在 `RrdRegistry::rr3_reg_pub_check` 单点，本面只负责
//! "拒的话怎么回、过的话怎么转"；三种归属拒法计数并回错误帧但不断连，体的形状
//! 错误回帧不断连且不计数（与 spec §6 的计数条款同口径）。
//!
//! 归属门之后还有一道**身份门**（`rr3_pub_forward` 内）：归属判的是"名字能不能发
//! 这个主题"，身份判的是"这条连接还是不是这个名字的在世实例"
//! （`rr3_reg_pub_gate`：task 未被换代、相位非 Failed）。心跳早已按 task 判活，
//! 发布面此前只认名字——被判死或已被新实例顶替的旧连接仍能把 Event 挂在自己那个
//! 已不在 `by_task` 里的 task 上进总线。身份门不通过时整帧丢弃（低电兜底也不
//! 参与）+ 节流留痕，不回帧：对端已不是这条名字的在世实例，回帧既无处可去，
//! 也可能把它的 reader 卡在写超时上。
//!
//! 低电兜底（0.0.2 方案 D6/Q4）挂在同一个转发点上：每一帧 Event 都从这里过，
//! 谁发、值多少都已知，省掉第二条订阅链。

use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use super::*;
use crate::registry::Rr3PublishDeny;

/// 低电兜底的触发主题（D3 append 的契约主题；owner=rr3-power，rrd 只订阅不发布）
const RR3_BATTERY_LOW_TOPIC: &str = "rr3-power/battery/low";
/// 低电兜底的解除主题（批N5 件二笔3 append 的契约主题；owner=rr3-power，
/// rrd 只订阅不发布）——两个沿一个对，置旗/清旗各听一个主题。
const RR3_BATTERY_OK_TOPIC: &str = "rr3-power/battery/ok";

/// 业务发布：三层归属检查在 Task 5 的关联函数里，这里只负责"拒的话怎么回、过的话怎么转"。
/// 三种**归属**拒法（冒充 / 越权前缀 / 未在册）都回错误帧并计数，但**不断连**——发布越权是数据面
/// 问题，不该带走控制面（与 `src_task` 伪造、payload 类型不支持同一口径：回帧 + `Rr3Flow::Keep`）。
/// 体的形状错误（非 JSON、缺/坏 `topic`）同理的是**回帧 + 不断连 + 不记崩溃**那一半：那是客户端的
/// 一次笔误，不是协议失步，按崩溃收尾会白记一次 `rr3_reg_death` 并可能触发重启。
/// 它**不计数**——`rr3_reg_note_denied` 只在上面那三种归属拒法上调用，口径与 spec §6 的计数条款
/// （只绑"被拒的越权发布"）一致；把形状错也算进 denied 会让这个数变成"客户端错误总数"。
///
/// 归属放行不等于放行到底：转发处还有身份门（`rr3_reg_pub_gate`），见本文件头注。
///
/// `sender_name` 取 `me.name`——它是**这条连接注册时**由 rrd 收下并分配的在册身份
/// （`Rr3Peer` 随握手成功才存在），不是从帧体或注册报文里现读的字。`registry.rs` 那句
/// "唯一防线建在调用侧"的前提到这里是成立的：帧上的 `src_task` 已在上面被强制等于
/// `me.task`，而 `me.name` 与 `me.task` 出自同一次 `rr3_reg_add`。
pub(super) fn rr3_publish(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    body: &[u8],
) -> Result<Rr3Flow, String> {
    let parsed = match rr3_pub_body(out, me, body) {
        Ok(v) => v,
        Err(flow) => return Ok(flow),
    };
    // topic 借用已解析体（每帧一条 Event，不复制字符串）；parsed 活到本函数尾
    let topic = match rr3_pub_topic(out, me, body, &parsed) {
        Ok(t) => t,
        Err(flow) => return Ok(flow),
    };
    if let Some(flow) = rr3_pub_gate(out, ctx, me, body, topic) {
        return Ok(flow);
    }
    Ok(rr3_pub_fan(ctx, me, body, topic, &parsed))
}

/// 放行后的两条消费面：广播转发 + 低电兜底面。
///
/// 转发是**条件动作**：归属门只回答"这个名字能不能发这个主题"，不回答"这条连接
/// 还是不是这个名字的在世实例"。后者由转发内的 `rr3_reg_pub_gate` 回答（与心跳
/// 按 task 判活同一口径）；不在世就整帧丢弃，低电兜底也不参与——否则被判死/已被
/// 换代连接的读数仍能置旗或清旗，安全兜底就交给了无主数据。
fn rr3_pub_fan(
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    body: &[u8],
    topic: &str,
    parsed: &Value,
) -> Rr3Flow {
    if rr3_pub_forward(ctx, me, body, topic) {
        rr3_pub_batt(ctx, me, topic, parsed);
    }
    Rr3Flow::Keep
}

/// Event 体的 JSON 形状门（非 JSON 回 Invalid 帧并保持连接）。
fn rr3_pub_body(out: &Arc<Mutex<UnixStream>>, me: &Rr3Peer, body: &[u8]) -> Result<Value, Rr3Flow> {
    match serde_json::from_slice::<Value>(body) {
        Ok(v) => Ok(v),
        Err(e) => {
            rr3_pub_bad(out, me, body, &format!("Event 体必须是 JSON 对象: {e}"));
            Err(Rr3Flow::Keep)
        }
    }
}

/// topic 参数提取与坏形应答（缺/坏 `topic` 回 Invalid 帧，不断连）。
fn rr3_pub_topic<'a>(
    out: &Arc<Mutex<UnixStream>>,
    me: &Rr3Peer,
    body: &[u8],
    parsed: &'a Value,
) -> Result<&'a str, Rr3Flow> {
    match rr3_rpc_topic_ref(parsed) {
        Ok(t) => Ok(t),
        Err((_, msg)) => {
            rr3_pub_bad(out, me, body, &msg);
            Err(Rr3Flow::Keep)
        }
    }
}

/// 发布体形状被拒（批765）：错误帧照发，但点名按每连接第 1/64 次——坏形发布
/// 可能出现在热路径上（音频/交互链每片一条 Event），逐帧一行会把日志环冲垮。
/// 与心跳拒收同一节奏（`rr3_rej_due`）；形状错仍**不计数** `denied_publish`
/// （那个数只绑越权发布）。
fn rr3_pub_bad(out: &Arc<Mutex<UnixStream>>, me: &Rr3Peer, body: &[u8], why: &str) {
    let n = me.pub_bad.fetch_add(1, Ordering::Relaxed) + 1;
    if rr3_rej_due(n) {
        rr3_log(&format!(
            "发布体被拒 {}(task={})：{why}（累计 {n} 次，此后每 {} 次再报）",
            me.name,
            me.task,
            crate::registry::RR3_REJ_LOG_EVERY
        ));
    }
    rr3_err_send(
        out,
        me,
        rr3_best_effort_id(body),
        Rr3StatusCode::Invalid,
        why,
    );
}

/// 归属门判定：拒则记拒次并带回拒因。
///
/// 走 `rr3_reg_with`（不是裸锁）：拒要留一行点名"谁、什么主题、被哪一层拒"，
/// 而这行由注册表在放锁后落盘——registry 锁内零文件 I/O。
fn rr3_pub_check(ctx: &Rr3ConnCtx, me: &Rr3Peer, topic: &str) -> Option<Rr3PublishDeny> {
    let check = RrdRegistry::rr3_reg_pub_check(&me.name, topic, &ctx.topics);
    if let Err(e) = &check {
        crate::registry::rr3_reg_with(&ctx.shared, |g| g.rr3_reg_note_deny(&me.name, topic, e));
        check.err()
    } else {
        None
    }
}

/// 归属门（三层归属检查的应答侧）：拒则计数 + 回错误帧 + `Some(Keep)`；
/// 放行返回 `None`。三种归属拒法都不断连（与 src_task 伪造同一口径）。
///
/// 应答帧**不另落"应答错误"行**（批765）：`rr3_reg_note_deny` 已按
/// `(name, topic)` 首见 + 每 64 次点名，那是本拒法的唯一审计行；再逐帧打一行
/// 只会让越权刷屏绕过节流、把日志环冲垮。
fn rr3_pub_gate(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    body: &[u8],
    topic: &str,
) -> Option<Rr3Flow> {
    let e = rr3_pub_check(ctx, me, topic)?;
    rr3_err_send(
        out,
        me,
        rr3_best_effort_id(body),
        rr3_rpc_deny_status(&e),
        &e.to_string(),
    );
    Some(Rr3Flow::Keep)
}

/// 转发：保留体，头改写成"发布者 task + 广播目的"，类型仍是 Event。
/// 这里第三处自己构造帧（另两处是 `rr3_out_frame` 的应答）：转发帧的 src 是**发布者**
/// 而不是 rrd，套不进那个 src 恒为 RR3_TASK_RRD 的写法。
/// `payload_len` 必须从**编出来的字节串**取，不能从 `body` 取——少了那 2 字节前缀
/// 就是 Task 1 帧层的 `LengthMismatch`，收侧当场把这条链打死。
///
/// 返回 false = 这条连接已不是该名字的在世实例（换代或已判死），本帧未入总线。
/// 判定与扇出在**同一把锁内**：查活与投递之间没有"刚查完就换代"的窗口。
fn rr3_pub_forward(ctx: &Rr3ConnCtx, me: &Rr3Peer, body: &[u8], topic: &str) -> bool {
    let payload = rr3_body_encode(Rr3PayloadType::Event, body);
    let frame = Rr3Frame {
        header: Rr3Header {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: rr3_now_ns(),
            src_task: me.task,
            dst_task: rr_bus::RR3_BROADCAST_DST_TASK,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    };
    // 排除项是发布者自己：模块不该收到自己发出的广播（`rr3_reg_fanout` 只按 task 排除，
    // 不看帧的 dst，见该函数文档）。
    // 帧**按值交出**：扇出把它包成一份共享体（`Rr3FanFrame`），每连接只加引用计数，
    // 不再在 registry 锁内为每个收件人深拷 payload（音频片 11KB × 连接数）。
    // 留痕只在接收连接数变化（含首次）时落——音频 PCM 每帧一条会把日志环冲垮。
    // 身份门在前：它判的是"这条连接还配不配代表这个名字"，与归属门（静态判据）分工不同。
    let sent = crate::registry::rr3_reg_with(&ctx.shared, |g| {
        if let Err(stale) = g.rr3_reg_pub_gate(&me.name, me.task) {
            g.rr3_reg_note_stale(&me.name, me.task, &stale);
            return None;
        }
        let n = g.rr3_reg_fanout(frame, me.task);
        // 影子统计（广播面 ADR 前哨）：只按 manifest subscribes 记账"本应过滤"的
        // 目标数，不改上面的全量投递——计数面 = rr3.ctl.counters 的 fanout_shadow*
        g.rr3_reg_shadow(topic, me.task);
        let changed = g.rr3_reg_fan_changed(topic, n);
        Some((n, changed))
    });
    let Some((n, changed)) = sent else {
        return false;
    };
    if changed {
        rr3_log(&format!("转发 {topic} 到 {n} 个连接"));
    }
    true
}

/// 低电兜底（0.0.2 方案 D6/Q4 裁定，architecture §7.3 横切路径）：rrd 是总线本体，
/// "订阅 battery/low|ok"就落在本转发点——每一帧 Event 都从这里过，谁发、值多少都已知。
/// 四件动作面：置全局低电旗（上升沿恰一次）→ supervisor 的 spawn 漏斗拒新 spawn →
/// 点名广播 rr3-runtime/system/power → 日志环（本函数的 rr3_log 即入口）。
/// 解除路径（批N5 件二笔3，§17 运维留痕）：收到 battery/ok（恢复沿）清旗——
/// 下降沿恰一次点名广播 reason=battery-ok，spawn 漏斗自此放行新 spawn；重复
/// battery/ok（旗本就没置）不重复广播。battery/low|ok 本身照常已转发，兜底是
/// 额外动作，不截断事件流。
fn rr3_pub_batt(ctx: &Rr3ConnCtx, me: &Rr3Peer, topic: &str, parsed: &Value) {
    let Some((edge, percent, voltage_mv, n)) = rr3_pub_power_latch(ctx, me, topic, parsed) else {
        return;
    };
    rr3_log(&rr3_pub_batt_msg(topic, edge, percent, voltage_mv, n));
}

/// 兜底留痕文案选取（主题 × 沿两种判据，四格各一句；文案逐字不变）。
fn rr3_pub_batt_msg(topic: &str, edge: bool, percent: u64, voltage_mv: u64, n: usize) -> String {
    if topic == RR3_BATTERY_LOW_TOPIC {
        return rr3_batt_low_msg(edge, percent, voltage_mv, n);
    }
    if edge {
        format!(
            "低电兜底解除：battery/ok percent={percent} voltage_mv={voltage_mv} → 清全局低电旗、恢复新 spawn，广播 rr3-runtime/system/power(reason=battery-ok) 到 {n} 个连接"
        )
    } else {
        "低电兜底本未触发：重复 battery/ok 不重复广播（旗未置位无从解除）".to_string()
    }
}

/// battery/low 两沿文案：触发沿记读数与广播数，重复沿点名不重复广播。
fn rr3_batt_low_msg(edge: bool, percent: u64, voltage_mv: u64, n: usize) -> String {
    if edge {
        format!(
            "低电兜底触发：battery/low percent={percent} voltage_mv={voltage_mv} → 置全局低电旗、停止新 spawn，广播 rr3-runtime/system/power 到 {n} 个连接"
        )
    } else {
        "低电兜底已生效：重复 battery/low 不重复广播（同一次低电段只点名一次）".to_string()
    }
}

/// 低电读数（缺省 0）：percent / voltage_mv。
fn rr3_pub_levels(parsed: &Value) -> (u64, u64) {
    let percent = parsed.get("percent").and_then(Value::as_u64).unwrap_or(0);
    let voltage_mv = parsed
        .get("voltage_mv")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (percent, voltage_mv)
}

/// 低电两沿的共用机制（置旗/清旗的镜像两份只留一份）：**身份门与旗动作同一
/// 临界区**（批625，`rr3_reg_lp_edge`）→ 沿上广播 system/power。返回 `None` =
/// 非低电主题，或本连接已不是在世实例（换代/判死，旗不动）；非沿上返回 n=0
/// （无广播），留痕措辞归调用侧的沿语义（两沿文案不同）。
fn rr3_pub_power_latch(
    ctx: &Rr3ConnCtx,
    me: &Rr3Peer,
    topic: &str,
    parsed: &Value,
) -> Option<(bool, u64, u64, usize)> {
    let (reason, raise) = rr3_pub_edge(topic)?;
    let (percent, voltage_mv) = rr3_pub_levels(parsed);
    let edge = crate::registry::rr3_reg_with(&ctx.shared, |g| {
        g.rr3_reg_lp_edge(&me.name, me.task, raise, ctx.rr3_ctx_now_ms())
    })?;
    if !edge {
        return Some((false, percent, voltage_mv, 0));
    }
    let n = crate::registry::rr3_reg_with(&ctx.shared, |g| {
        g.rr3_reg_fanout(
            crate::daemon::rr3_power_frame(reason, percent, voltage_mv),
            rr_bus::RR3_TASK_RRD,
        )
    });
    Some((true, percent, voltage_mv, n))
}

/// 低电主题 → (广播 reason, 是否置位)：非低电主题返回 `None`。旗动作归注册表
/// （身份门同一临界区），本函数只做主题到策略的映射。
fn rr3_pub_edge(topic: &str) -> Option<(&'static str, bool)> {
    match topic {
        RR3_BATTERY_LOW_TOPIC => Some(("battery-low", true)),
        RR3_BATTERY_OK_TOPIC => Some(("battery-ok", false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;

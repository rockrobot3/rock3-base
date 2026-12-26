// SPDX-License-Identifier: Apache-2.0
//! sim-peer 夹具主体（批904 自 `sim_peer.rs` 拆出）：角色分派、装配/注册与
//! 心跳/收发原语。常驻三臂与一次性四臂各自成册（`resident`/`oneshot`），
//! 本册只留共享的线上原语与入口，判据不变。

use std::env;
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rr_bus::RR3_TASK_RRD;
use rr_ipc::{
    opcode, rr3_body_encode, rr3_body_split, rr3_frame_read, rr3_frame_write, Rr3Frame, Rr3Header,
    Rr3PayloadType,
};
use rrd::manifest::{rr3_manifest_parse, Rr3ManifestFacts};
use serde_json::{json, Value};

mod oneshot;
mod resident;

/// 一次"挑自己的应答"最多扫多少帧。与集成测试夹具同口径，理由也相同：
/// 应答由 conn 线程写、state 广播由这条连接的 writer 线程写，**整帧原子但相对次序不保证**，
/// 所以只能按 id 挑、不能读第 N 帧。扫不到就是 rrd 真没发，不是预算不够。
const REPLY_SCAN_BUDGET: usize = 64;

/// 排空接收队列（`rr3_drain_incoming`）时单次读的最长等待。
/// 它不是"过了多久"的测量，只用来回答"还有没有存货"：读到空即返回，所以这个数放大
/// 只会让 abort 支多等一会儿，不影响任何判据（本轮用例都不测时长）。
const DRAIN_READ_TIMEOUT: Duration = Duration::from_millis(150);

/// 夹具 env 读口：非 UTF-8 先点名打一行再按未设处理（不让坏值静默变缺省）。
pub(super) fn rr3_peer_env(name: &str) -> Option<String> {
    rr_ipc::rr3_env_utf8(name, env::var_os(name))
        .map_err(|e| eprintln!("{e}（sim-peer 按未设处理）"))
        .ok()
        .flatten()
}

/// 身份只从 manifest 来；role 只选行为。见 support 的约定 1。
pub fn rr3_peer_main() -> Result<(), String> {
    let role = rr3_peer_env("RR3_SIM_PEER_ROLE").unwrap_or_else(|| "resident".to_string());
    let (mut stream, task, facts, text) = rr3_peer_setup()?;
    match role.as_str() {
        // 常驻类：喂狗/静默后长期不退出
        "resident" | "go_silent" | "silent_then_beat" => {
            rr3_peer_long(&role, &mut stream, task, facts.heartbeat_ms)
        }
        // 一次性类：做完一件事即退场（abort 由进程终止退出）
        "publish_once" | "call_once" | "exit_clean" | "abort" => {
            rr3_peer_oneshot(&role, &mut stream, task, &text)
        }
        other => Err(format!("未知 RR3_SIM_PEER_ROLE: {other}")),
    }
}

/// 常驻类角色：逐拍喂狗常驻 / 一颗心跳后静默 / 静默到过期再复活观察。
fn rr3_peer_long(
    role: &str,
    stream: &mut UnixStream,
    task: u64,
    heartbeat_ms: u64,
) -> Result<(), String> {
    match role {
        "resident" => resident::rr3_resident(stream, task, heartbeat_ms),
        // 注册 + 一颗心跳后**彻底静默**（不再喂狗、不再读帧）：watchdog 要抓的形状
        "go_silent" => resident::rr3_peer_silent(stream, task),
        // 静默到必然已过期，再回头连续喂 5 次，并把每一次的接受/被拒打出来。
        // 与 `rr3_beat` 的区别：那个把被拒当致命错误直接退出（继续喂一条已不在册的
        // 连接没有观察价值）；本支要观察的恰是"被拒之后是什么样"，所以必须用
        // `rr3_beat_verdict`。
        _ => resident::rr3_peer_revive(stream, task),
    }
}

/// 一次性角色：发布一次 / 点名一次 / 主动退场 / 排空后 abort。
fn rr3_peer_oneshot(
    role: &str,
    stream: &mut UnixStream,
    task: u64,
    text: &str,
) -> Result<(), String> {
    match role {
        "publish_once" => oneshot::rr3_peer_once(stream, task, text),
        // e2e 点名发起方（0.0.7 §9.4 ⑤ macOS 档）：注册后发一次 `rr3.call`，
        // 等被调方沿 Response 回路（trace_id = 本 task）送回的应答，result
        // 原样打行作 round-trip 物证，喂一颗心跳后退场。点名对象与参数由
        // 环境给（topic 必填、args 可选 JSON）——夹具不持业务主题知识。
        // error 应答即 Err（非零退出）：e2e 的"点名被拒"负向判据就靠它。
        "call_once" => oneshot::rr3_peer_call(stream, task),
        "exit_clean" => oneshot::rr3_peer_exit(stream, task),
        _ => oneshot::rr3_peer_abort(stream, task),
    }
}

/// 装配段：env 两参 → manifest 读/解析 → 连总线 → 注册换 task。身份只从
/// manifest 来（support 约定 1），role 只选行为。注册前的每个失败点都点名
/// 原因（夹具退出并打一行，不挂 cargo test）；读超时 5s 同理。
fn rr3_peer_setup() -> Result<(UnixStream, u64, Rr3ManifestFacts, String), String> {
    let bus = rr3_peer_env("RR3_BUS_PATH").ok_or_else(|| "缺 RR3_BUS_PATH".to_string())?;
    let (text, facts) = rr3_peer_facts()?;
    let mut stream = rr3_peer_connect(&bus)?;
    let task = rr3_peer_register(&mut stream, &facts, &text)?;
    Ok((stream, task, facts, text))
}

/// 连总线并设读超时：卡住要成为"夹具退出并打一行原因"，而不是把整个 cargo test 挂住。
fn rr3_peer_connect(bus: &str) -> Result<UnixStream, String> {
    let stream = UnixStream::connect(bus).map_err(|e| format!("连 {bus} 失败: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

/// 注册并取回 task：注册前的失败点逐个点名。
fn rr3_peer_register(
    stream: &mut UnixStream,
    facts: &Rr3ManifestFacts,
    text: &str,
) -> Result<u64, String> {
    // 注册前还没有 task，按契约填 0（"用户态不得自设"的另一种写法，与夹具同形）
    rr3_send(
        stream,
        Rr3PayloadType::Request,
        0,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "rr3.register",
                "params": {"name": facts.name, "manifest": text}}),
    )?;
    let reply = rr3_wait_reply(stream, 1)?;
    rr3_reg_task(&reply, &facts.name)
}

/// 注册应答取 task：error 对象 = 拒，缺 result.src_task = 拒。
fn rr3_reg_task(reply: &Value, name: &str) -> Result<u64, String> {
    if reply["error"].is_object() {
        return Err(format!("注册被拒: {}", reply["error"]));
    }
    let task = reply["result"]["src_task"]
        .as_u64()
        .ok_or("注册应答里没有 result.src_task")?;
    println!("sim-peer: 注册成功 name={} task={task}", name);
    Ok(task)
}

/// manifest 取得段：路径 env → 读文 → 解析 facts；身份只从 manifest 来。
fn rr3_peer_facts() -> Result<(String, Rr3ManifestFacts), String> {
    let manifest_path =
        rr3_peer_env("RR3_MANIFEST").ok_or_else(|| "缺 RR3_MANIFEST".to_string())?;
    // 批823：夹具 bin 与守护同守读面纪律——manifest 整读带上界。
    let text = rrd::read::rr3_text_read(
        std::path::Path::new(&manifest_path),
        rrd::read::RR3_TEXT_FILE_MAX,
    )
    .map_err(|e| format!("读 {manifest_path} 失败: {e}"))?;
    let facts = rr3_manifest_parse(&text).map_err(|errs| errs.join("; "))?;
    Ok((text, facts))
}
/// 把接收队列读到"读不出完整一帧"为止（超时 / EOF / 坏帧都算排完）。
/// 只在 abort 支用，理由见那里。
///
/// 不设帧数上限：上限是一条会随任务推进失效的假设——本轮这条连接上最多攒 4 帧，
/// 但 Task 10 的 watchdog 广播与 Task 11 的重启扰动都会把它推高，排不完就留未读、
/// 未读就把 FIN 变成 RST，用例于是从"判据"退化成"运气"。终止性由 `DRAIN_READ_TIMEOUT`
/// 保证：读到空即返回，最多比存货多等一次超时。
fn rr3_drain_incoming(stream: &mut UnixStream) -> Result<(), String> {
    stream
        .set_read_timeout(Some(DRAIN_READ_TIMEOUT))
        .map_err(|e| format!("设排空读超时失败: {e}"))?;
    loop {
        if rr3_frame_read(&mut *stream).is_err() {
            return Ok(());
        }
    }
}

fn rr3_beat(stream: &mut UnixStream, task: u64, id: u64) -> Result<(), String> {
    rr3_send(
        stream,
        Rr3PayloadType::Request,
        task,
        &json!({"jsonrpc": "2.0", "id": id, "method": "rr3.heartbeat", "params": {}}),
    )?;
    let reply = rr3_wait_reply(stream, id)?;
    if reply["error"].is_object() {
        // 被拒即致命：继续喂一条已经不在册的连接没有任何观察价值
        return Err(format!("喂狗被拒: {}", reply["error"]));
    }
    Ok(())
}

/// 喂一次狗，返回"被接受了吗"——**不**把被拒当致命错误。
/// 与 `rr3_beat` 的分工是刻意的：那条的"被拒即退出"服务于"常驻模块不该继续用一条
/// 已不在册的连接"，这条服务于"要看被拒之后的形状"。合成一条会让两边都失去自己的语义。
fn rr3_beat_verdict(stream: &mut UnixStream, task: u64, id: u64) -> Result<bool, String> {
    rr3_send(
        stream,
        Rr3PayloadType::Request,
        task,
        &json!({"jsonrpc": "2.0", "id": id, "method": "rr3.heartbeat", "params": {}}),
    )?;
    let reply = rr3_wait_reply(stream, id)?;
    Ok(!reply["error"].is_object())
}

/// 写一帧：payload 先编（2 字节类型前缀），`payload_len` 取**编出来之后**的字节数
fn rr3_send(
    stream: &mut UnixStream,
    ty: Rr3PayloadType,
    src: u64,
    body: &Value,
) -> Result<(), String> {
    let payload = rr3_body_encode(ty, body.to_string().as_bytes());
    let frame = Rr3Frame {
        header: Rr3Header {
            opcode: opcode::SEND,
            flags: 0,
            trace_id: 0,
            timestamp_ns: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0),
            src_task: src,
            dst_task: RR3_TASK_RRD,
            payload_len: payload.len() as u32,
            payload_crc32: rr_ipc::rr3_crc32(&payload),
        },
        payload,
    };
    rr3_frame_write(stream, &frame).map_err(|e| format!("写帧失败: {e:?}"))
}

/// 按 id 挑自己的应答，跳过途中遇到的广播帧（见 `REPLY_SCAN_BUDGET` 的注释）
fn rr3_wait_reply(stream: &mut UnixStream, id: u64) -> Result<Value, String> {
    for _ in 0..REPLY_SCAN_BUDGET {
        // `rr3_frame_read` 收 `impl Read`（按值），所以这里必须逐次 reborrow，
        // 否则第一帧就把 `stream` 移走、循环第二轮编译不过。
        let frame = rr3_frame_read(&mut *stream).map_err(|e| format!("读帧失败: {e:?}"))?;
        let (ty, body) =
            rr3_body_split(&frame.payload).map_err(|e| format!("payload 前缀非法: {e:?}"))?;
        if ty != Rr3PayloadType::Response {
            continue; // 下行广播（Notification）不是我要的
        }
        let v: Value =
            serde_json::from_slice(&body).map_err(|e| format!("应答体不是 JSON: {e}"))?;
        if v["id"].as_u64() == Some(id) {
            return Ok(v);
        }
    }
    Err(format!("{REPLY_SCAN_BUDGET} 帧内没等到 id={id} 的应答"))
}

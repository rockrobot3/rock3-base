// SPDX-License-Identifier: Apache-2.0
//! sim-peer —— 基座测试夹具二进制（spec §6 / R5）。
//!
//! 它是**第二个真进程**：走 rrd 的线上入口完成注册→心跳→发布→退场，用来证明协议层不是
//! "测试自己跟自己说话"。不进 `rock3-modules/`、不进 `rock3-contracts/messaging/topics.toml`。
//!
//! 为什么是 `rrd` 包里的一个 `[[bin]]` 而不是独立 workspace 成员：测试要用
//! `env!("CARGO_BIN_EXE_sim_peer")` 拿到它的绝对路径（manifest 的 entry 门禁要绝对路径，
//! 而构建产物路径随机器变），cargo 只为同一个包的 bin 设置那个变量。
//! 平台无关的部分放在 `rrd` 的 lib 里（`rrd::manifest`），bin 才能直接复用。

fn main() {
    #[cfg(unix)]
    if let Err(e) = peer::rr3_peer_main() {
        println!("sim-peer: 失败: {e}");
        std::process::exit(1);
    }
    #[cfg(not(unix))]
    {
        println!("sim-peer: 本平台不支持 UDS（需 Unix）");
        std::process::exit(2);
    }
}

/// 整个夹具只在 Unix 有意义（要连 UDS）。非 Unix 下这块不参与编译，
/// 所以 Windows 的 `cargo check --all-targets` 绿只证明 cfg 边界没破，不证明它能跑。
#[cfg(unix)]
mod peer {
    use std::env;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use rr_bus::RR3_TASK_RRD;
    use rr_ipc::{
        opcode, rr3_body_encode, rr3_body_split, rr3_frame_read, rr3_frame_write, Rr3Frame,
        Rr3Header, Rr3PayloadType,
    };
    use rrd::manifest::{rr3_manifest_parse, Rr3ManifestFacts};
    use serde_json::{json, Value};

    /// 一次"挑自己的应答"最多扫多少帧。与集成测试夹具同口径，理由也相同：
    /// 应答由 conn 线程写、state 广播由这条连接的 writer 线程写，**整帧原子但相对次序不保证**，
    /// 所以只能按 id 挑、不能读第 N 帧。扫不到就是 rrd 真没发，不是预算不够。
    const REPLY_SCAN_BUDGET: usize = 64;

    /// 排空接收队列（`rr3_drain_incoming`）时单次读的最长等待。
    /// 它不是"过了多久"的测量，只用来回答"还有没有存货"：读到空即返回，所以这个数放大
    /// 只会让 abort 支多等一会儿，不影响任何判据（本轮用例都不测时长）。
    const DRAIN_READ_TIMEOUT: Duration = Duration::from_millis(150);

    /// `silent_then_beat` 的先静默时长：必须**显著大于**到期上界
    /// （`watchdog_ms 500 + tick 20` = 520ms）。取 700ms 留 180ms 余量，而真正让判据
    /// 不靠运气的是这条算式：本支在第 700/850/1000/1150/1300ms 各喂一次，
    /// **只有最后一次的结果进判据**（见 W4），到那一刻已静默 ≥780ms，
    /// watchdog 只要跑过任何一拍就必然已判死。
    const SILENT_BEFORE_REVIVE: Duration = Duration::from_millis(700);
    /// 复活尝试的喂狗间隔
    const REVIVE_BEAT_GAP_MS: u64 = 150;

    /// 身份只从 manifest 来；role 只选行为。见 support 的约定 1。
    pub fn rr3_peer_main() -> Result<(), String> {
        let role = env::var("RR3_SIM_PEER_ROLE").unwrap_or_else(|_| "resident".to_string());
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
            "resident" => rr3_resident(stream, task, heartbeat_ms),
            // 注册 + 一颗心跳后**彻底静默**（不再喂狗、不再读帧）：watchdog 要抓的形状
            "go_silent" => rr3_peer_silent(stream, task),
            // 静默到必然已过期，再回头连续喂 5 次，并把每一次的接受/被拒打出来。
            // 与 `rr3_beat` 的区别：那个把被拒当致命错误直接退出（继续喂一条已不在册的
            // 连接没有观察价值）；本支要观察的恰是"被拒之后是什么样"，所以必须用
            // `rr3_beat_verdict`。
            _ => rr3_peer_revive(stream, task),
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
            "publish_once" => rr3_peer_once(stream, task, text),
            // e2e 点名发起方（0.0.7 §9.4 ⑤ macOS 档）：注册后发一次 `rr3.call`，
            // 等被调方沿 Response 回路（trace_id = 本 task）送回的应答，result
            // 原样打行作 round-trip 物证，喂一颗心跳后退场。点名对象与参数由
            // 环境给（topic 必填、args 可选 JSON）——夹具不持业务主题知识。
            // error 应答即 Err（非零退出）：e2e 的"点名被拒"负向判据就靠它。
            "call_once" => rr3_peer_call(stream, task),
            "exit_clean" => rr3_peer_exit(stream, task),
            _ => rr3_peer_abort(stream, task),
        }
    }

    /// 装配段：env 两参 → manifest 读/解析 → 连总线 → 注册换 task。身份只从
    /// manifest 来（support 约定 1），role 只选行为。注册前的每个失败点都点名
    /// 原因（夹具退出并打一行，不挂 cargo test）；读超时 5s 同理。
    fn rr3_peer_setup() -> Result<(UnixStream, u64, Rr3ManifestFacts, String), String> {
        let bus = env::var("RR3_BUS_PATH").map_err(|_| "缺 RR3_BUS_PATH".to_string())?;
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
        let manifest_path = env::var("RR3_MANIFEST").map_err(|_| "缺 RR3_MANIFEST".to_string())?;
        // 批823：夹具 bin 与守护同守读面纪律——manifest 整读带上界。
        let text = rrd::read::rr3_text_read(
            std::path::Path::new(&manifest_path),
            rrd::read::RR3_TEXT_FILE_MAX,
        )
        .map_err(|e| format!("读 {manifest_path} 失败: {e}"))?;
        let facts = rr3_manifest_parse(&text).map_err(|errs| errs.join("; "))?;
        Ok((text, facts))
    }

    /// publish_once：主题名从自己的 manifest 取（约定 2），不硬编码；发一帧后喂一颗
    /// 心跳退出。
    fn rr3_peer_once(stream: &mut UnixStream, task: u64, text: &str) -> Result<(), String> {
        let topic = rr3_first_publish(text).ok_or("publish_once 需要 publishes 非空")?;
        rr3_send(
            stream,
            Rr3PayloadType::Event,
            task,
            &json!({"topic": topic, "seq": 1}),
        )?;
        println!("sim-peer: 已发布 {topic}");
        rr3_beat(stream, task, 10)
    }

    /// call_once：发 `rr3.call` 并等 Response 回路；error 应答即 Err（负向判据靠它）。
    fn rr3_peer_call(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        let topic = env::var("RR3_SIM_PEER_CALL_TOPIC")
            .map_err(|_| "call_once 需要 RR3_SIM_PEER_CALL_TOPIC".to_string())?;
        let args: Value = match env::var("RR3_SIM_PEER_CALL_ARGS") {
            Ok(s) => serde_json::from_str(&s)
                .map_err(|e| format!("RR3_SIM_PEER_CALL_ARGS 不是合法 JSON: {e}"))?,
            Err(_) => Value::Null,
        };
        rr3_send(
            stream,
            Rr3PayloadType::Request,
            task,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "rr3.call",
                    "params": {"topic": topic, "args": args}}),
        )?;
        let reply = rr3_wait_reply(stream, 2)?;
        if reply["error"].is_object() {
            return Err(format!("call 被拒: {}", reply["error"]));
        }
        println!("sim-peer: call {topic} 回路 result={}", reply["result"]);
        rr3_beat(stream, task, 10)
    }

    /// exit_clean：主动 `rr3.unregister`，应答后返回即 drop 掉 stream。
    fn rr3_peer_exit(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        rr3_send(
            stream,
            Rr3PayloadType::Request,
            task,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "rr3.unregister", "params": {}}),
        )?;
        let r = rr3_wait_reply(stream, 2)?;
        if r["error"].is_object() {
            return Err(format!("退场被拒: {}", r["error"]));
        }
        println!("sim-peer: 已主动退场");
        Ok(()) // 返回即 drop 掉 stream
    }

    /// abort：先排空接收队列、显式 shutdown，再打死进程。
    ///
    /// 为什么 shutdown 是判据的一部分：测试要钉的是"对端走 EOF → `unregistered`"这条
    /// 读分支，而**不 close 直接 abort** 时，drain 与进程死亡之间只要又到了一帧广播，
    /// 内核就把关闭改成 RST → rrd 读到 ECONNRESET → 走 `failed`（comment 口径的
    /// "10 次红 1 次"；2026-11-28 CI 连续两次红）。`shutdown(Both)` 先把连接状态
    /// 定格为 FIN，此后再 abort 不改变 rrd 看到的 EOF；"进程被暴力终止"的语义保留
    /// （不 unregister、不跑析构），FIN/RST 双路归 Task 11 的崩溃检测。
    fn rr3_peer_abort(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        rr3_beat(stream, task, 10)?;
        rr3_drain_incoming(stream)?;
        println!("sim-peer: 即将 abort");
        let _ = stream.shutdown(std::net::Shutdown::Both);
        std::process::abort();
    }

    /// go_silent：喂一颗心跳后彻底静默（不读帧、不喂狗），直到被杀。
    fn rr3_peer_silent(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        rr3_beat(stream, task, 10)?;
        println!("sim-peer: 静默中（已喂 1 次）");
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    /// silent_then_beat：静默到必然已过期，再连续喂 5 次并逐次打接受/被拒。
    fn rr3_peer_revive(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        rr3_beat(stream, task, 10)?;
        println!("sim-peer: 静默中（已喂 1 次）");
        std::thread::sleep(SILENT_BEFORE_REVIVE);
        rr3_beat_five(stream, task)?;
        println!("sim-peer: 已试喂 5 次");
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    /// 连续喂 5 次并逐次打接受/被拒（观察"被拒之后是什么样"）。
    fn rr3_beat_five(stream: &mut UnixStream, task: u64) -> Result<(), String> {
        for n in 1..=5u64 {
            let accepted = rr3_beat_verdict(stream, task, 20 + n)?;
            println!(
                "sim-peer: 喂狗 #{n} {}",
                if accepted { "接受" } else { "被拒" }
            );
            std::thread::sleep(Duration::from_millis(REVIVE_BEAT_GAP_MS));
        }
        Ok(())
    }

    /// 常驻：按 manifest 的 heartbeat_ms 一直喂狗，直到被杀。
    /// 里程碑只打一行（第 3 次），见约定 3。
    fn rr3_resident(stream: &mut UnixStream, task: u64, heartbeat_ms: u64) -> Result<(), String> {
        let mut id = 10u64;
        for beat in 1..=3u32 {
            rr3_beat(stream, task, id)?;
            if beat == 3 {
                println!("sim-peer: 连喂 {beat} 次均被接受");
            }
            id += 1;
            std::thread::sleep(Duration::from_millis(heartbeat_ms));
        }
        loop {
            rr3_beat(stream, task, id)?;
            id += 1;
            std::thread::sleep(Duration::from_millis(heartbeat_ms));
        }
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

    /// `events.publishes[0]`（约定 2）。取不到返回 None，由调用方决定是不是错。
    fn rr3_first_publish(text: &str) -> Option<String> {
        let root: toml::Value = text.parse().ok()?;
        root.get("events")?
            .get("publishes")?
            .as_array()?
            .first()?
            .as_str()
            .map(str::to_string)
    }
}

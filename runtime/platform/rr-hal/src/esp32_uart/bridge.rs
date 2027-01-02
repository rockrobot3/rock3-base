// SPDX-License-Identifier: Apache-2.0
//! 桥面连接盒（批888 自 `esp32_uart.rs` 按职责拆出）：开口/定档、method 面
//! round-trip 四道门、连接生命周期（报废即下次重开）。适配面（舵机/显示）在
//! 父模块，本册只回答"一条 UART 长连接怎么活、怎么报废"；留痕周期与闸门
//! 函数是策略面，留在父模块与本册共用。

use super::*;
/// 开串口：失败文案原样交回（留痕闸门在连接盒，见 `Rr3BridgeConn::rr3_bad`）。
fn rr3_conn_open(path: &std::path::Path, baud: u32) -> Result<Rr3UartConn, String> {
    Rr3UartConn::open_with_baud(path, baud)
        .map_err(|e| format!("串口 open 失败 {}: {e}", path.display()))
}

/// 开口后定档：净化输入队列 + 应答窗口 + 写预算。失败文案原样交回（闸门同上）。
fn rr3_conn_ready(c: &mut Rr3UartConn, path: &std::path::Path) -> Result<(), String> {
    // settle 后补冲：开口触发的 DTR/RTS 复位让板端 banner 在开口
    // flush 之后才进队（批C e2e 实证 BadMagic），首帧前必须净化。
    if let Err(e) = c.rr3_flush_input() {
        return Err(format!("开口净化失败 {}: {e}", path.display()));
    }
    // 应答窗口一开口就定档：本连接的一切 rr3_recv_buf 都带同一静默
    // 上限（见 [`RR3_REPLY_WAIT_DS`]）——板死/断线时调用线程必能醒来。
    if let Err(e) = c.rr3_set_read_timeout(RR3_REPLY_WAIT_DS) {
        return Err(format!("设应答窗口失败 {}: {e}", path.display()));
    }
    // 写预算同档（见 [`RR3_WRITE_WAIT_MS`]）：发送队列满时写线程同样必须能醒。
    c.rr3_wr_timeout_ms(RR3_WRITE_WAIT_MS);
    Ok(())
}

/// UART 长连接 + 请求 id 计数（servo/display 两实例面共用的连接盒）。
pub(super) struct Rr3BridgeConn {
    path: PathBuf,
    /// 开口波特率（批D②：构造时定档，[`RR3_BRIDGE_BAUD`] 为缺省）。
    baud: u32,
    conn: Option<Rr3UartConn>,
    next_id: u64,
    /// 自上次全链成功起连续失败数（留痕闸门用；`rr3_ok` 清零）。
    fails: u64,
}

impl Rr3BridgeConn {
    /// 波特率显式档（批D②）：缺省与板固件 `board::UART2_BAUD_HZ` 同源
    /// （[`RR3_BRIDGE_BAUD`]），env/构造参数只作降速实验覆盖。
    pub(super) fn rr3_bridge_conn_new(path: PathBuf, baud: u32) -> Self {
        Self {
            path,
            baud,
            conn: None,
            next_id: 1,
            fails: 0,
        }
    }

    /// 连接级失败留痕（唯一出口）：`msg` 是"哪道门、什么错"，计数只提供频率
    /// 语义；恢复事实由 [`Self::rr3_ok`] 单独打出，中间失败不上日志。
    pub(super) fn rr3_bad(&mut self, msg: impl std::fmt::Display) {
        self.fails = self.fails.saturating_add(1);
        if rr3_bridge_log_due(self.fails) {
            eprintln!(
                "rr-hal-esp32: 桥面失败（自上次成功起第 {} 次）: {msg}",
                self.fails
            );
        }
    }

    /// 全链成功（含应答形状门）：只在此清零并打恢复行——部分门失败不重置，
    /// 否则"传输成功、形状恒错"的坏板会每拍重打首见行。
    pub(super) fn rr3_ok(&mut self) {
        if self.fails > 0 {
            eprintln!("rr-hal-esp32: 桥面恢复（此前连续失败 {} 次）", self.fails);
            self.fails = 0;
        }
    }

    /// 连接保障：未开则 open + 启动窗口等待。失败经留痕闸门点名（批J G5
    /// "错误当场可见"：首见必打；批801 起中间失败只计数）后折 Busy（HAL 错型
    /// 无 io 载荷，细节落日志）。
    fn rr3_ensure(&mut self) -> Result<(), Rr3HalError> {
        if self.conn.is_some() {
            return Ok(());
        }
        self.conn = Some(self.rr3_dial()?);
        // 板侧绑定推送（批N4 件七(b) 基-24 桥上配置腿）：每次（重）开连接
        // 都推——板侧重启或连接重建后注入态随之恢复，板侧覆盖语义幂等。
        // 推送失败只点名不上抛（rr3_push_bindings 内部消化）：绑定仅服务
        // 板侧自愈路径，执法点在板侧消费面 fail-closed，不挡舵机/表情能力面。
        self.rr3_push_bindings();
        Ok(())
    }

    /// 开口 + 启动窗口等待 + 定档（净化输入队列 + 应答窗口 + 写预算），交回新连接。
    /// 失败交留痕闸门（打开失败连发时按 64 次抽样）。
    fn rr3_dial(&mut self) -> Result<Rr3UartConn, Rr3HalError> {
        let mut c = match rr3_conn_open(&self.path, self.baud) {
            Ok(c) => c,
            Err(e) => {
                self.rr3_bad(e);
                return Err(Rr3HalError::Busy);
            }
        };
        std::thread::sleep(Duration::from_millis(RR3_OPEN_SETTLE_MS));
        if let Err(e) = rr3_conn_ready(&mut c, &self.path) {
            self.rr3_bad(e);
            return Err(Rr3HalError::Busy);
        }
        Ok(c)
    }

    /// 板侧绑定推送（`rr3.set_bindings`，载荷住 `params.args`——method 面信封，
    /// rr-ipc bindings 模块定形）。推送失败（io/协议/板侧拒收）经留痕闸门点名，
    /// 不上抛不重试：绑定推送不挡能力面（执法点在板侧消费面 fail-closed）；
    /// io 失败时连接已由 rr3_method_call 报废，下次重开重推。
    fn rr3_push_bindings(&mut self) {
        let Some(payload) = rr3_env_bindings() else {
            return;
        };
        if let Err(e) = self.rr3_method_call(RR3_METHOD_SET_BINDINGS, &json!({ "args": payload })) {
            self.rr3_bad(format!(
                "板侧绑定推送未达（板侧自愈路径将 fail-closed 拒并点名）: {e:?}"
            ));
        }
    }

    /// 一次 `rr3.call` round-trip（主题点名形状，rrd 转发同源）。
    pub(super) fn rr3_call(&mut self, topic: &str, args: &Value) -> Result<Value, Rr3HalError> {
        self.rr3_method_call("rr3.call", &json!({ "topic": topic, "args": args }))
    }

    /// 一次 method 面 round-trip：组帧 → 发 → 阻塞收 → 四道门（dst/前缀/
    /// jsonrpc+id/error）。io 或协议失败点名后折 Busy，连接报废下次重开。
    fn rr3_method_call(&mut self, method: &str, params: &Value) -> Result<Value, Rr3HalError> {
        self.rr3_ensure()
            .and_then(|()| self.rr3_send_req(method, params))
            .and_then(|id| self.rr3_reply(id))
    }

    /// 组一帧并写出（id 在此分配）：失败点名并报废连接，下次调用重开。
    fn rr3_send_req(&mut self, method: &str, params: &Value) -> Result<u64, Rr3HalError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = rr3_bridge_req_frame(id, method, params);
        self.rr3_write_req(&req, id)
    }

    /// 写出请求帧：失败点名并报废连接（下次调用重开），成功回 id。
    fn rr3_write_req(&mut self, req: &Rr3Frame, id: u64) -> Result<u64, Rr3HalError> {
        let Some(conn) = self.conn.as_mut() else {
            return Err(Rr3HalError::Busy); // rr3_ensure 后必在，防御性兜底
        };
        match Rr3FrameBuf::try_from(req).and_then(|b| conn.rr3_send_buf(b)) {
            Ok(()) => Ok(id),
            Err(e) => {
                self.rr3_bad(format!("Request 写出失败: {e:?}"));
                self.conn = None;
                Err(Rr3HalError::Busy)
            }
        }
    }

    /// 应答收帧与解码（`rr3_method_call` 的下半程）：读超时档已在连接开口时定
    /// 死，板侧无应答/链路断在此回 Busy 并报废连接，下次调用重开。
    fn rr3_reply(&mut self, id: u64) -> Result<Value, Rr3HalError> {
        let buf = self.rr3_recv_reply()?;
        let frame = self.rr3_reply_frame(buf)?;
        let (ty, body) = self.rr3_split_body(&frame.payload)?;
        rr3_bridge_decode(ty, &body, id).map_err(|e| {
            self.rr3_bad(format!("应答门拒绝: {e}"));
            Rr3HalError::Busy
        })
    }

    /// 拆 payload 类型前缀：非法即点名并报废连接。
    fn rr3_split_body(&mut self, payload: &[u8]) -> Result<(Rr3PayloadType, Vec<u8>), Rr3HalError> {
        rr3_body_split(payload).map_err(|e| {
            self.rr3_bad(format!("应答 payload 前缀非法: {e:?}"));
            self.conn = None;
            Rr3HalError::Busy
        })
    }

    /// 应答帧还原与 dst 归属门：任一不过即点名并报废连接。
    fn rr3_reply_frame(&mut self, buf: Rr3FrameBuf) -> Result<Rr3Frame, Rr3HalError> {
        self.rr3_frame_of(buf)
            .and_then(|frame| self.rr3_dst_gate(&frame).map(|()| frame))
    }

    /// dst 归属门：非宿主位形即点名并报废连接。
    fn rr3_dst_gate(&mut self, frame: &Rr3Frame) -> Result<(), Rr3HalError> {
        if frame.header.dst_task != RR3_TASK_HOST {
            self.rr3_bad(format!(
                "应答 dst_task={} 非 {RR3_TASK_HOST}，拒收",
                frame.header.dst_task
            ));
            self.conn = None;
            return Err(Rr3HalError::Busy);
        }
        Ok(())
    }

    /// 应答帧还原：失败点名并报废连接。
    fn rr3_frame_of(&mut self, buf: Rr3FrameBuf) -> Result<Rr3Frame, Rr3HalError> {
        Rr3Frame::try_from(buf).map_err(|e| {
            self.rr3_bad(format!("应答帧还原失败: {e:?}"));
            self.conn = None;
            Rr3HalError::Busy
        })
    }

    /// 读一帧（窗口耗尽即判板侧无应答/链路断，点名后报废连接）。
    fn rr3_recv_reply(&mut self) -> Result<Rr3FrameBuf, Rr3HalError> {
        let conn = self.rr3_conn_mut()?;
        match conn.rr3_recv_buf() {
            Ok(b) => Ok(b),
            Err(e) => {
                self.rr3_bad(format!("应答收帧失败（板侧无应答/链路断）: {e:?}"));
                self.conn = None;
                Err(Rr3HalError::Busy)
            }
        }
    }

    /// 取连接可变引用（未开即 Busy，防御性兜底）。
    fn rr3_conn_mut(&mut self) -> Result<&mut Rr3UartConn, Rr3HalError> {
        self.conn.as_mut().ok_or(Rr3HalError::Busy)
    }
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! 连接建立期的注册与读线程守卫（批886 自 `conn.rs` 按职责拆出）：注册握手、
//! reader 句柄的失败收尾（置 stop + shutdown 解阻塞读再 join）与析构语义。
//! 连接主体只管帧/时基/收口，不必翻过这段启动期状态机。

use super::*;
/// 连接失败收尾：置 stop + shutdown 解 reader 的阻塞读，再 join。
/// 只置 stop（旧写法）不关 socket 时 reader 仍卡在 read 上，join 会把
/// "注册超时"拖成永久挂死——启动路径必须可失败、可观测。
/// reader 收尾守卫（B9）：连接建立期持有 reader 句柄，失败路径可显式收掉；
/// 成功路径直接析构 = 线程继续跑（Drop 不 join，语义与拆分前一致）。
pub(super) struct Rr3ReaderGuard {
    inner: Arc<Rr3Inner>,
    handle: Option<JoinHandle<()>>,
}

impl Rr3ReaderGuard {
    pub(super) fn rr3_start(
        stream: UnixStream,
        inner: &Arc<Rr3Inner>,
        tx: mpsc::Sender<Rr3Frame>,
    ) -> Result<Self, String> {
        let inner_c = inner.clone();
        let mut sock = stream;
        let handle = std::thread::Builder::new()
            .name("rr3-bus-reader".into())
            .spawn(move || rr3_reader_loop(&mut sock, inner_c, tx))
            .map_err(|e| format!("起 reader 线程失败: {e}"))?;
        Ok(Self {
            inner: inner.clone(),
            handle: Some(handle),
        })
    }

    pub(super) fn rr3_abort(&mut self) {
        if let Some(h) = self.handle.take() {
            rr3_abort_reader(&self.inner, h);
        }
    }
}

/// 注册帧（B9 自连接体抽出）：注册前没有 task，按契约 src=0（"用户态不得自设"
/// 的客户端侧写法）；失败统一收 reader 并把错因上抛。
pub(super) fn rr3_register(
    inner: &Arc<Rr3Inner>,
    reader: &mut Rr3ReaderGuard,
    wire_manifest: &str,
    timeout: Duration,
) -> Result<u64, String> {
    let reply = inner
        .rr3_call_inner(
            0,
            "rr3.register",
            json!({"name": inner.name, "manifest": wire_manifest}),
            timeout,
        )
        .map_err(|e| {
            reader.rr3_abort();
            format!("注册失败: {e}")
        })?;
    let task = reply
        .get("src_task")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            reader.rr3_abort();
            "注册应答缺 result.src_task".to_string()
        })?;
    inner.task.store(task as _, Ordering::Relaxed);
    Ok(task)
}

fn rr3_abort_reader(inner: &Rr3Inner, reader: JoinHandle<()>) {
    inner.stop.store(true, Ordering::Relaxed);
    let _ = inner
        .sock
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .shutdown(std::net::Shutdown::Both);
    let _ = reader.join();
}

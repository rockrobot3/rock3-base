// SPDX-License-Identifier: Apache-2.0
//! 守护进程运行期设施（批894 自 `boot.rs` 按职责拆出）：日志落盘与回填、独占
//! 绑定与访问控制放行、运维计数持久化与落盘线程接线。装配链与启动摘要留在
//! `boot.rs`；本册只回答"取到端点所有权之后，进程靠什么留痕/记账"。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rr_ipc::Rr3UdsListener;

use crate::cli::RrdConfig;
use crate::registry::RrdRegistry;
use crate::{rr3_lock, rr3_log};
/// rrd 自身日志落盘（§17 运维留痕）：`<socket>.log/rrd.log` append——与 per-unit 文件
/// 同目录同派生单点。常持句柄：每行一次写、累计超 2MiB 单代轮转（`log/sink.rs`）；
/// 启动回填把崩溃前的文件尾置回环头，`rr3.ctl.logs` 重启后仍取得到崩溃前的最后若干行。
/// 成功一行点名落盘路径（批759），失败点名降级——两种结局都在开机横幅可见。
/// 打不开 = 点名退纯内存，观测通道故障降级、不放大成可用性故障（supervisor stderr
/// 回退 inherit 同一条纪律）。调用位置钉死在独占 bind **之后**（批609：共享取证面
/// 只由取得端点所有权的实例写）与 [`rr3_boot_announce`] **之前**：--profile 路径此刻
/// 环容量已定格（回填行数按真容量收）；--manifest 调试路径按 512 兜底收。
pub(super) fn rr3_daemon_logs(cfg: &RrdConfig) {
    match crate::rr3_log_sink_set(&cfg.socket) {
        // 成功点名落盘路径（批759）：崩溃取证面在哪，开机一行即见，不必先连
        // ctl.status 才知道（巢式路径由 sink 单点返回，调用方不拼第二份）。
        Ok(path) => rr3_log(&format!(
            "rrd 日志落盘: {}（2MiB 单代轮转；重启回填环）",
            path.display()
        )),
        Err(e) => rr3_log(&format!(
            "rrd 日志落盘不可用: {e} —— 运维留痕退纯内存（rr3.ctl.logs 仅本次启动的环）"
        )),
    }
    crate::rr3_log_backfill();
}

/// 独占绑定 + 访问控制放行（chmod 0o660/chgrp 属主组，尽力而为不拒启）。
/// 成功不在这里播报：监听行归 [`rr3_boot_announce`]，落盘通道开启后再打（批609）——
/// 次序即"取所有权 → 开共享取证面 → 播报"，被拒的第二实例一行都不进活实例日志。
pub(super) fn rr3_daemon_bind(cfg: &RrdConfig) -> Result<Rr3UdsListener, String> {
    let listener = Rr3UdsListener::rr3_bind_exclusive(&cfg.socket)
        .map_err(|e| format!("绑定 {} 失败: {e}", cfg.socket.display()))?;
    super::ctl::rr3_socket_acl_grant(&cfg.socket);
    Ok(listener)
}

/// 运维计数持久化：启动加载全表 → boots 自增 → 立即回写；无数据分区 = 内存账；
/// `RR3_DATA_DIR` 坏值（非 UTF-8）向上拒启，不静默回落缺省数据目录。
pub(super) fn rr3_daemon_counters(
    shared: &Arc<Mutex<RrdRegistry>>,
) -> Result<Option<PathBuf>, String> {
    let counters_path = crate::counters::rr3_counters_path()?;
    match &counters_path {
        Some(path) => {
            let (mut table, note) = crate::counters::rr3_counters_load(path);
            if let Some(n) = note {
                // 批775：note 现在也覆盖"部分键被跳过"（表非空），旧文案"按空表起账"
                // 在那个分支上就是假话。
                rr3_log(&format!("counters 启动加载异常（其余照常起账）: {n}"));
            }
            crate::counters::rr3_ctr_boot_bump(&mut table);
            rr3_lock(shared).rr3_reg_ctr_replace(table.clone());
            // 键数封面（可定位）：正常六模块远低于上界；逼近/超界说明历史异常键
            // 或故障模块换键，启动一行即见，不必等首拍心跳的拒键日志。
            let cap = crate::registry::RR3_CTR_KEY_CAP;
            if table.len() > cap {
                rr3_log(&format!(
                    "counters 启动加载 {} 键，已超上界 {cap}：新键将被拒（查历史异常键）",
                    table.len()
                ));
            } else {
                rr3_log(&format!(
                    "counters 启动加载 {} 键（上界 {cap}）",
                    table.len()
                ));
            }
            match crate::counters::rr3_counters_store(path, &table) {
                Ok(()) => rr3_log(&format!(
                    "counters 持久化已启用: {}（boots 自增已回写）",
                    path.display()
                )),
                Err(e) => rr3_log(&format!("counters 回写失败（心跳拍会自然重试）: {e}")),
            }
        }
        None => rr3_log(
            "counters 不持久化（无 RR3_DATA_DIR 且非 linux 缺省面）: 计数仅内存账，断电不保",
        ),
    }
    Ok(counters_path)
}

/// 计数持久化装配（R26 批W3）：路径判定 → 启动加载 → 合并写闸门 → 异步落盘线程 →
/// SIGTERM/SIGINT 强制 flush。env 只在启动解析一次，闸门全连接共享一份——每连接
/// 各持一份等于把窗口放大 N 连接倍；未启用持久化 = 落盘线程 None，闸门照建
/// （协议面不因存储缺席而分叉）。
/// 计数持久化装配产物：落盘线程投递口（None = 未启用持久化）+ 合并写闸门。
type Rr3CtrWire = (
    Option<std::sync::mpsc::SyncSender<()>>,
    Arc<Mutex<crate::counters::Rr3CountersGate>>,
);

pub(super) fn rr3_ctr_wire(
    shared: &Arc<Mutex<RrdRegistry>>,
    t0: Instant,
) -> Result<Rr3CtrWire, String> {
    let counters_path = rr3_daemon_counters(shared)?;
    let counters_gate = Arc::new(Mutex::new(crate::counters::Rr3CountersGate::rr3_new(
        crate::counters::rr3_flush_ms(),
        crate::counters::rr3_flush_max(),
    )));
    // 落盘执行面单线程（快照 + fsync + 回执 gate），心跳 reader 只投非阻塞信号；
    // 线程起不来也回 None 并点名（不回落同步写）。
    let ctr_store = counters_path.clone().and_then(|p| {
        crate::counters::rr3_ctr_store_spawn(shared.clone(), counters_gate.clone(), p, t0)
    });
    // 合并写窗口内未落盘的尾部计数靠关停路径兜底，缺了它 R26 的"最多丢 M 秒"
    // 只在断电时成立、正常关停会白丢。
    super::ctl::rr3_flush_on_term(shared.clone(), counters_path);
    Ok((ctr_store, counters_gate))
}

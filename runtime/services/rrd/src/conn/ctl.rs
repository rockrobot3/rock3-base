// SPDX-License-Identifier: Apache-2.0
//! 控制旁支面（自 `conn.rs` 抽出，批B12 件三）：`rr3.ctl.*` 一次性查询连接。
//!
//! ADR-0010 裁定 2/4：ctl 连接不注册、不进在册表、不受 watchdog 管——在册表是
//! "活的业务模块"的账本，运维探针不记账。一问一答即断，应答按对端**自报**的
//! `src_task` 回（rrd 尚未分配 task）。
//!
//! 判据原样搬移：方法派发、状态码映射、reboot 双重门、logs 参数 fail-closed
//! 逐字保留；写出口仍是父模块的单帧原子 `rr3_write`。

use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use super::*;

// 执行面按职责拆出（批1212，守 ⑯ 的 400 行管理档）：接线住本册、执行住子模块。
mod audit;
mod logs;
mod module;
mod ota;
mod reboot;

/// ctl 分派表的臂签名：`(ctx, params)` 入、应答体出。只有 logs/domain.set 用
/// params，其余臂忽略它以统一表型（臂内语义仍单点在各自函数）。
type Rr3CtlArm = fn(&Rr3ConnCtx, &Value) -> Result<Value, (Rr3StatusCode, String)>;
/// 分派表的表型：方法变体 → 臂（十三条 ctl 方法）。
type Rr3CtlTable = [(Rr3RpcMethod, Rr3CtlArm); 14];

/// ctl 分派表：键 = 方法变体（成员与 [`Rr3RpcMethod::is_ctl`] 白名单同源）。
/// 各臂判据单点在各自子模块：状态/计数/日志/OTA（含状态与恢复出厂）/重启/
/// 装配快照/契约审计/装配写口/配置三态；本表只接线。
fn rr3_ctl_arms() -> Rr3CtlTable {
    [
        (Rr3RpcMethod::CtlStatus, |ctx, _| rr3_ctl_status(ctx)),
        (Rr3RpcMethod::CtlHealth, |ctx, _| rr3_ctl_health(ctx)),
        (Rr3RpcMethod::CtlLogs, |_, p| logs::rr3_ctl_logs(p)),
        (Rr3RpcMethod::CtlCounters, |ctx, _| {
            Ok(json!({ "counters": rr3_lock(&ctx.shared).rr3_reg_counters() }))
        }),
        (Rr3RpcMethod::CtlOta, |ctx, p| ota::rr3_ctl_ota(ctx, p)),
        (Rr3RpcMethod::CtlReboot, |_, _| reboot::rr3_ctl_reboot()),
        (Rr3RpcMethod::CtlWiring, |_, _| {
            Ok(crate::assembly::rr3_assembly_json())
        }),
        (Rr3RpcMethod::CtlContracts, |_, _| {
            Ok(crate::contracts::rr3_contracts_json())
        }),
        (Rr3RpcMethod::CtlDomainSet, |_, p| {
            crate::domain_write::rr3_domain_write_run(p)
        }),
        (Rr3RpcMethod::CtlCfg, |_, _| {
            Ok(crate::cfg_read::rr3_cfg_read_json())
        }),
        (Rr3RpcMethod::CtlOtaStatus, |_, p| {
            ota::rr3_ctl_ota_status(p)
        }),
        (Rr3RpcMethod::CtlOtaFactory, |_, p| {
            ota::rr3_ctl_ota_factory(p)
        }),
        (Rr3RpcMethod::CtlModuleRestart, |ctx, p| {
            module::rr3_ctl_mod_restart(ctx, p)
        }),
        (Rr3RpcMethod::CtlOtaCheck, |_, p| ota::rr3_ctl_ota_check(p)),
    ]
}

/// 控制旁支（ADR-0010 裁定 2/4）：一次性查询连接，一问一答即断。
///
/// 不注册、不进在册表、不受 watchdog 管——在册表是"活的业务模块"的账本，运维探针
/// 不记账。返回值是握手收尾结论：正常完成回 `Rr3End::Quiet`（应答行是唯一审计行，
/// 不再多打一行"连接收尾"）；本路径不做死亡记账（`me` 尚不存在），连接随之关闭。
/// 应答按对端**自报**的 `src_task` 回（与注册期 `rr3_refuse` 同一口径——rrd 尚未分配 task）。
pub(super) fn rr3_serve_ctl(
    out: &Arc<Mutex<UnixStream>>,
    ctx: &Rr3ConnCtx,
    reported_task: u64,
    req: Rr3RpcRequest,
    cred: crate::supervisor::Rr3PeerCred,
) -> Rr3End {
    // S03-3：ctl 旁支独立再验一次对端身份（纵深防御）；写操作另查写授权 UID 集。
    // 先在锁内取数、锁外应答：与握手主路的锁纪律一致（持 shared 锁时不碰 out 锁）
    // 分派表键 = 方法变体（成员与 [`Rr3RpcMethod::is_ctl`] 白名单同源）。
    let allowed = crate::supervisor::rr3_allowed_uids();
    let write_allowed = crate::supervisor::rr3_ctl_write_uids();
    let auth = rr3_ctl_auth_check(&req.method, cred, allowed, &write_allowed);
    let denied = auth.is_err();
    let result = match auth {
        Ok(()) => rr3_ctl_call(ctx, &req),
        Err(e) => {
            rr3_log(&format!(
                "ctl 拒绝（uid={} pid={}）: {}",
                cred.uid, cred.pid, e.1
            ));
            Err(e)
        }
    };
    if rr3_ctl_is_write(&req.method) || denied {
        audit::rr3_audit_write(
            &ctx.log_dir,
            req.method.as_str(),
            cred.uid,
            cred.pid,
            &result,
        );
    }
    let payload = rr3_ctl_payload(req.id, &result);
    let sent = rr3_write(
        out,
        &rr3_out_frame(Rr3PayloadType::Response, reported_task, &payload),
    );
    // "已应答"只在写成功时成立（批618，与批613 转发日志同一纪律）：对端早退时
    // 写失败，旧文案会让读日志的人以为客户端拿到过这份快照。
    if sent {
        rr3_log(&format!(
            "ctl 查询 {} 已应答（dst={reported_task}），一次性连接收尾",
            req.method.as_str()
        ));
    } else {
        rr3_log(&format!(
            "ctl 查询 {} 应答写失败（dst={reported_task}），一次性连接收尾",
            req.method.as_str()
        ));
    }
    // 正常完成不再另写收尾行：上面的"已应答/写失败"是唯一审计行（批732）。
    Rr3End::Quiet
}

/// S03-3：ctl 身份门——所有 ctl 都要求 UID 在允许集；写操作（ota/reboot/domain.set）
/// 还要求 UID 在写授权集（`RR3_CTL_WRITE_UIDS`，未声明沿用允许集）。
pub(super) fn rr3_ctl_auth_check(
    method: &Rr3RpcMethod,
    cred: crate::supervisor::Rr3PeerCred,
    allowed: &BTreeSet<u32>,
    write_allowed: &BTreeSet<u32>,
) -> Result<(), (Rr3StatusCode, String)> {
    if !allowed.contains(&cred.uid) {
        return Err((
            Rr3StatusCode::Permission,
            format!(
                "对端 uid={} 不在允许 UID 集 {allowed:?}，拒绝 ctl 控制查询",
                cred.uid
            ),
        ));
    }
    if rr3_ctl_is_write(method) && !write_allowed.contains(&cred.uid) {
        return Err((
            Rr3StatusCode::Permission,
            format!(
                "ctl 写操作 {} 拒绝：对端 uid={} 不在写操作授权 UID 集 {write_allowed:?}",
                method.as_str(),
                cred.uid
            ),
        ));
    }
    Ok(())
}

pub(crate) use self::ota::rr3_ota_watch_start;

/// 写操作方法集（ota/ota.factory/module.restart/reboot/domain.set）：只放行写授权身份。
fn rr3_ctl_is_write(method: &Rr3RpcMethod) -> bool {
    matches!(
        method,
        Rr3RpcMethod::CtlOta
            | Rr3RpcMethod::CtlOtaFactory
            | Rr3RpcMethod::CtlModuleRestart
            | Rr3RpcMethod::CtlReboot
            | Rr3RpcMethod::CtlDomainSet
    )
}

/// 分派表查表 + 调用：未命中即拒（ctl 白名单外的请求到不了这里）。
fn rr3_ctl_call(ctx: &Rr3ConnCtx, req: &Rr3RpcRequest) -> Result<Value, (Rr3StatusCode, String)> {
    let arms = rr3_ctl_arms();
    match arms.iter().find(|(m, _)| *m == req.method) {
        Some((_, arm)) => arm(ctx, &req.params),
        // 到不了：握手只把 is_ctl 的请求分进来（解析器与分流判据同一真值）
        None => Err((
            Rr3StatusCode::Invalid,
            format!("ctl 连接只接受 rr3.ctl.*，收到 {}", req.method.as_str()),
        )),
    }
}

/// 应答体：Ok 出结果帧、Err 出错误帧。
fn rr3_ctl_payload(req_id: u64, result: &Result<Value, (Rr3StatusCode, String)>) -> Vec<u8> {
    match result {
        Ok(v) => rr3_rpc_build_result(req_id, v),
        Err((code, msg)) => rr3_rpc_build_error(req_id, *code, msg),
    }
}

/// ctl.status 读面：在册模块快照 + 越权发布/慢消费者/拒心跳计数（锁内取数、锁外组 JSON）。
fn rr3_ctl_status(ctx: &Rr3ConnCtx) -> Result<Value, (Rr3StatusCode, String)> {
    let (modules, denied, fan_dropped) = {
        let g = rr3_lock(&ctx.shared);
        (
            g.rr3_reg_snapshot()
                .into_iter()
                .map(|(name, task, phase)| {
                    json!({"name": name, "task": task, "phase": phase.as_str()})
                })
                .collect::<Vec<Value>>(),
            g.rr3_reg_denied(),
            g.rr3_reg_fan_dropped(),
        )
    };
    let sink = crate::rr3_log_sink_info();
    // 计数落盘故障面（批610）：三态 `ctr_store` 只说线程在不在位，写盘长期失败
    // 时它照报 on；连续失败次数与最近错误在这里给"在位但写不进去"的判据。
    let (ctr_fails, ctr_err) = crate::counters::rr3_ctr_fault();
    // 欠账三格（批1212）：计划 / 活 / 待启取自 supervisor 每拍写入的只读快照——
    // 与周期摘要行同一份事实。此前这三格只在日志里，手上有总线的人反而看不到
    // "现在欠着什么计划"。
    let (sup_jobs, sup_alive, sup_due) = crate::supervisor::counts::rr3_sup_counts();
    Ok(json!({
        "modules": modules,
        "denied_publish": denied,
        "fan_dropped": fan_dropped,
        "fan_write_timeout": super::rr3_wr_timeouts(),
        "beat_rejected": super::beat::rr3_beat_rejects(),
        "sup_jobs": sup_jobs,
        "sup_alive": sup_alive,
        "sup_due": sup_due,
        "log_sink": sink.state,
        "log_sink_path": sink.path.map(|p| p.display().to_string()),
        "log_sink_max_us": sink.max_us,
        "log_sink_slow": sink.slow,
        "ctr_store": crate::counters::rr3_ctr_store_state(),
        "ctr_store_fails": ctr_fails,
        "ctr_store_err": ctr_err,
        "ota_watch": ota::rr3_ota_watch_json(),
        "boot": crate::rr3_boot_summary_get(),
    }))
}

/// ctl.health 读面：心跳健康快照（watchdog 判活的输入）+ 降级原因
/// （模块 / 类别 / 点名文案；未定格的后门路径为 null，不造假值）。
fn rr3_ctl_health(ctx: &Rr3ConnCtx) -> Result<Value, (Rr3StatusCode, String)> {
    let rows = {
        let g = rr3_lock(&ctx.shared);
        g.rr3_reg_health(ctx.rr3_ctx_now_ms())
    };
    let exhausted: Vec<String> = rows
        .iter()
        .filter(|r| r.restart_exhausted)
        .map(|r| r.name.clone())
        .collect();
    let modules = rows
        .into_iter()
        .map(|r| {
            json!({
                "name": r.name, "task": r.src_task, "phase": r.phase.as_str(),
                "heartbeat_ms": r.heartbeat_ms, "watchdog_ms": r.watchdog_ms,
                "since_beat_ms": r.since_beat_ms, "boot_ms": r.boot_ms,
                "beat_peak_ms": r.beat_peak_ms,
                "fan_dropped": r.fan_dropped,
                "crash_streak": r.crash_streak,
                "restart_exhausted": r.restart_exhausted,
            })
        })
        .collect::<Vec<Value>>();
    Ok(json!({
        "modules": modules,
        "restart_exhausted": exhausted,
        "watchdog_overruns": crate::daemon::rr3_wd_overruns(),
        "degraded": crate::rr3_degrade_get(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 分派表与 ctl 白名单同集：表键全是 ctl、白名单每条都在表里、无重复键。
    /// 只加白名单而忘了表时，运行期会落到 None 臂并回"只接受 rr3.ctl.*"——对真正的
    /// ctl 方法全是假话；本用例让这种漂移在单测就红。
    #[test]
    fn ctl_table_covers() {
        let arms = rr3_ctl_arms();
        assert!(arms.iter().all(|(m, _)| m.is_ctl()), "表内出现非 ctl 方法");
        for m in crate::rpc::RR3_CTL_METHODS {
            assert!(arms.iter().any(|(k, _)| *k == m), "分派表缺 {m:?}");
        }
        let mut keys: Vec<&str> = arms.iter().map(|(m, _)| m.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), arms.len(), "分派表不得有重复键");
    }

    /// reboot 解锁环境裁决：未设/非 1 保持锁定；坏 UTF-8 点名拒（不静默当未设）。
    #[test]
    fn reboot_env_bad_named() {
        use std::ffi::OsString;
        assert!(super::reboot::rr3_reboot_env(None).unwrap().is_none());
        assert!(super::reboot::rr3_reboot_env(Some(OsString::from("1")))
            .unwrap()
            .is_some());
        assert!(super::reboot::rr3_reboot_env(Some(OsString::from("0")))
            .unwrap()
            .is_none());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let e =
                super::reboot::rr3_reboot_env(Some(OsString::from_vec(vec![0xff]))).unwrap_err();
            assert!(e.contains("RR3_REBOOT_OK") && e.contains("非 UTF-8"), "{e}");
        }
    }

    /// 应答体两分支的线形：Ok 出 `result` 信封、Err 出 `error` 信封，id 原样回传。
    /// e2e 只覆盖"臂成功"与"参数坏形被拒"两路；ctl 臂自身的 Err（如 logs 超帽）
    /// 线上难构造——这里直接钉构造器，两个 builders 被对调时单测即红。
    #[test]
    fn ctl_payload_shapes() {
        let ok = rr3_ctl_payload(7, &Ok(json!({"n": 1})));
        let v: Value = serde_json::from_slice(&ok).expect("Ok 应答须是合法 JSON");
        assert_eq!(v["id"], 7, "id 须原样回传");
        assert_eq!(v["result"]["n"], 1, "Ok 须走 result 信封");
        assert!(v.get("error").is_none(), "Ok 不得带 error 键");
        let err = rr3_ctl_payload(9, &Err((Rr3StatusCode::Invalid, "坏形".to_string())));
        let v: Value = serde_json::from_slice(&err).expect("Err 应答须是合法 JSON");
        assert_eq!(v["id"], 9, "id 须原样回传");
        assert_eq!(
            v["error"]["code"],
            Rr3StatusCode::Invalid as i32,
            "Err 须走 error 信封且状态码原样"
        );
        assert_eq!(v["error"]["message"], "坏形", "错误文案须原样");
        assert!(v.get("result").is_none(), "Err 不得带 result 键");
    }
}

// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota.status` 读面（R4-b ota_status）：当前槽/版本/升级可用性/回滚链状态。
//!
//! 只读不写：引导配置、内核 cmdline 与 U-Boot env 三源各自独立取数，单源不可得
//! 按源回报 `ok:false + error`，不造假值；路径由装配数据注入的受控目录前缀表
//! 定位（不硬编码装机路径），可显式传 bootconf/env/cmdline 并用同一受控表核验。

use std::path::{Path, PathBuf};

use rr_ipc::Rr3StatusCode;
use rr_ota::bootenv::Rr3BootEnv;
use rr_ota::Rr3Slot;
use serde_json::{json, Value};

use super::trust::Rr3OtaTrust;

type Rr3OtaRes<T> = Result<T, (Rr3StatusCode, String)>;

/// 可显式传入的路径参数键（与受控目录前缀表键同词）。
const RR3_STATUS_KEYS: [&str; 3] = ["bootconf", "env", "cmdline"];
/// 状态读面单文件上界（64 KiB）：引导配置/env 配置/cmdline 都是行级短文本。
const RR3_STATUS_MAX: u64 = 64 * 1024;

/// `ctl.ota.status` 入口：按进程环境装配受控表后求值。
pub(super) fn rr3_ctl_ota_status(params: &Value) -> Rr3OtaRes<Value> {
    rr3_ota_status_with(params, &Rr3OtaTrust::rr3_from_env())
}

/// 单源取数结果：路径（定位到的或显式给的）+ 值或错因。
struct Rr3Src<T> {
    path: Option<PathBuf>,
    got: Option<T>,
    error: Option<String>,
}

impl<T> Rr3Src<T> {
    fn rr3_json(&self) -> Value {
        let (ok, err) = match (&self.got, &self.error) {
            (Some(_), _) => (true, Value::Null),
            (None, Some(e)) => (false, json!(e)),
            (None, None) => (false, json!("受控目录前缀表内未定位到候选文件")),
        };
        json!({
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "ok": ok,
            "error": err,
        })
    }
}

/// 参数面：只收 bootconf/env/cmdline（可选字符串，走受控目录前缀表核验）。
fn rr3_status_args(
    params: &Value,
    trust: &Rr3OtaTrust,
) -> Rr3OtaRes<(Option<PathBuf>, Option<PathBuf>, Option<PathBuf>)> {
    if params.is_null() {
        return Ok((None, None, None));
    }
    let Some(obj) = params.as_object() else {
        return Err((
            Rr3StatusCode::Invalid,
            "ota.status 参数须为对象（可空）".into(),
        ));
    };
    for k in obj.keys() {
        if !RR3_STATUS_KEYS.contains(&k.as_str()) {
            return Err((
                Rr3StatusCode::Invalid,
                format!("ota.status 未知参数键 {k}（在册：bootconf/env/cmdline）"),
            ));
        }
    }
    let mut out: [Option<PathBuf>; 3] = [None, None, None];
    for (i, key) in RR3_STATUS_KEYS.iter().enumerate() {
        let Some(v) = obj.get(*key) else {
            continue;
        };
        let raw = v.as_str().ok_or_else(|| {
            (
                Rr3StatusCode::Invalid,
                format!("ota.status 参数 {key} 须为字符串"),
            )
        })?;
        out[i] = Some(trust.rr3_path_resolve(key, raw)?);
    }
    let [b, e, c] = out;
    Ok((b, e, c))
}

/// 受控目录前缀下按候选名顺序定位首个普通文件。
fn rr3_find_under(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for d in dirs {
        for n in names {
            let p = d.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 读文本文件并判槽（bootconf / cmdline 共用同一读取入口与上界）。
fn rr3_read_slot(path: &Path, is_bootconf: bool) -> Result<Rr3Slot, String> {
    let text = rr_ipc::read::rr3_text_read(path, RR3_STATUS_MAX)
        .map_err(|e| format!("读 {} 失败：{e}", path.display()))?;
    if is_bootconf {
        rr_ota::bootconf::rr3_bootconf_slot(&text)
    } else {
        rr_ota::bootconf::rr3_cmdline_slot(&text)
    }
}

/// 读 env 配置并整区读出：多副本布局未支持，如实拒判不猜。
fn rr3_read_env(path: &Path) -> Result<Rr3BootEnv, String> {
    let text = rr_ipc::read::rr3_text_read(path, RR3_STATUS_MAX)
        .map_err(|e| format!("读 env 配置 {} 失败：{e}", path.display()))?;
    let mut devs =
        rr_ota::bootenv::rr3_env_cfg_parse(&text).map_err(|e| format!("env 配置非法：{e}"))?;
    if devs.len() > 1 {
        return Err(format!(
            "env 配置共 {} 条（多副本布局未支持，拒判）",
            devs.len()
        ));
    }
    rr_ota::bootenv::rr3_env_read(&devs.remove(0)).map_err(|e| format!("读 env 区失败：{e}"))
}

/// 单源取数包装：无路径给空源，有路径但读失败记错因（不抛到整体）。
fn rr3_probe<T>(path: Option<PathBuf>, read: impl FnOnce(&Path) -> Result<T, String>) -> Rr3Src<T> {
    let Some(p) = path else {
        return Rr3Src {
            path: None,
            got: None,
            error: None,
        };
    };
    match read(&p) {
        Ok(v) => Rr3Src {
            path: Some(p),
            got: Some(v),
            error: None,
        },
        Err(e) => Rr3Src {
            path: Some(p),
            got: None,
            error: Some(e),
        },
    }
}

/// 回滚链状态：env 可读时按四变量判 armed/idle，不可读记 unknown。
fn rr3_rollback_json(env: Option<&Rr3BootEnv>) -> Value {
    let Some(env) = env else {
        return json!({
            "state": "unknown", "armed": false, "pending_confirm": false,
            "bootcount": null, "bootlimit": null, "altbootcmd": null,
        });
    };
    let armed = env.rr3_env_get("upgrade_available") == Some("1");
    let bootcount = env
        .rr3_env_get("bootcount")
        .and_then(|s| s.parse::<u32>().ok());
    let bootlimit = env
        .rr3_env_get("bootlimit")
        .and_then(|s| s.parse::<u32>().ok());
    json!({
        "state": if armed { "armed" } else { "idle" },
        "armed": armed,
        "pending_confirm": armed,
        "bootcount": bootcount,
        "bootlimit": bootlimit,
        "altbootcmd": env.rr3_env_get("altbootcmd"),
    })
}

/// 升级可用性阻塞清单：任一缺项都点名原因，空清单 = 可用。
fn rr3_blockers(
    trust: &Rr3OtaTrust,
    bootconf_ok: bool,
    env_ok: bool,
    cmdline_ok: bool,
    slot: Option<Rr3Slot>,
) -> Vec<&'static str> {
    let checks: [(&str, bool); 6] = [
        ("引导配置不可得（bootconf）", !bootconf_ok),
        ("U-Boot env 不可得（env）", !env_ok),
        ("内核 cmdline 不可得（cmdline）", !cmdline_ok),
        (
            "url host 允许表为空（RR3_OTA_TRUST_HOSTS 未注入）",
            trust.hosts.is_empty(),
        ),
        (
            "公钥目录表为空（RR3_OTA_TRUST_KEYS 未注入）",
            trust.keys.is_empty(),
        ),
        (
            "槽位设备表为空（RR3_OTA_TRUST_SLOT_DEV 未注入）",
            trust.slot_dev.is_empty(),
        ),
    ];
    let mut out: Vec<&'static str> = checks
        .iter()
        .filter(|(_, miss)| *miss)
        .map(|(msg, _)| *msg)
        .collect();
    if slot == Some(Rr3Slot::Factory) {
        out.push("当前槽为 rr_factory（出厂引导），需先切回 rr_a/rr_b 再升级");
    }
    out
}

/// 状态求值（测试可注入受控表，不依赖进程环境）。
pub(super) fn rr3_ota_status_with(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Value> {
    let (b_arg, e_arg, c_arg) = rr3_status_args(params, trust)?;
    let b_path = b_arg.or_else(|| {
        rr3_find_under(
            &trust.bootconf,
            &["extlinux.conf", "extlinux/extlinux.conf"],
        )
    });
    let e_path = e_arg.or_else(|| rr3_find_under(&trust.env, &["fw_env.config"]));
    let c_path = c_arg.or_else(|| rr3_find_under(&trust.cmdline, &["cmdline"]));

    let b_src = rr3_probe(b_path, |p| rr3_read_slot(p, true));
    let c_src = rr3_probe(c_path, |p| rr3_read_slot(p, false));
    let e_src = rr3_probe(e_path, rr3_read_env);

    let slot = c_src.got.or(b_src.got);
    let slot_source = if c_src.got.is_some() {
        json!("cmdline")
    } else if b_src.got.is_some() {
        json!("bootconf")
    } else {
        Value::Null
    };
    let blockers = rr3_blockers(
        trust,
        b_src.got.is_some(),
        e_src.got.is_some(),
        c_src.got.is_some(),
        slot,
    );
    Ok(json!({
        "version": rr_ipc::rr3_build_version(),
        "slot": slot.map(Rr3Slot::rr3_slot_label),
        "slot_peer": slot.map(|s| s.rr3_slot_peer().rr3_slot_label()),
        "slot_source": slot_source,
        "bootconf_slot": b_src.got.map(Rr3Slot::rr3_slot_label),
        "upgrade_available": blockers.is_empty(),
        "upgrade_blockers": blockers,
        "rollback": rr3_rollback_json(e_src.got.as_ref()),
        "sources": {
            "bootconf": b_src.rr3_json(),
            "env": e_src.rr3_json(),
            "cmdline": c_src.rr3_json(),
        },
    }))
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 索引模式参数面（U2）：`--index-url/--channel` 分支拼装与互斥/通道门。
//!
//! 与显式 `url/version` 模式二选一（混给即拒）；四步升级路径/槽位/二选一/确认门
//! 与显式模式同源（复用父模块校验函数），不另立一套出口。

use serde_json::Value;

use super::trust::Rr3OtaTrust;
use super::{
    rr3_ota_allow, rr3_ota_err, rr3_ota_limit, rr3_ota_pair_chk, rr3_ota_pairs, rr3_ota_push,
    rr3_ota_slot, rr3_ota_str, Rr3OtaRes,
};

/// 索引模式必填项 → CLI flag 表（与显式 url/version 模式互斥）。
const RR3_OTA_IDX: [(&str, &str); 5] = [
    ("index_url", "--index-url"),
    ("channel", "--channel"),
    ("platform", "--platform"),
    ("board", "--board"),
    ("current_version", "--current-version"),
];

/// 四步升级路径必填项（两种模式共用）。
const RR3_OTA_PATH: [(&str, &str); 4] = [
    ("bootconf", "--bootconf"),
    ("env", "--env"),
    ("cmdline", "--cmdline"),
    ("altcmd", "--altcmd"),
];

/// 是否索引模式：出现 index_url 或 channel 任一键即入索引分支（成对与互斥在分支内判）。
pub(super) fn rr3_ota_idx_mode(params: &Value) -> bool {
    let has = |k: &str| !matches!(params.get(k), None | Some(Value::Null));
    has("index_url") || has("channel")
}

/// 索引模式通道门：必须在通道词表内（与 rr-ota 同一张表）。
fn rr3_ota_channel(params: &Value) -> Rr3OtaRes<String> {
    let ch = rr3_ota_str(params, "channel")?;
    if rr_ota::update_index::RR3_INDEX_CHANNELS.contains(&ch.as_str()) {
        return Ok(ch);
    }
    Err(rr3_ota_err(format!(
        "ota 参数 channel {ch} 不在通道词表（在册：{}）",
        rr_ota::update_index::RR3_INDEX_CHANNELS.join("/")
    )))
}

/// 索引模式参数拼装：index-url/channel/目标身份/当前版本 + 四步升级参数（无 url/version）。
pub(super) fn rr3_ota_idx_args(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Vec<String>> {
    if !matches!(params.get("url"), None | Some(Value::Null))
        || !matches!(params.get("version"), None | Some(Value::Null))
    {
        return Err(rr3_ota_err(
            "ota 索引模式与 url/version 互斥（二选一，不得混给）",
        ));
    }
    if rr3_ota_allow(params)? {
        return Err(rr3_ota_err(
            "ota 索引模式不支持 allow_downgrade（降级走显式 url/version 模式）",
        ));
    }
    rr3_ota_channel(params)?;
    let mut args = vec!["online-upgrade".to_string()];
    args.extend(rr3_ota_pairs(params, &RR3_OTA_IDX, trust)?);
    args.extend(rr3_ota_pairs(params, &RR3_OTA_PATH, trust)?);
    rr3_ota_pair_chk(&mut args, params, "pub", "pub_dir", trust)?;
    rr3_ota_push(&mut args, "--slot", rr3_ota_slot(params)?);
    rr3_ota_pair_chk(&mut args, params, "slot_dev", "dev_dir", trust)?;
    rr3_ota_limit(&mut args, params)?;
    args.push("--confirm".to_string());
    Ok(args)
}

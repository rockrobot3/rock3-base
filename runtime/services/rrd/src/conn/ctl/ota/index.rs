// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 索引模式参数面（U2）：`--index-url/--channel` 分支拼装与互斥/通道门。
//!
//! 与显式 `url/version` 模式二选一（混给即拒）；四步升级路径/槽位/二选一/确认门
//! 与显式模式同源（复用父模块校验函数），不另立一套出口。

use serde_json::Value;

use super::trust::Rr3OtaTrust;
use super::{rr3_ota_allow, rr3_ota_err, rr3_ota_pairs, rr3_ota_tail, Rr3OtaRes};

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
    ["index_url", "channel"]
        .into_iter()
        .any(|k| !matches!(params.get(k), None | Some(Value::Null)))
}

/// 索引模式互斥门：禁显式 url/version 混给、禁 allow_downgrade（降级走显式模式）。
fn rr3_ota_idx_pre(params: &Value) -> Rr3OtaRes<()> {
    let mixed = ["url", "version"]
        .into_iter()
        .any(|k| !matches!(params.get(k), None | Some(Value::Null)));
    let checks = [
        (mixed, "ota 索引模式与 url/version 互斥（二选一，不得混给）"),
        (
            rr3_ota_allow(params)?,
            "ota 索引模式不支持 allow_downgrade（降级走显式 url/version 模式）",
        ),
    ];
    checks
        .iter()
        .find(|(bad, _)| *bad)
        .map_or(Ok(()), |(_, msg)| Err(rr3_ota_err(*msg)))
}

/// 索引模式必填对：channel 词表门 + 索引必填表 + 四步升级路径表。
fn rr3_ota_idx_pairs(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Vec<String>> {
    let mut out = Vec::new();
    out.extend(rr3_ota_pairs(params, &RR3_OTA_IDX, trust)?);
    out.extend(rr3_ota_pairs(params, &RR3_OTA_PATH, trust)?);
    Ok(out)
}

/// 索引模式参数拼装：index-url/channel/目标身份/当前版本 + 四步升级参数（无 url/version）。
pub(super) fn rr3_ota_idx_args(params: &Value, trust: &Rr3OtaTrust) -> Rr3OtaRes<Vec<String>> {
    rr3_ota_idx_pre(params)?;
    let mut args = vec!["online-upgrade".to_string()];
    args.extend(rr3_ota_idx_pairs(params, trust)?);
    rr3_ota_tail(&mut args, params, trust)?;
    Ok(args)
}

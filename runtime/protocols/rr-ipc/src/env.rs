// SPDX-License-Identifier: Apache-2.0
//! 环境变量 UTF-8 裁决（S49-228）：全仓单一读点，跨 crate 同形 helper 收口。
//! 未设 → `Ok(None)`；已设但非 UTF-8 → 点名 `Err`（不静默当未设：坏值当缺席
//! 会落缺省/占位而现场不知是注入编码问题）。

use alloc::format;
use alloc::string::String;

/// 环境变量文本裁决（单一读点）：非 UTF-8 点名拒，不静默当未设。
pub fn rr3_env_utf8(name: &str, raw: Option<std::ffi::OsString>) -> Result<Option<String>, String> {
    let Some(os) = raw else {
        return Ok(None);
    };
    os.into_string()
        .map(Some)
        .map_err(|_| format!("环境变量 {name} 已设置但非 UTF-8（拒绝当未设）"))
}

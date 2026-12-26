// SPDX-License-Identifier: Apache-2.0
//! [hardware] 段解读：可选的非引脚键，值只收字符串或整数标量。

use std::collections::BTreeMap;

use super::rr3_ident_ok;

/// [hardware]：可选段（纯 sim/无硬件格形态可以不给）。每键非空、值必须是
/// 字符串或整数标量（整数按十进制字符串化——rr-hal 描述符解析端全按字符串
/// 收）；布尔/浮点/数组/表逐条点名，一条不静默放行。
pub(super) fn rr3_hardware_parse(
    root: &toml::Value,
    errs: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut hardware = BTreeMap::new();
    let Some(raw) = root.get("hardware") else {
        return hardware;
    };
    let Some(t) = raw.as_table() else {
        errs.push(format!(
            "[hardware] 须为表（物理绑定键 → 标量值），收到 {raw}"
        ));
        return hardware;
    };
    rr3_hardware_rows(t, &mut hardware, errs);
    hardware
}

/// 逐键收册：空键/非法字符键点名，值只收字符串/整数标量（整数十进制字符串化）。
fn rr3_hardware_rows(
    t: &toml::Table,
    hardware: &mut BTreeMap<String, String>,
    errs: &mut Vec<String>,
) {
    for (k, v) in t {
        if let Some(why) = rr3_hw_key_err(k) {
            errs.push(why);
            continue;
        }
        match v {
            toml::Value::String(s) => {
                hardware.insert(k.clone(), s.clone());
            }
            toml::Value::Integer(i) => {
                hardware.insert(k.clone(), i.to_string());
            }
            other => errs.push(format!(
                "hardware.{k} 应为字符串或整数标量（物理绑定值），收到 {other:?}"
            )),
        }
    }
}

/// [hardware] 键的文件名/TOML 裸键安全集：键由 `rr3_bindings_text` 原样拼进
/// 描述符文本，带空白/引号/换行会撕开键值行。空串与非法字符各点名一条。
fn rr3_hw_key_err(k: &str) -> Option<String> {
    if k.is_empty() {
        return Some("[hardware] 键不得为空串".to_string());
    }
    if rr3_ident_ok(k) {
        return None;
    }
    Some(format!(
        "[hardware] 键 {k:?} 含非法字符（只允许字母数字与 -_；键原样序列化进 RR3_HAL_BINDINGS 描述符）"
    ))
}

// SPDX-License-Identifier: Apache-2.0
//! 数值型环境变量解析单点：未设/空串走缺省不留痕；非法值回落缺省并留痕点名
//! （同全仓「配置钳位留痕」口径：半有效的配置比报错更隐蔽）。

use std::fmt::Display;
use std::str::FromStr;

/// 读数值型 env：未设直接回缺省；非法值回落缺省并在日志环点名键名、原值与缺省。
pub(crate) fn rr3_env_num<T: FromStr + Copy + Display>(var: &str, default: T) -> T {
    let Ok(raw) = std::env::var(var) else {
        return default;
    };
    match raw.trim().parse::<T>() {
        Ok(v) => v,
        Err(_) => {
            crate::rr3_log(&format!("{var}={raw:?} 非法（非数值），回落缺省 {default}"));
            default
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 未设走缺省；非法值回落缺省并留痕点名键名与原值；合法值去空白直取。
    #[test]
    fn env_num_fallback_note() {
        let var = "RR3_TEST_ENV_NUM";
        std::env::remove_var(var);
        assert_eq!(rr3_env_num::<u64>(var, 7), 7, "未设走缺省");
        std::env::set_var(var, "abc");
        assert_eq!(rr3_env_num::<u64>(var, 7), 7, "非法回落缺省");
        let lines = crate::rr3_log_query(var, 1);
        assert!(
            lines.iter().any(|l| l.contains("非法") && l.contains("7")),
            "非法值须留痕点名: {lines:?}"
        );
        std::env::set_var(var, " 42 ");
        assert_eq!(rr3_env_num::<u64>(var, 7), 42, "合法值去空白直取");
        std::env::remove_var(var);
    }
}

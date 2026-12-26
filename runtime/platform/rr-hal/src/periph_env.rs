// SPDX-License-Identifier: Apache-2.0
//! 板外设/仿真档环境读口（S49-227）：跨平台单一裁决，不挂宿主档门。
//! 未设 → `Ok(None)`；非 UTF-8 → 点名 `Err`（不静默当未设：坏值当缺席会落
//! 缺省轴/波特/占位而现场不知是注入编码问题）。`esp32_uart` 重导出保持旧路径。

/// 桥面/sim 面 env 读口（单一裁决）。
pub fn rr3_periph_env(
    name: &str,
    raw: Option<std::ffi::OsString>,
) -> Result<Option<String>, String> {
    let Some(os) = raw else {
        return Ok(None);
    };
    os.into_string()
        .map(Some)
        .map_err(|_| format!("环境变量 {name} 已设置但非 UTF-8（拒绝当未设）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 桥面 env 裁决（S49-215）：未设 `Ok(None)`；非 UTF-8 点名 Err，不静默当未设。
    #[test]
    fn periph_env_bad_named() {
        assert_eq!(rr3_periph_env("RR3_HAL_PERIPH_AXIS", None), Ok(None));
        assert_eq!(
            rr3_periph_env("RR3_HAL_PERIPH_AXIS", Some("tilt".into())),
            Ok(Some("tilt".into()))
        );
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff]);
            let e = rr3_periph_env("RR3_HAL_PERIPH_AXIS", Some(bad)).unwrap_err();
            assert!(
                e.contains("RR3_HAL_PERIPH_AXIS") && e.contains("非 UTF-8"),
                "{e}"
            );
        }
    }
}

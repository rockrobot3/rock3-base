// SPDX-License-Identifier: Apache-2.0
//! ESP32 音频取证 tee（宿主读面）：原始字节流追加落盘、单文件上限与降级日志。
//! 自 `core.rs` 按职责拆出（守 ⑯ 400 管理档）；env 读取经 `rr3_periph_env` 单一裁决。

/// 取证 tee 开关 env（批N12 件二，批N10 件二定案"原始流 tee 双录板面/宿主读面"
/// 的**宿主读面**半边）：值＝落盘文件路径，设了即开——读线程把宿主从串口读到的
/// **原始字节流**（拆帧前镜像，含帧间残渣/线噪——批N10 件二病灶取证层）逐字节
/// 追加写入。默认关（未设/空＝无 fd 无文件）。板面半边由取证会话并行走板面
/// USB 口外部录，不进本件（flock 单消费者，宿主 fd 唯一，第二 opener fail-closed）。
pub(crate) const RR3_HAL_ESP32_TEE_ENV: &str = "RR3_HAL_ESP32_TEE";

/// tee 目标路径裁决（单一读点）：未设/空 → `Ok(None)`（关闭态零落盘）；
/// 非 UTF-8 → 点名 Err（不静默当未设，取证会话开着 tee 时无落盘须有提示）。
fn rr3_tee_env(raw: Option<std::ffi::OsString>) -> Result<Option<String>, String> {
    crate::periph_env::rr3_periph_env(RR3_HAL_ESP32_TEE_ENV, raw)
        .map(|v| v.filter(|p| !p.is_empty()))
}

/// tee 开口（读线程起点一次；断流重连**续写同一文件**——一次取证会话内的重连
/// 是同一原始流的中断续传，换文件会撕账）。env 未设/空 = `None`：关闭态零落盘
/// 由**构造面**保证（不 open 即无 fd 无文件，非运行期判断）。打开失败 = tee
/// 缺席（打一条不挡链路——tee 是观测面，不是链路面）。
pub(super) fn rr3_tee_open() -> Option<std::fs::File> {
    let path = rr3_tee_path()?;
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(f) => {
            eprintln!("rr-hal-esp32-audio: 取证 tee 开（原始流追加 → {path}）");
            Some(f)
        }
        Err(e) => {
            eprintln!("rr-hal-esp32-audio: 取证 tee 打开失败（tee 缺席，链路不受影响）: {e}");
            None
        }
    }
}

/// tee 目标路径：env 未设/空即无（关闭态零落盘）；坏 UTF-8 点名后按关闭。
fn rr3_tee_path() -> Option<String> {
    rr3_tee_env(std::env::var_os(RR3_HAL_ESP32_TEE_ENV)).unwrap_or_else(|e| {
        eprintln!("{e}，tee 按未设处理（关闭）");
        None
    })
}

/// tee 单文件上限（真板实录 2026-11-09）：取证开关被留在 systemd drop-in 里时，
/// 无界追加会填满宿主 tmpfs（实测 923MB 塞满 /tmp，直接阻断部署/OTA）。上限到点
/// 停 tee 并留一条日志——观测面降级，链路面不受影响。
pub(super) const RR3_TEE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// tee 写入面（单测锚点）：`sink = None`（tee 关）即 no-op 零副作用；打开时逐
/// 字节镜像追加。写失败 = 观测面降级（打一条后停 tee），**绝不反噬链路面**——
/// 音频链 fail-closed 纪律管的是链路判定，观测面降级不构成链路故障。
pub(super) fn rr3_tee_write(sink: &mut Option<std::fs::File>, bytes: &[u8]) {
    let Some(f) = sink.as_mut() else { return };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len + bytes.len() as u64 > RR3_TEE_MAX_BYTES {
        eprintln!(
            "rr-hal-esp32-audio: 取证 tee 达上限 {RR3_TEE_MAX_BYTES}B（tee 停用，链路不受影响）"
        );
        *sink = None;
        return;
    }
    use std::io::Write;
    if let Err(e) = f.write_all(bytes).and_then(|()| f.flush()) {
        eprintln!("rr-hal-esp32-audio: tee 写失败（tee 停用，链路不受影响）: {e}");
        *sink = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tee_env_bad_named() {
        use std::ffi::OsString;
        assert!(rr3_tee_env(None).unwrap().is_none());
        assert!(rr3_tee_env(Some(OsString::from(""))).unwrap().is_none());
        assert_eq!(
            rr3_tee_env(Some(OsString::from("/tmp/tee.bin")))
                .unwrap()
                .as_deref(),
            Some("/tmp/tee.bin")
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let e = rr3_tee_env(Some(OsString::from_vec(vec![0xff]))).unwrap_err();
            assert!(
                e.contains("RR3_HAL_ESP32_TEE") && e.contains("非 UTF-8"),
                "{e}"
            );
        }
    }
}

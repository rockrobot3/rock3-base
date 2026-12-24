// SPDX-License-Identifier: Apache-2.0
//! 引导环境区设备打开面：形态门、按偏移定位、读写打开（自 `bootenv.rs` 按职责抽出）。

use super::Rr3EnvDev;

/// 把已打开的设备档定位到 env 区偏移（读/写共用；失败点名路径与偏移）。
#[cfg(unix)]
pub(super) fn rr3_env_seek(mut f: std::fs::File, dev: &Rr3EnvDev) -> Result<std::fs::File, String> {
    use std::io::{Seek, SeekFrom};
    f.seek(SeekFrom::Start(dev.rr3_dev_offset()))
        .map(|_| f)
        .map_err(|e| {
            format!(
                "定位 {} 到 {} 失败：{e}",
                dev.rr3_dev_path(),
                dev.rr3_dev_offset()
            )
        })
}

/// 设备形态门：只收普通文件或块设备（FIFO/字符设备 open 会阻塞或误写）。
#[cfg(unix)]
fn rr3_env_form(dev: &Rr3EnvDev) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    let md = std::fs::metadata(dev.rr3_dev_path())
        .map_err(|e| format!("读 {} 形态失败：{e}", dev.rr3_dev_path()))?;
    let ft = md.file_type();
    if ft.is_file() | ft.is_block_device() {
        return Ok(());
    }
    Err(format!(
        "引导环境设备 {} 不是普通文件或块设备（拒绝打开，防 FIFO/字符设备阻塞或误写）",
        dev.rr3_dev_path()
    ))
}

/// 以读打开设备区并按偏移定位（失败点名路径与偏移）。
#[cfg(unix)]
pub(super) fn rr3_env_open_r(dev: &Rr3EnvDev) -> Result<std::fs::File, String> {
    rr3_env_form(dev)?;
    std::fs::OpenOptions::new()
        .read(true)
        .open(dev.rr3_dev_path())
        .map_err(|e| format!("打开 {} 失败：{e}", dev.rr3_dev_path()))
        .and_then(|f| rr3_env_seek(f, dev))
}

/// 以写打开设备区并按偏移定位（失败点名路径与偏移）。
#[cfg(unix)]
pub(super) fn rr3_env_open_w(dev: &Rr3EnvDev) -> Result<std::fs::File, String> {
    rr3_env_form(dev)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(dev.rr3_dev_path())
        .map_err(|e| format!("以写打开 {} 失败：{e}", dev.rr3_dev_path()))
        .and_then(|f| rr3_env_seek(f, dev))
}

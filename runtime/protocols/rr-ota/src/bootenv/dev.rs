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
/// 形制校验与打开共用同一 fd，无「先 metadata 再按路径 open」的 TOCTOU 窗。
#[cfg(unix)]
fn rr3_env_form(f: &std::fs::File, dev: &Rr3EnvDev) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    let md = f
        .metadata()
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

/// 打开设备区并按偏移定位（读/读写共用；`O_NOFOLLOW|O_NONBLOCK` 拒跟随与阻塞）。
#[cfg(unix)]
fn rr3_env_open(dev: &Rr3EnvDev, rw: bool) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut opt = std::fs::OpenOptions::new();
    opt.read(true);
    if rw {
        opt.write(true);
    }
    opt.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let f = opt.open(dev.rr3_dev_path()).map_err(|e| {
        format!(
            "打开 {} 失败：{e}（符号链接/非普通文件/块设备均拒，防阻塞或误写）",
            dev.rr3_dev_path()
        )
    })?;
    rr3_env_form(&f, dev)?;
    rr3_env_seek(f, dev)
}

/// 以读打开设备区并按偏移定位（失败点名路径与偏移）。
#[cfg(unix)]
pub(super) fn rr3_env_open_r(dev: &Rr3EnvDev) -> Result<std::fs::File, String> {
    rr3_env_open(dev, false)
}

/// 读写单 fd 打开（S49-454）：写入与回读核对同 inode，不再「写后按路径重开」。
#[cfg(unix)]
pub(super) fn rr3_env_open_rw(dev: &Rr3EnvDev) -> Result<std::fs::File, String> {
    rr3_env_open(dev, true)
}

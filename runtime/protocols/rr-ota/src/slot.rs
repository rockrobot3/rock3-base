// SPDX-License-Identifier: Apache-2.0
//! A/B 槽位设备探测与对侧槽整镜像写入（M6 主机面）。
//!
//! 范围：槽位目标解析（按 `/dev/disk/by-label/<label>` 目录或显式路径）、
//! 写入前门（只写对侧槽、拒绝 rr_factory、容量足、源镜像摘要一致）、流式写入、
//! fsync 落盘与整段回读摘要核对。引导配置改写与 U-Boot env 上膛不在此处，
//! 由 `rr3-ota-ctl upgrade` 按标准序（写槽 → 上膛 → 切引导）编排。
//!
//! 块设备与普通文件同码（主机测试用普通文件顶替块设备；非 unix 平台只接受
//! 普通文件，块设备判定在 `cfg(unix)` 下生效）。

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::sign::{self, Rr3OtaManifest};
use crate::Rr3Slot;

/// 槽位目标设备（已通过槽位词表与设备形态门）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3SlotDev {
    slot: Rr3Slot,
    path: PathBuf,
}

impl Rr3SlotDev {
    pub fn rr3_dev_slot(&self) -> Rr3Slot {
        self.slot
    }

    pub fn rr3_dev_path(&self) -> &Path {
        &self.path
    }
}

/// 按分区标签在 `dev_dir` 解析槽位设备（板上为 `/dev/disk/by-label`）。
pub fn rr3_slot_dev_resolve(slot: Rr3Slot, dev_dir: &Path) -> Result<Rr3SlotDev, String> {
    rr3_wslot_chk(slot)?;
    let path = dev_dir.join(slot.rr3_slot_label());
    rr3_slot_dev_at(slot, &path)
}

/// 显式槽位设备路径校验：只收 rr_a/rr_b，目标须为块设备或普通文件。
pub fn rr3_slot_dev_at(slot: Rr3Slot, path: &Path) -> Result<Rr3SlotDev, String> {
    rr3_wslot_chk(slot)?;
    let md =
        std::fs::metadata(path).map_err(|e| format!("槽位设备 {} 不可读：{e}", path.display()))?;
    rr3_kind_chk(path, &md)?;
    let canon = std::fs::canonicalize(path)
        .map_err(|e| format!("解析槽位设备 {} 失败：{e}", path.display()))?;
    Ok(Rr3SlotDev { slot, path: canon })
}

/// 写入目标槽位门：rr_factory 只读，只允许 A/B 槽作为写入目标。
fn rr3_wslot_chk(slot: Rr3Slot) -> Result<(), String> {
    if slot != Rr3Slot::Factory {
        return Ok(());
    }
    Err("拒绝写入 rr_factory：恢复出厂分区只读，不作为升级目标".into())
}

/// 目标形态门：普通文件或块设备；目录/字符设备/FIFO 等一律拒。
fn rr3_kind_chk(path: &Path, md: &std::fs::Metadata) -> Result<(), String> {
    if md.is_file() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if md.file_type().is_block_device() {
            return Ok(());
        }
    }
    Err(format!(
        "槽位目标 {} 不是块设备或普通文件（目录/字符设备/FIFO 等拒写）",
        path.display()
    ))
}

/// 活动槽门：只写当前运行槽的对侧；rr_factory 运行态拒绝升级。
fn rr3_active_chk(dev: &Rr3SlotDev, active: Rr3Slot) -> Result<(), String> {
    if active == Rr3Slot::Factory {
        return Err("当前运行槽为 rr_factory（恢复出厂态）——拒绝升级写槽".into());
    }
    if dev.slot == active {
        return Err(format!(
            "拒绝写入当前运行槽 {}（升级只写对侧槽 {}）",
            dev.slot.rr3_slot_label(),
            active.rr3_slot_peer().rr3_slot_label()
        ));
    }
    Ok(())
}

/// 对侧槽整镜像写入：源摘要门 → 容量门 → 流式写 + fsync → 回读摘要核对。
///
/// 先过 [`sign::rr3_image_check`] 再打开目标写句柄：坏包一个字节都不落槽。
/// 回读按 manifest 字节数与 SHA-256 独立核对（不靠写路径自证）。
pub fn rr3_slot_write(
    dev: &Rr3SlotDev,
    active: Rr3Slot,
    image: &Path,
    m: &Rr3OtaManifest<'_>,
) -> Result<u64, String> {
    rr3_wslot_chk(dev.slot)?;
    rr3_active_chk(dev, active)?;
    sign::rr3_image_check(image, m)?;
    let mut dst = rr3_dst_open(dev)?;
    rr3_cap_chk(dev, &mut dst, m.bytes)?;
    rr3_copy_img(image, &mut dst, m, dev)?;
    rr3_readback(dev, m)
}

/// 打开目标读写句柄并定位到槽起点（不截断、不新建）。
fn rr3_dst_open(dev: &Rr3SlotDev) -> Result<File, String> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&dev.path)
        .map_err(|e| format!("打开槽位设备 {} 失败：{e}", dev.path.display()))?;
    f.seek(SeekFrom::Start(0))
        .map_err(|e| format!("定位槽位设备 {} 到 0 失败：{e}", dev.path.display()))?;
    Ok(f)
}

/// 容量门：目标容量不得小于镜像声明字节数。
fn rr3_cap_chk(dev: &Rr3SlotDev, f: &mut File, need: u64) -> Result<(), String> {
    let cap = f
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("读取槽位设备 {} 容量失败：{e}", dev.path.display()))?;
    f.seek(SeekFrom::Start(0))
        .map_err(|e| format!("定位槽位设备 {} 到 0 失败：{e}", dev.path.display()))?;
    if cap < need {
        return Err(format!(
            "槽位设备 {} 容量不足（{cap}B < 镜像 {need}B）——拒写，目标未改动",
            dev.path.display()
        ));
    }
    Ok(())
}

/// 流式复制源镜像到槽位并 fsync；字节数超/缺声明值即点名失败。
fn rr3_copy_img(
    image: &Path,
    dst: &mut File,
    m: &Rr3OtaManifest<'_>,
    dev: &Rr3SlotDev,
) -> Result<(), String> {
    let mut src =
        File::open(image).map_err(|e| format!("打开源镜像 {} 失败：{e}", image.display()))?;
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|e| format!("读源镜像 {} 失败：{e}", image.display()))?;
        if n == 0 {
            break;
        }
        done = done
            .checked_add(n as u64)
            .ok_or_else(|| "镜像字节数溢出".to_string())?;
        if done > m.bytes {
            return Err(format!(
                "源镜像 {} 超出 manifest 声明字节数 {}——拒继续写",
                image.display(),
                m.bytes
            ));
        }
        dst.write_all(&buf[..n]).map_err(|e| {
            format!(
                "写槽位设备 {} 失败（已写 {done}B，目标槽未切引导）：{e}",
                dev.path.display()
            )
        })?;
    }
    if done != m.bytes {
        return Err(format!(
            "源镜像 {} 字节数不符（声明 {}，实读 {done}）",
            image.display(),
            m.bytes
        ));
    }
    dst.sync_all()
        .map_err(|e| format!("fsync 槽位设备 {} 失败：{e}", dev.path.display()))
}

/// 整段回读核对：按声明字节数读回算 SHA-256，不符点名首个差异无法定位时只给摘要。
fn rr3_readback(dev: &Rr3SlotDev, m: &Rr3OtaManifest<'_>) -> Result<u64, String> {
    let mut f = File::open(&dev.path)
        .map_err(|e| format!("回读打开槽位设备 {} 失败：{e}", dev.path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut got: u64 = 0;
    while got < m.bytes {
        let want = ((m.bytes - got) as usize).min(buf.len());
        let n = f
            .read(&mut buf[..want])
            .map_err(|e| format!("回读槽位设备 {} 失败：{e}", dev.path.display()))?;
        if n == 0 {
            return Err(format!(
                "槽位设备 {} 回读提前 EOF（已读 {got}B < 声明 {}B）",
                dev.path.display(),
                m.bytes
            ));
        }
        hasher.update(&buf[..n]);
        got += n as u64;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != m.sha256 {
        return Err(format!(
            "槽位设备 {} 回读 SHA-256 不符（期望 {}，实得 {}）——写入未按预期落盘，不报成功",
            dev.path.display(),
            sign::rr3_hex_encode(&m.sha256),
            sign::rr3_hex_encode(&digest)
        ));
    }
    Ok(m.bytes)
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: Apache-2.0
//! A/B 槽位设备探测与对侧槽整镜像写入（M6 主机面）。
//!
//! 范围：槽位目标解析（按 `/dev/disk/by-label/<label>` 目录或显式路径）、
//! 写入前门（只写对侧槽、拒绝 rr_factory、容量足、源镜像摘要一致）、流式写入、
//! fsync 落盘与整段回读摘要核对。引导配置改写与 U-Boot env 上膛不在此处，
//! 由 `rr3-ota-ctl upgrade` 按标准序（写槽 → 上膛 → 切引导）编排。
//!
//! 生产面只接受块设备（受控 dev_dir 下）；普通文件顶替仅限非生产构建 +
//! 显式测试旗标（`rr3_slot_dev_at_test(..., true)`），生产入口 `rr3_slot_dev_at`
//! 与 `rr3_slot_dev_resolve` 一律拒普通文件（非 unix 平台没有块设备形态，
//! 生产面同样拒写）。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::sign::{self, Rr3OtaManifest};
use crate::Rr3Slot;

mod dev;
use dev::*;

/// 槽位目标设备（已通过槽位词表与设备形态门）。
/// 持单次打开的句柄（S49-436）：形态/卷标核验与后续写入/回读共用同一打开对象，
/// 不再「核验按路径开一次、写入再按路径开一次」——路径被重指向时核验的是 A、
/// 写的是 B 的 TOCTOU 窗由此关闭（by-label 符号链接在打开时解析一次即定）。
#[derive(Debug)]
pub struct Rr3SlotDev {
    slot: Rr3Slot,
    path: PathBuf,
    file: File,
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
    rr3_slot_res_test(slot, dev_dir, false)
}

/// 显式槽位设备路径校验（生产面）：只收 rr_a/rr_b，目标须为块设备。
pub fn rr3_slot_dev_at(slot: Rr3Slot, path: &Path) -> Result<Rr3SlotDev, String> {
    rr3_slot_dev_at_test(slot, path, false)
}

/// 测试旗标入口：`allow_regular=true` 仅在非生产构建（debug）允许普通文件顶替块设备。
pub fn rr3_slot_res_test(
    slot: Rr3Slot,
    dev_dir: &Path,
    allow_regular: bool,
) -> Result<Rr3SlotDev, String> {
    let path = dev_dir.join(slot.rr3_slot_label());
    rr3_slot_dev_at_test(slot, &path, allow_regular)
}

/// 显式槽位设备路径校验（带测试旗标；生产面传 false 或非 debug 构建恒拒普通文件）。
pub fn rr3_slot_dev_at_test(
    slot: Rr3Slot,
    path: &Path,
    allow_regular: bool,
) -> Result<Rr3SlotDev, String> {
    rr3_wslot_chk(slot)?;
    let file = rr3_slot_open(path)?;
    rr3_slot_vet(slot, path, &file, allow_regular)?;
    Ok(Rr3SlotDev {
        slot,
        path: path.to_path_buf(),
        file,
    })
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
    rr3_active_chk(dev, active)?;
    sign::rr3_image_check(image, m)?;
    let mut dst = rr3_dst_open(dev)?;
    rr3_cap_chk(dev, &mut dst, m.bytes)?;
    rr3_copy_img(image, &mut dst, m, dev)?;
    rr3_readback(dev, m)
}

/// 取写入句柄并定位到槽起点（不截断、不新建）：克隆核验时已打开的句柄（S49-436），
/// 不再按路径重开——核验与写入同一打开对象。
fn rr3_dst_open(dev: &Rr3SlotDev) -> Result<File, String> {
    let mut f = dev
        .file
        .try_clone()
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

/// 源镜像同流摘要核对（S49-435）：复制流内现算的摘要须等于清单声明。
fn rr3_src_chk(image: &Path, m: &Rr3OtaManifest<'_>, got: &[u8; 32]) -> Result<(), String> {
    if got == &m.sha256 {
        return Ok(());
    }
    Err(format!(
        "源镜像 {} 在摘要校验后被替换（期望 {}，实得 {}）——目标槽已写入不可信字节且未切引导，可重试",
        image.display(),
        sign::rr3_hex_encode(&m.sha256),
        sign::rr3_hex_encode(got)
    ))
}

/// 流式搬运 + 同流摘要：源→槽位逐块写，边写边喂 Sha256；返回（摘要，实写字节）。
fn rr3_pipe_img(
    src: &mut (impl Read + ?Sized),
    image: &Path,
    dst: &mut File,
    dev: &Rr3SlotDev,
) -> Result<([u8; 32], u64), String> {
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut copied: u64 = 0;
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|e| format!("读源镜像 {} 失败：{e}", image.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(|e| {
            format!(
                "写槽位设备 {} 失败（目标槽未切引导）：{e}",
                dev.path.display()
            )
        })?;
        copied += n as u64;
    }
    Ok((h.finalize().into(), copied))
}

/// 流式复制源镜像到槽位并 fsync；按声明字节数设上界，短读即点名失败。
/// 复制同流喂 Sha256（S49-435）：摘要与落盘字节同源，校验后被替换的源在此拦下。
fn rr3_copy_img(
    image: &Path,
    dst: &mut File,
    m: &Rr3OtaManifest<'_>,
    dev: &Rr3SlotDev,
) -> Result<(), String> {
    let src = rr_ipc::read::rr3_open_regular(image)
        .map_err(|e| format!("打开源镜像 {} 失败：{e}", image.display()))?;
    let mut src = src.take(m.bytes);
    let (digest, copied) = rr3_pipe_img(&mut src, image, dst, dev)?;
    if copied != m.bytes {
        return Err(format!(
            "源镜像 {} 字节数不符（声明 {}，实读 {copied}）",
            image.display(),
            m.bytes
        ));
    }
    rr3_src_chk(image, m, &digest)?;
    dst.sync_all()
        .map_err(|e| format!("fsync 槽位设备 {} 失败：{e}", dev.path.display()))
}

/// 回读哈希汇：把读回字节流喂给 SHA-256（不缓冲整镜像，内存恒定）。
struct Rr3HashSink(Sha256);

impl Write for Rr3HashSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 整段回读核对：按声明字节数读回算 SHA-256，不符点名期望/实得摘要。
/// 回读走同一打开对象的克隆并先定位到 0（S49-436：写入与回读同 inode）。
fn rr3_readback(dev: &Rr3SlotDev, m: &Rr3OtaManifest<'_>) -> Result<u64, String> {
    let mut f = dev
        .file
        .try_clone()
        .map_err(|e| format!("回读打开槽位设备 {} 失败：{e}", dev.path.display()))?;
    f.seek(SeekFrom::Start(0))
        .map_err(|e| format!("回读定位槽位设备 {} 到 0 失败：{e}", dev.path.display()))?;
    let mut sink = Rr3HashSink(Sha256::new());
    let mut src = f.take(m.bytes);
    let got = std::io::copy(&mut src, &mut sink)
        .map_err(|e| format!("回读槽位设备 {} 失败：{e}", dev.path.display()))?;
    if got != m.bytes {
        return Err(format!(
            "槽位设备 {} 回读提前 EOF（已读 {got}B < 声明 {}B）",
            dev.path.display(),
            m.bytes
        ));
    }
    let digest: [u8; 32] = sink.0.finalize().into();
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

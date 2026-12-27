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

use std::ffi::OsString;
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
    let md =
        std::fs::metadata(path).map_err(|e| format!("槽位设备 {} 不可读：{e}", path.display()))?;
    rr3_kind_chk(path, &md, allow_regular && rr3_slot_test_build()?)?;
    rr3_blk_label(path, &md, slot)?;
    Ok(Rr3SlotDev {
        slot,
        path: path.to_path_buf(),
    })
}

/// 读块设备 ext4 超块卷标（offset 1024：s_magic@0x38=0xEF53，s_volume_name@0x78 16B）。
fn rr3_ext4_label(path: &Path) -> Result<String, String> {
    let mut f =
        File::open(path).map_err(|e| format!("读槽位卷标打开 {} 失败：{e}", path.display()))?;
    let mut sb = [0u8; 0x88];
    f.seek(SeekFrom::Start(1024))
        .and_then(|_| f.read_exact(&mut sb))
        .map_err(|e| format!("读槽位设备 {} ext4 超块失败：{e}", path.display()))?;
    let magic = u16::from_le_bytes([sb[0x38], sb[0x39]]);
    if magic != 0xEF53 {
        return Err(format!(
            "槽位设备 {} 超块魔数 {magic:#06x} 非 ext4（0xEF53）——疑似选错分区，拒写",
            path.display()
        ));
    }
    let raw = &sb[0x78..0x88];
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    Ok(String::from_utf8_lossy(&raw[..end]).into_owned())
}

/// 块设备才做卷标归属门（普通文件顶替仅测试面，跳过）。
fn rr3_blk_label(path: &Path, md: &std::fs::Metadata, slot: Rr3Slot) -> Result<(), String> {
    if !rr3_is_blk(md) {
        return Ok(());
    }
    rr3_label_chk(path, slot)
}

/// 槽位归属门：显式块设备卷标须与 `--slot` 一致（防占位分区号填错覆盖运行槽）。
fn rr3_label_chk(path: &Path, slot: Rr3Slot) -> Result<(), String> {
    let got = rr3_ext4_label(path)?;
    let want = slot.rr3_slot_label();
    if got == want {
        return Ok(());
    }
    Err(format!(
        "槽位设备 {} 卷标为 {got:?}，与 --slot {want} 不符（写错分区会覆盖另一槽；拒写，目标未改动）",
        path.display()
    ))
}

/// 写入目标槽位门：rr_factory 只读，只允许 A/B 槽作为写入目标。
fn rr3_wslot_chk(slot: Rr3Slot) -> Result<(), String> {
    if slot != Rr3Slot::Factory {
        return Ok(());
    }
    Err("拒绝写入 rr_factory：恢复出厂分区只读，不作为升级目标".into())
}

/// 测试构建旗标裁决（单一读点）：未设 → false；已设但非 UTF-8 → 点名拒
/// （不静默当未设，避免排障时看不出旗标为何未生效）。
fn rr3_slot_test_env(raw: Option<OsString>) -> Result<bool, String> {
    let Some(os) = raw else {
        return Ok(false);
    };
    let Some(s) = os.to_str() else {
        return Err("环境变量 RR3_OTA_TEST_ALLOW_REGULAR 已设置但非 UTF-8（拒绝当未设）".into());
    };
    Ok(s == "1")
}

/// 测试构建判定：单元测试构建、debug 构建，或发布构建下由部署侧/CI 显式注入
/// `RR3_OTA_TEST_ALLOW_REGULAR=1`（主机面冒烟用普通文件模拟槽位；rrd spawn 白名单
/// 不转发该变量，客户端无法经 ctl.ota 注入，生产缺省拒绝）。
fn rr3_slot_test_build() -> Result<bool, String> {
    if cfg!(test) | cfg!(debug_assertions) {
        return Ok(true);
    }
    rr3_slot_test_env(std::env::var_os("RR3_OTA_TEST_ALLOW_REGULAR"))
}

/// 块设备判定（非 unix 平台只有普通文件形态）。
#[cfg(unix)]
fn rr3_is_blk(md: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    md.file_type().is_block_device()
}

#[cfg(not(unix))]
fn rr3_is_blk(_md: &std::fs::Metadata) -> bool {
    false
}

/// 目标形态门：生产面只收块设备；普通文件仅非生产构建+显式测试旗标放行。
fn rr3_kind_chk(path: &Path, md: &std::fs::Metadata, allow_regular: bool) -> Result<(), String> {
    if rr3_is_blk(md) | (allow_regular & md.is_file()) {
        return Ok(());
    }
    if md.is_file() {
        return Err(format!(
            "槽位目标 {} 是普通文件：生产面只接受受控 dev_dir 下块设备（普通文件顶替仅限显式测试旗标+非生产构建）",
            path.display()
        ));
    }
    Err(format!(
        "槽位目标 {} 不是块设备（目录/字符设备/FIFO 等拒写）",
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
fn rr3_readback(dev: &Rr3SlotDev, m: &Rr3OtaManifest<'_>) -> Result<u64, String> {
    let f = File::open(&dev.path)
        .map_err(|e| format!("回读打开槽位设备 {} 失败：{e}", dev.path.display()))?;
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

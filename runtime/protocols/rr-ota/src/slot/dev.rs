// SPDX-License-Identifier: Apache-2.0
//! 槽位设备打开与归属核验（slot 子模块，S49-436 拆出）：单次打开句柄上的
//! 形态门（块设备/测试旗标普通文件）与 ext4 卷标归属门，供 `slot.rs` 校验与写入共用。

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::Rr3Slot;

/// 打开槽位设备（读写，unix 加 `O_NONBLOCK` 防 FIFO 阻塞）：单次打开即定对象。
pub(super) fn rr3_slot_open(path: &Path) -> Result<File, String> {
    let mut opt = OpenOptions::new();
    opt.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(libc::O_NONBLOCK);
    }
    opt.open(path).map_err(|e| rr3_open_err(path, &e))
}

/// 打开失败文案：目录（EISDIR）直接点名「不是块设备」，其余按不可读归因。
#[cfg(unix)]
fn rr3_open_err(path: &Path, e: &std::io::Error) -> String {
    if e.raw_os_error() == Some(libc::EISDIR) {
        return format!(
            "槽位目标 {} 不是块设备（目录/字符设备/FIFO 等拒写）",
            path.display()
        );
    }
    format!("槽位设备 {} 不可读：{e}", path.display())
}

#[cfg(not(unix))]
fn rr3_open_err(path: &Path, e: &std::io::Error) -> String {
    format!("槽位设备 {} 不可读：{e}", path.display())
}

/// 同一句柄上的形态门 + 卷标归属门（S49-436：校验对象即打开对象）。
pub(super) fn rr3_slot_vet(
    slot: Rr3Slot,
    path: &Path,
    file: &File,
    allow_regular: bool,
) -> Result<(), String> {
    let md = file
        .metadata()
        .map_err(|e| format!("槽位设备 {} 不可读：{e}", path.display()))?;
    rr3_kind_chk(path, &md, allow_regular && rr3_slot_test_build()?)?;
    rr3_blk_label(path, file, &md, slot)
}

/// 读块设备 ext4 超块卷标（offset 1024：s_magic@0x38=0xEF53，s_volume_name@0x78 16B）。
/// 走已打开句柄的克隆读超块（S49-436）：卷标核验对象与写入对象同一 inode。
pub(super) fn rr3_ext4_label(path: &Path, file: &File) -> Result<String, String> {
    let mut f = file
        .try_clone()
        .map_err(|e| format!("读槽位卷标克隆 {} 句柄失败：{e}", path.display()))?;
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
fn rr3_blk_label(
    path: &Path,
    file: &File,
    md: &std::fs::Metadata,
    slot: Rr3Slot,
) -> Result<(), String> {
    if !rr3_is_blk(md) {
        return Ok(());
    }
    rr3_label_chk(path, file, slot)
}

/// 槽位归属门：显式块设备卷标须与 `--slot` 一致（防占位分区号填错覆盖运行槽）。
pub(super) fn rr3_label_chk(path: &Path, file: &File, slot: Rr3Slot) -> Result<(), String> {
    let got = rr3_ext4_label(path, file)?;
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
pub(super) fn rr3_wslot_chk(slot: Rr3Slot) -> Result<(), String> {
    if slot != Rr3Slot::Factory {
        return Ok(());
    }
    Err("拒绝写入 rr_factory：恢复出厂分区只读，不作为升级目标".into())
}

/// 测试构建旗标裁决（单一读点）：未设 → false；已设但非 UTF-8 → 点名拒
/// （不静默当未设，避免排障时看不出旗标为何未生效）。
pub(super) fn rr3_slot_test_env(raw: Option<OsString>) -> Result<bool, String> {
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

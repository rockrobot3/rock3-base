// SPDX-License-Identifier: Apache-2.0
//! 活动槽真值来源校验（`upgrade_cmd` 子模块）：`--cmdline` 只接受
//! `/proc/cmdline` 或 root 属主、组/其他不可写的受保护只读文件；客户端传入
//! 任意文件（如 /tmp 下伪造 `root=LABEL=rr_a`）一律拒，拒因点名来源校验。

use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use rr_ota::bootconf;
use rr_ota::Rr3Slot;

use crate::args::rr3_fail;

use super::rr3_up_deny;

/// cmdline 读取上界（内核启动行很短，16 KiB 已远大于实际）。
const RR3_CMDLINE_MAX: u64 = 16 * 1024;

/// 活动槽来源校验：只收 `/proc/cmdline` 或 root 属主受保护只读文件；拒客户端任意文件。
/// 返回已打开句柄：校验与读取共用同一 fd（fstat 判形），校验后路径被换链/换档不会
/// 读穿到另一份内容（来源校验与内容读取之间无 TOCTOU 窗口）。
pub(super) fn rr3_up_cmdline_src(
    path: &Path,
    test_allow: bool,
) -> Result<std::fs::File, (String, ExitCode)> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if resolved == Path::new("/proc/cmdline") {
        return rr3_cmd_open(&resolved, path);
    }
    // test_allow 已由 rr3_up_test_flag 双重显式门控（显式命令行旗标 + 单元测试构建或
    // 部署侧注入 RR3_OTA_TEST_ALLOW_REGULAR=1；生产缺省为 false，客户端无法设置环境）。
    if test_allow {
        return rr3_cmd_open(&resolved, path);
    }
    if resolved.starts_with("/proc") || resolved.starts_with("/sys") {
        return Err(rr3_up_deny(format!(
            "cmdline 来源校验拒绝：{} 不是 /proc/cmdline（procfs/sysfs 其他条目不可信）",
            path.display()
        )));
    }
    let file = rr3_cmd_open(&resolved, path)?;
    rr3_up_cmdline_meta(&file, &resolved).map_err(rr3_up_deny)?;
    Ok(file)
}

/// 打开已解析路径（错误文案点名用户给的路径）。走公共形制门（S49-438）：
/// `O_NOFOLLOW|O_NONBLOCK` + 同 fd fstat 普通文件——FIFO 路径不再在 open 处阻塞
/// 挂死，符号链接不读穿（`/proc/cmdline` 为 procfs 普通文件，同一门放行）。
fn rr3_cmd_open(resolved: &Path, orig: &Path) -> Result<std::fs::File, (String, ExitCode)> {
    rr_ipc::read::rr3_open_regular(resolved)
        .map_err(|e| rr3_up_deny(format!("读 cmdline {} 失败：{e}", orig.display())))
}

#[cfg(unix)]
fn rr3_up_cmdline_meta(file: &std::fs::File, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let md = file
        .metadata()
        .map_err(|e| format!("cmdline 来源校验失败：{} 不可读（{e}）", path.display()))?;
    if !md.is_file() {
        return Err(format!(
            "cmdline 来源校验失败：{} 不是普通文件",
            path.display()
        ));
    }
    if md.uid() != 0 {
        return Err(format!(
            "cmdline 来源校验拒绝：{} 非 root 属主（uid={}），只接受 /proc/cmdline 或 root 属主受保护只读来源",
            path.display(),
            md.uid()
        ));
    }
    if md.mode() & 0o022 != 0 {
        return Err(format!(
            "cmdline 来源校验拒绝：{} 可被组/其他写（mode={:o}），不是受保护只读来源",
            path.display(),
            md.mode() & 0o777
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn rr3_up_cmdline_meta(_file: &std::fs::File, path: &Path) -> Result<(), String> {
    Err(format!(
        "cmdline 来源校验失败：{} 非 unix 平台只接受 /proc/cmdline",
        path.display()
    ))
}

/// 从已校验句柄读 cmdline（上界 + UTF-8 各自点名）。
fn rr3_cmd_read(file: std::fs::File, path: &Path) -> Result<String, (String, ExitCode)> {
    let mut buf = Vec::new();
    let mut src = file.take(RR3_CMDLINE_MAX + 1);
    src.read_to_end(&mut buf)
        .map_err(|e| rr3_fail(format!("读 cmdline {} 失败：{e}", path.display())))?;
    if buf.len() as u64 > RR3_CMDLINE_MAX {
        return Err(rr3_fail(format!(
            "cmdline {} 超过上界 {RR3_CMDLINE_MAX}B",
            path.display()
        )));
    }
    String::from_utf8(buf)
        .map_err(|e| rr3_fail(format!("cmdline {} 非 UTF-8：{e}", path.display())))
}

/// 读 cmdline 定运行槽（权威来源；先过来源校验，rr_factory 运行态由写槽门拒绝）。
pub(crate) fn rr3_up_active(path: &Path, test_allow: bool) -> Result<Rr3Slot, (String, ExitCode)> {
    let file = rr3_up_cmdline_src(path, test_allow)?;
    let text = rr3_cmd_read(file, path)?;
    bootconf::rr3_cmdline_slot(&text).map_err(rr3_up_deny)
}

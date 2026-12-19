// SPDX-License-Identifier: Apache-2.0
//! M6 升级编排子命令（标准序 1–4）：验签 → 定运行槽 → 写对侧槽+回读 →
//! 持 env 锁上膛 → 切引导配置。
//!
//! 任一步失败停在安全点并点名已完成项与未做项：写槽失败不碰 env/引导；
//! 上膛失败不切引导；切引导失败保留已上膛状态并给出可重试命令。全程持
//! fw_env.config 旁 `.lock` 跨进程锁，与 `rollback arm/ok` 单写者串行。

use std::path::Path;
use std::process::ExitCode;

use rr_ota::bootconf;
use rr_ota::bootenv;
use rr_ota::sign;
use rr_ota::slot;
use rr_ota::Rr3Slot;

use crate::args::{rr3_flag, rr3_opt_arg, rr3_use, rr3_val_arg};
use crate::bootconf_cmd::RR3_CFG_FILE_MAX;
use crate::sign_cmd::{rr3_check_pkg, rr3_verify_args, Rr3Checked};

/// cmdline 读取上界（内核启动行很短，16 KiB 已远大于实际）。
const RR3_CMDLINE_MAX: u64 = 16 * 1024;

/// upgrade 参数面（验签参数走 [`rr3_verify_args`] 复用，不另抄一份）。
pub(crate) struct Rr3UpArgs {
    slot: Rr3Slot,
    dev: slot::Rr3SlotDev,
    bootconf: String,
    env_cfg: String,
    cmdline: String,
    limit: u32,
    altcmd: String,
}

/// 抓取 `--slot`：在册标签映射槽位；不在册属用法错（exit 2）。
fn rr3_up_slot(args: &[String]) -> Result<Rr3Slot, (String, ExitCode)> {
    let raw =
        rr3_val_arg(args, "--slot", "upgrade 必须显式传 --slot <rr_a|rr_b>").map_err(rr3_use)?;
    crate::bootconf_cmd::rr3_slot_arg(&raw).map_err(rr3_use)
}

/// 槽位设备来源：`--slot-dev <路径>` 与 `--dev-dir <目录>` 二选一（不缺省）。
fn rr3_up_dev(args: &[String], slot: Rr3Slot) -> Result<slot::Rr3SlotDev, (String, ExitCode)> {
    let dev_path = rr3_opt_arg(args, "--slot-dev").map_err(rr3_use)?;
    let dev_dir = rr3_opt_arg(args, "--dev-dir").map_err(rr3_use)?;
    let res = if let (Some(p), None) = (&dev_path, &dev_dir) {
        slot::rr3_slot_dev_at(slot, Path::new(p))
    } else if let (None, Some(d)) = (&dev_path, &dev_dir) {
        slot::rr3_slot_dev_resolve(slot, Path::new(d))
    } else {
        return Err(rr3_use(
            "upgrade 的 --slot-dev 与 --dev-dir 必须二选一（显式设备路径，或按标签查目录）".into(),
        ));
    };
    res.map_err(rr3_up_deny)
}

/// 业务拒绝文案统一前缀（exit 1，区别于用法错 exit 2）。
fn rr3_up_deny(msg: String) -> (String, ExitCode) {
    (format!("拒绝升级：{msg}"), ExitCode::from(1))
}

/// `--limit` 参数读取（解析归 [`rr3_up_limit_num`]）。
fn rr3_up_limit(args: &[String]) -> Result<u32, (String, ExitCode)> {
    let raw = rr3_val_arg(args, "--limit", "upgrade 必须显式传 --limit <次数>").map_err(rr3_use)?;
    rr3_up_limit_num(&raw)
}

/// `--limit` 只收无符号整数（非零判据归 rr-ota::bootenv）。
fn rr3_up_limit_num(raw: &str) -> Result<u32, (String, ExitCode)> {
    raw.parse::<u32>()
        .map_err(|_| rr3_use(format!("--limit 只收无符号整数（收到 \"{raw}\"）")))
}

/// 必填路径/命令四字段表（flag、缺失文案同源，避免逐字段抄错）。
const RR3_UP_FIELDS: [(&str, &str); 4] = [
    ("--bootconf", "upgrade 必须显式传 --bootconf <路径>"),
    ("--env", "upgrade 必须显式传 --env <fw_env.config 路径>"),
    (
        "--cmdline",
        "upgrade 必须显式传 --cmdline <cmdline 文件路径（板上为 /proc/cmdline）>",
    ),
    ("--altcmd", "upgrade 必须显式传 --altcmd <备援命令>"),
];

/// 取四字段（表驱动，缺一即用法错点名）。
fn rr3_up_fields(args: &[String]) -> Result<[String; 4], (String, ExitCode)> {
    let mut out = Vec::with_capacity(RR3_UP_FIELDS.len());
    for (flag, why) in RR3_UP_FIELDS {
        out.push(rr3_val_arg(args, flag, why).map_err(rr3_use)?);
    }
    out.try_into()
        .map_err(|_| rr3_use("upgrade 参数面内部计数不符".into()))
}

/// 参数面解析（全部纯解析，不碰任何路径）。
pub(crate) fn rr3_up_args(args: &[String]) -> Result<Rr3UpArgs, (String, ExitCode)> {
    let slot = rr3_up_slot(args)?;
    let dev = rr3_up_dev(args, slot)?;
    let [bootconf, env_cfg, cmdline, altcmd] = rr3_up_fields(args)?;
    let limit = rr3_up_limit(args)?;
    Ok(Rr3UpArgs {
        slot,
        dev,
        bootconf,
        env_cfg,
        cmdline,
        limit,
        altcmd,
    })
}

/// 写命令门：缺 `--confirm` 在碰任何路径前拒（用法错 exit 2）。
pub(crate) fn rr3_up_confirm(args: &[String]) -> Result<(), (String, ExitCode)> {
    if rr3_flag(args, "--confirm") {
        return Ok(());
    }
    Err(rr3_use(
        "upgrade 会写槽位、env 与引导配置，必须显式传 --confirm".into(),
    ))
}

/// 读有界文本（cmdline/引导配置共用；失败点名对象与路径）。
fn rr3_up_read_text(path: &Path, max: u64, what: &str) -> Result<String, (String, ExitCode)> {
    rr_ipc::read::rr3_text_read(path, max).map_err(|e| {
        (
            format!("读 {what} {} 失败：{e}", path.display()),
            ExitCode::from(1),
        )
    })
}

/// 读 cmdline 定运行槽（权威来源；rr_factory 运行态由写槽门拒绝）。
pub(crate) fn rr3_up_active(path: &Path) -> Result<Rr3Slot, (String, ExitCode)> {
    let text = rr3_up_read_text(path, RR3_CMDLINE_MAX, "cmdline")?;
    bootconf::rr3_cmdline_slot(&text).map_err(rr3_up_deny)
}

/// 读引导配置并核对当前槽与运行槽一致（防配置漂移/上次切换未重启）。
pub(crate) fn rr3_up_conf(path: &Path, active: Rr3Slot) -> Result<String, (String, ExitCode)> {
    let text = rr3_up_read_text(path, RR3_CFG_FILE_MAX, "引导配置")?;
    let cur = bootconf::rr3_bootconf_slot(&text).map_err(rr3_up_deny)?;
    if cur != active {
        return Err(rr3_up_deny(format!(
            "引导配置当前槽 {} 与运行槽 {} 不一致（上次切换未重启或配置漂移）",
            cur.rr3_slot_label(),
            active.rr3_slot_label()
        )));
    }
    Ok(text)
}

/// 解析已验签 manifest 字节（不重新验签，只取摘要/字节数判据）。
fn rr3_up_manifest(bytes: &[u8]) -> Result<sign::Rr3OtaManifest<'_>, (String, ExitCode)> {
    sign::rr3_manifest_parse(bytes).map_err(|e| (format!("manifest 非法：{e}"), ExitCode::from(1)))
}

/// 取 env 写锁（跨进程单写者，持有至升级编排结束）。
fn rr3_up_lock(cfg: &str) -> Result<bootenv::Rr3EnvLock, (String, ExitCode)> {
    bootenv::rr3_env_lock(Path::new(cfg)).map_err(rr3_up_deny)
}

/// 写对侧槽并回读校验；失败前缀点名未动 env/引导。
fn rr3_up_write(
    a: &Rr3UpArgs,
    c: &Rr3Checked,
    active: Rr3Slot,
    m: &sign::Rr3OtaManifest<'_>,
) -> Result<u64, (String, ExitCode)> {
    slot::rr3_slot_write(&a.dev, active, &c.image, m).map_err(|e| {
        (
            format!("升级写槽失败（引导未切、env 未动）：{e}"),
            ExitCode::from(1),
        )
    })
}

/// 回滚链上膛（调用方已持 env 锁）：读 env → arm → 写回（含 fsync+回读）。
fn rr3_up_arm(
    cfg: &Path,
    limit: u32,
    altcmd: &str,
) -> Result<bootenv::Rr3EnvDev, (String, ExitCode)> {
    let dev = crate::bootconf_cmd::rr3_env_dev(cfg)?;
    let mut env = bootenv::rr3_env_read(&dev)
        .map_err(|e| (format!("读 env 区失败：{e}"), ExitCode::from(1)))?;
    env.rr3_rollback_arm(limit, altcmd)
        .map_err(|e| (format!("拒绝上膛：{e}"), ExitCode::from(1)))?;
    bootenv::rr3_env_write(&dev, &env)
        .map_err(|e| (format!("写回 env 区失败：{e}"), ExitCode::from(1)))?;
    Ok(dev)
}

/// 上膛失败文案：点名槽位已写入与未切引导的现状。
fn rr3_up_arm_err(a: &Rr3UpArgs, active: Rr3Slot, written: u64, e: &str) -> String {
    format!(
        "槽位 {} 已写入并回读（{written}B），但上膛失败：{e}——引导未切换，仍从 {} 启动；修复后重试 upgrade",
        a.slot.rr3_slot_label(),
        active.rr3_slot_label()
    )
}

/// 切引导配置（第 4 步）：先算切换文本，失败文案点名未切与可重试命令。
fn rr3_up_switch(
    a: &Rr3UpArgs,
    active: Rr3Slot,
    conf_text: &str,
) -> Result<(), (String, ExitCode)> {
    let out = bootconf::rr3_bootconf_switch(conf_text, a.slot).map_err(|e| {
        (
            format!(
                "槽位已写入且已上膛，但拒绝切换引导配置：{e}——引导未切；修复后重试 switch {} --bootconf {}",
                a.slot.rr3_slot_label(),
                a.bootconf
            ),
            ExitCode::from(1),
        )
    })?;
    rr3_up_store(a, active, &out)
}

/// 引导配置原子落盘：失败文案点名已上膛与核对路径。
fn rr3_up_store(a: &Rr3UpArgs, active: Rr3Slot, out: &str) -> Result<(), (String, ExitCode)> {
    bootconf::rr3_bootconf_store(Path::new(&a.bootconf), out).map_err(|e| {
        (
            format!(
                "槽位已写入且已上膛，但引导配置落盘失败：{e}——引导可能仍指 {}；重启前先核对 {}，可重试 switch {} --bootconf {}",
                active.rr3_slot_label(),
                a.bootconf,
                a.slot.rr3_slot_label(),
                a.bootconf
            ),
            ExitCode::from(1),
        )
    })
}

/// 成功文案：四步回执 + 重启提示。
fn rr3_up_done(
    a: &Rr3UpArgs,
    c: &Rr3Checked,
    active: Rr3Slot,
    env_dev: &bootenv::Rr3EnvDev,
) -> String {
    format!(
        "升级完成：槽位 {} 已写入并回读校验（version={} bytes={} key_id={}）；\
         回滚链已上膛（bootlimit={} altbootcmd=\"{}\"，{} offset=0x{:x}）；\
         引导配置已切换 root=LABEL={} → {}；执行 reboot 生效（确认启动前回滚链兜底）",
        a.slot.rr3_slot_label(),
        c.version,
        c.bytes,
        sign::rr3_hex_encode(&c.key_id),
        a.limit,
        a.altcmd,
        env_dev.rr3_dev_path(),
        env_dev.rr3_dev_offset(),
        active.rr3_slot_label(),
        a.slot.rr3_slot_label()
    )
}

/// 持锁执行四步编排（调用方已完成验签与运行/引导槽核对）。
pub(crate) fn rr3_up_exec(
    a: &Rr3UpArgs,
    c: &Rr3Checked,
    active: Rr3Slot,
    conf_text: &str,
) -> Result<String, (String, ExitCode)> {
    let m = rr3_up_manifest(&c.manifest)?;
    let _lock = rr3_up_lock(&a.env_cfg)?;
    let written = rr3_up_write(a, c, active, &m)?;
    let env_dev = rr3_up_arm(Path::new(&a.env_cfg), a.limit, &a.altcmd)
        .map_err(|(e, code)| (rr3_up_arm_err(a, active, written, &e), code))?;
    rr3_up_switch(a, active, conf_text)?;
    Ok(rr3_up_done(a, c, active, &env_dev))
}

/// upgrade 主流程：验签 → 核对运行/引导槽 → 持锁写槽+上膛+切引导。
pub(crate) fn rr3_cmd_upgrade(args: &[String]) -> Result<String, (String, ExitCode)> {
    let va = rr3_verify_args(args)?;
    rr3_up_confirm(args)?;
    let a = rr3_up_args(args)?;
    let c = rr3_check_pkg(&va)?;
    let active = rr3_up_active(Path::new(&a.cmdline))?;
    let conf_text = rr3_up_conf(Path::new(&a.bootconf), active)?;
    rr3_up_exec(&a, &c, active, &conf_text)
}

#[cfg(test)]
mod tests;

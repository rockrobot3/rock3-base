// SPDX-License-Identifier: Apache-2.0
//! 引导配置与回滚链子命令（switch / factory / rollback arm|ok）。
//!
//! 判定与改写逻辑全在 `rr-ota`（`bootconf` / `bootenv`）；本文件只做参数形制、
//! 路径读取与原子落盘调用。所有写命令都要求显式路径，不缺省碰任何文件。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rr_ota::bootconf;
use rr_ota::bootenv;
use rr_ota::Rr3Slot;

use crate::args::{rr3_fail, rr3_req_arg, rr3_use, rr3_val_arg};

/// 引导配置/env 配置的上界（64 KiB）：两者都是行级短文本，超界即误指或坏档。
pub(crate) const RR3_CFG_FILE_MAX: u64 = 64 * 1024;

/// 目标标签解析：在册标签映射槽位；不在册标签属用法错（exit 2）
pub(crate) fn rr3_slot_arg(label: &str) -> Result<Rr3Slot, String> {
    Rr3Slot::rr3_slot_from_label(label)
        .ok_or_else(|| format!("未知槽位标签 {label:?}（在册：rr_a / rr_b / rr_factory）"))
}

/// 抓取 `--bootconf <路径>`。无缺省值——本 CLI 不缺省碰任何路径。
pub(crate) fn rr3_bootconf_arg(args: &[String]) -> Result<PathBuf, String> {
    rr3_val_arg(
        args,
        "--bootconf",
        "switch/factory 必须显式传 --bootconf <路径>",
    )
    .map(PathBuf::from)
}

/// switch 参数面：首参即目标槽，缺参 / 不在册标签都属用法错（exit 2）。
fn rr3_parse_switch(args: &[String]) -> Result<(Rr3Slot, PathBuf), (String, ExitCode)> {
    let label = args
        .first()
        .ok_or_else(|| rr3_use("switch 缺目标槽位参数".into()))?;
    let target = rr3_slot_arg(label).map_err(rr3_use)?;
    let path = rr3_bootconf_arg(args).map_err(rr3_use)?;
    Ok((target, path))
}

/// 引导面子命令分派：switch / factory / rollback。
pub(crate) fn rr3_dispatch(cmd: &str, args: &[String]) -> Result<String, (String, ExitCode)> {
    match cmd {
        "switch" => rr3_parse_switch(args).and_then(|(target, path)| rr3_cmd_switch(target, &path)),
        "factory" => rr3_bootconf_arg(args)
            .map_err(rr3_use)
            .and_then(|path| rr3_cmd_factory(&path)),
        "rollback" => rr3_cmd_rollback(args),
        other => Err(rr3_use(format!("未知引导子命令 {other:?}"))),
    }
}

/// 引导配置写锁（S49-453）：读-改-写全程持跨进程锁，与升级切引导共用，
/// 防并发 switch/factory 互相覆盖造成「回执说已切、最终是另一槽」的假成功。
pub(crate) fn rr3_conf_lock(path: &Path) -> Result<bootenv::Rr3EnvLock, (String, ExitCode)> {
    bootenv::rr3_conf_lock(path).map_err(|e| rr3_fail(format!("取引导配置写锁失败：{e}")))
}

/// switch：持锁 → 读 → 判定改写 → 原子写回。业务拒（同槽幂等拒 / rr_factory 目标 /
/// 形状漂移）一律 (文案, 1)——文案全部来自 rr-ota::bootconf，本层不重抄语义。
pub(crate) fn rr3_cmd_switch(target: Rr3Slot, path: &Path) -> Result<String, (String, ExitCode)> {
    let _lock = rr3_conf_lock(path)?;
    let (text, from) = rr3_conf_slot(path, "拒绝切换")?;
    let out = bootconf::rr3_bootconf_switch(&text, target)
        .map_err(|e| rr3_fail(format!("拒绝切换：{e}")))?;
    rr3_conf_store(path, &out)?;
    Ok(format!(
        "引导配置已改写：root=LABEL={} → {}（持久切换，重启后生效）",
        from.rr3_slot_label(),
        target.rr3_slot_label()
    ))
}

/// factory：同上（持锁），但目标是 rr_factory 的一次性出厂引导（分区本体不写）。
fn rr3_cmd_factory(path: &Path) -> Result<String, (String, ExitCode)> {
    let _lock = rr3_conf_lock(path)?;
    let (text, from) = rr3_conf_slot(path, "拒绝恢复出厂")?;
    let out = bootconf::rr3_bootconf_factory(&text)
        .map_err(|e| rr3_fail(format!("拒绝恢复出厂：{e}")))?;
    rr3_conf_store(path, &out)?;
    Ok(format!(
        "引导配置已改写：root=LABEL={} → rr_factory（一次性出厂引导，重启后生效；rr_factory 分区本体不写）",
        from.rr3_slot_label()
    ))
}

/// 读引导配置 + 判当前槽：`why` 是业务拒文案前缀（两子命令各自口径）。
fn rr3_conf_slot(path: &Path, why: &str) -> Result<(String, Rr3Slot), (String, ExitCode)> {
    // 批832：读面机制收口到 `rr_ipc::read`（与密钥/签名面同一入口）。
    let text = rr_ipc::read::rr3_text_read(path, RR3_CFG_FILE_MAX)
        .map_err(|e| rr3_fail(format!("读引导配置 {path:?} 失败: {e}")))?;
    let from = bootconf::rr3_bootconf_slot(&text).map_err(|e| rr3_fail(format!("{why}：{e}")))?;
    Ok((text, from))
}

/// 原子写回引导配置（失败点名路径与原因）。
fn rr3_conf_store(path: &Path, out: &str) -> Result<(), (String, ExitCode)> {
    bootconf::rr3_bootconf_store(path, out)
        .map_err(|e| rr3_fail(format!("引导配置 {path:?} 原子落盘失败: {e}")))
}

/// rollback：arm 上膛 / ok 解除（`rock3-docs/design/分区布局与OTA槽位.md` 标准序第 4/6 步）。
pub(crate) fn rr3_cmd_rollback(args: &[String]) -> Result<String, (String, ExitCode)> {
    match args.first().map(String::as_str) {
        Some("arm") => rr3_cmd_rb_arm(&args[1..]),
        Some("ok") => rr3_cmd_rb_ok(&args[1..]),
        Some(other) => Err(rr3_use(format!(
            "未知 rollback 子命令 {other:?}（在册：arm / ok）"
        ))),
        None => Err(rr3_use("rollback 缺子命令（在册：arm / ok）".into())),
    }
}

/// rollback arm：`--limit` 只收无符号整数（非零判据归 rr-ota::bootenv）。
fn rr3_limit_arg(args: &[String]) -> Result<u32, String> {
    let raw = rr3_val_arg(args, "--limit", "rollback arm 必须显式传 --limit <次数>")?;
    raw.parse::<u32>()
        .map_err(|_| format!("--limit 只收无符号整数（收到 {raw:?}）"))
}

/// rollback arm：上膛四变量（判据在 rr-ota::bootenv，本层只做参数形制）。
///
/// 输出带**有序后续步骤**（批701）：上膛必须发生在翻引导标志之前——反序时
/// "已 switch、未 arm"这段断电窗里板子会带着未保护的新槽启动，坏槽即无回滚。
/// 这不是提醒而是时序契约，故打在成功行里，不另设检查（检查不知道操作到哪一步）。
pub(crate) fn rr3_cmd_rb_arm(args: &[String]) -> Result<String, (String, ExitCode)> {
    let limit = rr3_limit_arg(args).map_err(rr3_use)?;
    let altcmd = rr3_req_arg(
        args,
        "--altcmd",
        "rollback arm 必须显式传 --altcmd <备援命令>",
    )?;
    let mut prev = None;
    let dev = rr3_env_mutate(&rr3_env_arg(args)?, "上膛", |env| {
        prev = env.rr3_env_get("upgrade_available").map(str::to_string);
        env.rr3_rollback_arm(limit, &altcmd)
    })?;
    Ok(rr3_arm_msg(&dev, limit, &altcmd, prev.as_deref()))
}

/// 上膛成功文案（单点）：四变量 + **有序后续步骤**；重上膛时点明 bootcount 已归零。
fn rr3_arm_msg(dev: &bootenv::Rr3EnvDev, limit: u32, altcmd: &str, prev: Option<&str>) -> String {
    let mut msg = format!(
        "回滚链已上膛：upgrade_available=1 bootcount=0 bootlimit={limit} altbootcmd={altcmd:?}（{} offset=0x{:x}）；\
         接着按序执行 switch <目标槽> → reboot（先 arm 后 switch：反序时两拍之间的断电会失去回滚保护）",
        dev.rr3_dev_path(),
        dev.rr3_dev_offset()
    );
    if prev == Some("1") {
        msg.push_str("；注意上膛前 upgrade_available=1，本次重上膛已把 bootcount 归零（正在回滚的板子会重新获得一轮尝试）");
    }
    msg
}

/// rollback ok：解除两变量；`bootlimit` / `altbootcmd` 保留给人工排障。
pub(crate) fn rr3_cmd_rb_ok(args: &[String]) -> Result<String, (String, ExitCode)> {
    let dev = rr3_env_mutate(&rr3_env_arg(args)?, "解除", |env| env.rr3_rollback_ok())?;
    Ok(format!(
        "回滚链已解除：upgrade_available=0 bootcount=0（{} offset=0x{:x}）",
        dev.rr3_dev_path(),
        dev.rr3_dev_offset()
    ))
}

/// 抓取 `--env <fw_env.config 路径>`（回滚链两子命令共用）。
fn rr3_env_arg(args: &[String]) -> Result<PathBuf, (String, ExitCode)> {
    rr3_val_arg(
        args,
        "--env",
        "rollback 必须显式传 --env <fw_env.config 路径>",
    )
    .map(PathBuf::from)
    .map_err(rr3_use)
}

/// env 区读改写的公共腿：读 → `f` 变更 → 整区写回；三步失败各自点名动作。
fn rr3_env_mutate(
    cfg: &Path,
    act: &str,
    f: impl FnOnce(&mut bootenv::Rr3BootEnv) -> Result<(), String>,
) -> Result<bootenv::Rr3EnvDev, (String, ExitCode)> {
    // 单写者保护（M6）：读-改-写全程持跨进程锁，另一写者立即失败不覆盖。
    let _lock = bootenv::rr3_env_lock(cfg).map_err(|e| rr3_fail(format!("{act}：{e}")))?;
    let dev = rr3_env_dev(cfg)?;
    let mut env =
        bootenv::rr3_env_read(&dev).map_err(|e| rr3_fail(format!("{act}：读 env 区失败：{e}")))?;
    f(&mut env).map_err(|e| rr3_fail(format!("拒绝{act}：{e}")))?;
    bootenv::rr3_env_write(&dev, &env)
        .map_err(|e| rr3_fail(format!("{act}：写回 env 区失败：{e}")))?;
    Ok(dev)
}

/// 读 fw_env.config 取唯一 env 区（批692：多副本布局 fail-closed）。
///
/// U-Boot 的冗余双份 env 在 config 里是**两条**；本工具的写侧只做单份整区
/// 覆盖，写首份而 U-Boot 读另一份时"已上膛/已解除"就是假绿。多副本写未实现
/// 前一律拒绝并点名，不静默只写首条。
pub(crate) fn rr3_env_dev(cfg: &Path) -> Result<bootenv::Rr3EnvDev, (String, ExitCode)> {
    // 批832：env 配置读入走同一带帽入口（多副本布局拒逻辑不变）。
    let text = rr_ipc::read::rr3_text_read(cfg, RR3_CFG_FILE_MAX)
        .map_err(|e| rr3_fail(format!("读 env 配置 {cfg:?} 失败: {e}")))?;
    let mut devs = bootenv::rr3_env_cfg_parse(&text)
        .map_err(|e| rr3_fail(format!("拒绝 env 配置 {cfg:?}：{e}")))?;
    if devs.len() > 1 {
        return Err(rr3_fail(format!(
            "拒绝 env 配置 {cfg:?}：共 {} 条（冗余双份 env 布局），本工具只实现单份整区写——\
             多副本写未落地前继续会假绿（U-Boot 可能读另一份）；请改用 U-Boot 的 \
             fw_setenv/fw_printenv，或核对/改为单份布局后再试",
            devs.len()
        )));
    }
    Ok(devs.remove(0))
}

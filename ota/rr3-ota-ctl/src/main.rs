// SPDX-License-Identifier: Apache-2.0
//! rr3-ota-ctl —— OTA 槽位查看/切换、回滚链与制品签名 CLI。
//!
//! 子命令：`slots`（打印槽位与对合）、`switch <rr_a|rr_b> --bootconf P`（持久 A/B）、
//! `factory --bootconf P`（一次性出厂）、`rollback arm|ok --env P`（U-Boot 四变量
//! 上膛/解除）。
//!
//! 判定与改写逻辑全在 `rr-ota`（`bootconf` / `bootenv`）；本 CLI 只做参数解析与落盘调用，
//! 且**不缺省碰任何路径**——写命令必须显式给 `--bootconf` / `--env`。退出码 0/1/2 =
//! 成功 / 业务拒或 IO 失败 / 用法错。
//!
//! `sign` / `verify` / `manifest` / `keypub` 机制在 `rr-ota::sign`（ADR-0026），本文件
//! 只保留分派与 usage；参数面在 `args`，子命令面在 `bootconf_cmd` / `sign_cmd`；
//! `upgrade` 的 M6 升级编排在 `upgrade_cmd`。

mod args;
mod bootconf_cmd;
mod confirm_cmd;
mod fetch_cmd;
mod index_cmd;
mod sign_cmd;
mod stage_cmd;
mod update_index_cmd;
mod upgrade_cmd;

use std::process::ExitCode;

use rr_ota::{Rr3Slot, RR3_OTA_STAGING_PARTITION};

const ALL_SLOTS: [Rr3Slot; 3] = [Rr3Slot::SlotA, Rr3Slot::SlotB, Rr3Slot::Factory];

/// slots：只读打印，不碰任何路径。
fn rr3_print_slots() {
    for slot in ALL_SLOTS {
        println!(
            "{}  peer={}",
            slot.rr3_slot_label(),
            slot.rr3_slot_peer().rr3_slot_label()
        );
    }
    println!("{RR3_OTA_STAGING_PARTITION}  (模块级暂存，无对侧)");
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match rr3_dispatch(&argv) {
        Ok(msg) => {
            if !msg.is_empty() {
                println!("{msg}");
            }
            ExitCode::SUCCESS
        }
        Err((msg, code)) => {
            eprintln!("{msg}");
            code
        }
    }
}

/// 槽位/引导子命令表（进 bootconf_cmd）。
const BOOT_CMDS: [&str; 3] = ["switch", "factory", "rollback"];
/// 制品签名子命令表（进 sign_cmd）。
const SIGN_CMDS: [&str; 5] = ["keypub", "manifest", "sign", "verify", "install"];
/// 独立子命令表（命令名 → 处理函数）。
type Rr3CmdFn = fn(&[String]) -> Result<String, (String, ExitCode)>;
const RR3_CMDS: [(&str, Rr3CmdFn); 7] = [
    ("upgrade", upgrade_cmd::rr3_cmd_upgrade),
    ("fetch", fetch_cmd::rr3_cmd_fetch),
    ("stage-update", stage_cmd::rr3_cmd_stage),
    ("online-upgrade", fetch_cmd::rr3_cmd_online),
    ("ota-confirm", confirm_cmd::rr3_cmd_confirm),
    ("index-gen", index_cmd::rr3_cmd_index_gen),
    ("update-check", update_index_cmd::rr3_cmd_update_check),
];
const RR3_SUBCMDS: &str =
    "slots / switch / factory / rollback / keypub / manifest / sign / verify / install / upgrade / fetch / online-upgrade / ota-confirm / index-gen / update-check / stage-update";

/// 两级分派：槽位/引导面进 bootconf_cmd，制品签名面进 sign_cmd；未知子命令一次点名。
fn rr3_dispatch(argv: &[String]) -> Result<String, (String, ExitCode)> {
    let Some(cmd) = argv.first().map(String::as_str) else {
        return Err(args::rr3_use(format!("缺子命令（在册：{RR3_SUBCMDS}）")));
    };
    let rest = &argv[1..];
    if cmd == "slots" {
        rr3_print_slots();
        return Ok(String::new());
    }
    if let Some(f) = RR3_CMDS.iter().find(|(n, _)| *n == cmd).map(|(_, f)| *f) {
        return f(rest);
    }
    if BOOT_CMDS.contains(&cmd) {
        return bootconf_cmd::rr3_dispatch(cmd, rest);
    }
    if SIGN_CMDS.contains(&cmd) {
        return sign_cmd::rr3_dispatch(cmd, rest);
    }
    Err(args::rr3_use(format!(
        "未知子命令 {cmd:?}（在册：{RR3_SUBCMDS}）"
    )))
}

#[cfg(test)]
mod tests;

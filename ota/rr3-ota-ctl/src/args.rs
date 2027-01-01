// SPDX-License-Identifier: Apache-2.0
//! CLI 共用参数面：用法错出口、用法全文与分离式 `--flag value` 取值。
//!
//! 各子命令只做自己的形制判据；"缺参/未知子命令"统一走 [`rr3_use`] 的
//! 退出码 2，业务/校验失败走调用方的退出码 1。用法全文是单点，子命令不另抄。

use std::process::ExitCode;

pub(crate) const RR3_USAGE: &str = "\
用法:
  rr3-ota-ctl slots
  rr3-ota-ctl switch <rr_a|rr_b> --bootconf <extlinux.conf 路径>
  rr3-ota-ctl factory --bootconf <extlinux.conf 路径>
  rr3-ota-ctl rollback arm --limit <次数> --altcmd <备援命令> --env <fw_env.config 路径>
  rr3-ota-ctl rollback ok --env <fw_env.config 路径>
  rr3-ota-ctl keypub --key-file <种子文件> [--out-pub <公钥文件>]
  rr3-ota-ctl manifest --image <镜像> --platform <平台> --board <板型> --version <版本>
                       --key-file <种子文件> --out <manifest 路径>
  rr3-ota-ctl sign --manifest <manifest> --key-file <种子文件> --sig-out <签名文件>
  rr3-ota-ctl index-gen --channel <通道> --serial <递增序号> --generated-unix <秒>
                       --min-supported <版本> --key-file <种子文件>
                       --body <目标行文件> --out <索引文件> --sig-out <签名文件>
  rr3-ota-ctl update-check --index-url <索引URL> --channel <通道>
                      --platform <平台> --board <板型> --current-version <版本>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      [--state-dir <目录>] [--mode check]
  rr3-ota-ctl verify --manifest <manifest> --sig <签名文件>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      [--image <镜像>] [--platform <平台>] [--board <板型>]
                      [--current-version <版本>] [--allow-downgrade]
  rr3-ota-ctl install --manifest <manifest> --sig <签名文件>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      --image <镜像> --target <普通文件> --confirm
                      [--platform <平台>] [--board <板型>]
                      [--current-version <版本>] [--allow-downgrade]
  rr3-ota-ctl upgrade --manifest <manifest> --sig <签名文件>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      --slot <rr_a|rr_b> (--slot-dev <设备路径> | --dev-dir <by-label 目录>)
                      --cmdline <cmdline 文件> --bootconf <extlinux.conf 路径>
                      --env <fw_env.config 路径> --limit <次数> --altcmd <备援命令> --confirm
                      [--image <镜像>] [--platform <平台>] [--board <板型>]
                      [--current-version <版本>] [--allow-downgrade]
  rr3-ota-ctl fetch --url <制品基址> --platform <平台> --board <板型> --version <版本>
                    (--pub <公钥文件> | --pub-dir <公钥目录>) --out-dir <输出目录>
                    [--current-version <版本>] [--allow-downgrade]
  rr3-ota-ctl stage-update --index-url <索引URL> --channel <通道>
                    --platform <平台> --board <板型> --current-version <版本>
                    (--pub <公钥文件> | --pub-dir <公钥目录>) --stage-dir <暂存根>
                    [--state-dir <目录>]
  rr3-ota-ctl online-upgrade --url <制品基址> --platform <平台> --board <板型> --version <版本>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      --slot <rr_a|rr_b> (--slot-dev <设备路径> | --dev-dir <by-label 目录>)
                      --cmdline <cmdline 文件> --bootconf <extlinux.conf 路径>
                      --env <fw_env.config 路径> --limit <次数> --altcmd <备援命令> --confirm
                      [--current-version <版本>] [--allow-downgrade]
  rr3-ota-ctl online-upgrade --index-url <索引URL> --channel <通道>
                      --platform <平台> --board <板型> --current-version <版本>
                      (--pub <公钥文件> | --pub-dir <公钥目录>)
                      --slot <rr_a|rr_b> (--slot-dev <设备路径> | --dev-dir <by-label 目录>)
                      --cmdline <cmdline 文件> --bootconf <extlinux.conf 路径>
                      --env <fw_env.config 路径> --limit <次数> --altcmd <备援命令> --confirm
                      [--state-dir <目录>]

  slots         打印在册槽位与对合关系（读侧）
  switch        改写引导配置 root=LABEL，持久 A/B 切换
  factory       根定位切 rr_factory 做一次性出厂引导（rr_factory 分区本体不写）
  rollback arm  U-Boot 回滚链上膛（upgrade_available=1/bootcount=0/bootlimit/altbootcmd）
  rollback ok   回滚链解除（bootcount=0/upgrade_available=0；落点与上限保留）
  keypub        从私钥种子派生公钥与 key_id（私钥不输出）
  manifest      生成严格行式 manifest（sha256/bytes/key_id 由工具计算）
  sign          对 manifest 原始字节做 Ed25519 签名
  index-gen     由目标行文件生成规范化更新索引 v1 并分离式签名落盘
  update-check  拉索引验签+serial 防回滚+选目标比版本，输出 action= 稳定行
  verify        严格验签 + 目标兼容 + 镜像摘要核对（不写槽位）
  install       验签通过后原子装到普通文件 staging 目标（块设备槽位走 upgrade）
  upgrade       验签→写对侧槽+回读→上膛回滚链→切引导配置（M6 标准序，需 --confirm）
  fetch         按规范名从基址下载镜像/manifest/签名并验签落盘（不碰槽位）
  stage-update  按签名索引判定有更新后下载验签并原子写入受控暂存根（不切槽/不重启）
  online-upgrade 在线下载→验签→标准四步升级（显式 --url/--version 或索引模式 --index-url/--channel；临时目录自动清理，需 --confirm）";

/// 用法错统一出口：文案后附用法全文（一次输出，不两次打印）。
pub(crate) fn rr3_use(e: String) -> (String, ExitCode) {
    (format!("{e}\n{RR3_USAGE}"), ExitCode::from(2))
}

/// 业务/校验失败统一出口（退出码 1；与用法错 [`rr3_use`] 的 2 区分）。
pub(crate) fn rr3_fail(msg: String) -> (String, ExitCode) {
    (msg, ExitCode::from(1))
}

/// 分离式 `--<flag> <值>` 取值：整参缺席按 `why` 点名，有 flag 无值当场点名。
pub(crate) fn rr3_val_arg(args: &[String], flag: &str, why: &str) -> Result<String, String> {
    rr3_opt_arg(args, flag)?.ok_or_else(|| why.to_owned())
}

/// 必填值参数 + 用法错出口（缺参/缺值统一走 [`rr3_use`] 的退出码 2）。
pub(crate) fn rr3_req_arg(
    args: &[String],
    flag: &str,
    why: &str,
) -> Result<String, (String, ExitCode)> {
    rr3_val_arg(args, flag, why).map_err(rr3_use)
}

/// 可选值参数 + 用法错出口（整参缺席 = `Ok(None)`；有 flag 无值仍当场点名）。
pub(crate) fn rr3_opt_use(
    args: &[String],
    flag: &str,
) -> Result<Option<String>, (String, ExitCode)> {
    rr3_opt_arg(args, flag).map_err(rr3_use)
}

/// 可选 `--<flag> <值>`：整参缺席 = `None`；有 flag 无值/重复出现/把下个开关吞成值
/// 均当场点名（S49-462：重复 flag 静默取首个会让操作员以为后值生效）。
pub(crate) fn rr3_opt_arg(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut it = args.iter();
    let mut found: Option<&String> = None;
    while let Some(a) = it.next() {
        if a != flag {
            continue;
        }
        if found.is_some() {
            return Err(format!("{flag} 重复出现（只允许一次）"));
        }
        let v = it.next().ok_or_else(|| format!("{flag} 缺参数值"))?;
        if v.starts_with("--") {
            return Err(format!("{flag} 缺参数值（下一个是开关 {v}）"));
        }
        found = Some(v);
    }
    Ok(found.cloned())
}

/// 严格成对参数门：必须 `--键 值` 成对、键在允许表内且值不得以 `--` 开头。
pub(crate) fn rr3_pairs_check(
    args: &[String],
    flags: &[&str],
    cmd: &str,
) -> Result<(), (String, ExitCode)> {
    if args.len() % 2 != 0 {
        return Err(rr3_use(format!("{cmd} 参数必须为 --键 值 成对")));
    }
    for pair in args.chunks(2) {
        let bad = !flags.contains(&pair[0].as_str()) || pair[1].starts_with("--");
        if bad {
            return Err(rr3_use(format!("{cmd} 非法参数：{:?}", pair)));
        }
    }
    Ok(())
}

/// 布尔开关：出现即真（重复出现不另计）。
pub(crate) fn rr3_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// 信任面环境读口（单一裁决，实现收口到 `rr_ipc::rr3_env_utf8`）：未设 →
/// `Ok(None)`；非 UTF-8 → 点名 `Err`（不静默当未设：坏值当缺席会误报「装配
/// 数据未注入」，排查方向错）。
pub(crate) use rr_ipc::rr3_env_utf8 as rr3_env_of;

/// 环境开关读口（`= "1"` 为开）：非 UTF-8 点名后按关处理（fail-closed）。
pub(crate) fn rr3_env_is_one(name: &str) -> bool {
    rr3_env_of(name, std::env::var_os(name))
        .map(|v| v.as_deref() == Some("1"))
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            false
        })
}

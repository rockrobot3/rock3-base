// SPDX-License-Identifier: Apache-2.0
//! 在线 OTA 下载链（M6 板上批收口）：`fetch` 只下载并验签，`online-upgrade`
//! 在临时工作目录完成下载 → 验签 → 标准四步升级（写对侧槽+回读 → 上膛 →
//! 切引导），任何一步失败都不碰槽位/env/引导并清理临时件。
//!
//! 安全边界：
//! - 只收 http/https URL；制品文件名由 platform/version 规范拼出，不接受调用方
//!   拼路径；每个文件有独立字节上限（镜像 512 MiB / 短文本 64 KiB），流式落盘，
//!   超限即断并删临时件（下载原语见 `http` 子模块）；
//! - 下载件一律先过既有唯一验签链（[`crate::sign_cmd::rr3_check_pkg`]），并核对
//!   manifest 声明的 version/image 名与请求一致（防 URL/版本错配）；
//! - 临时工作目录独占新建（0700），Drop 时整目录删除；`fetch` 用户指定的
//!   `--out-dir` 只清自己写的 `.part` 残留，不删用户目录。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rr_ota::sign;

use crate::args::{rr3_fail, rr3_flag, rr3_opt_use, rr3_req_arg, rr3_use};
use crate::sign_cmd::{rr3_check_pkg, rr3_downgrade_ok, rr3_key_src, Rr3Checked, Rr3VerifyArgs};
use crate::update_index_cmd;
use crate::upgrade_cmd::{
    rr3_up_active, rr3_up_args, rr3_up_conf, rr3_up_confirm, rr3_up_exec, Rr3UpArgs,
};

pub(crate) mod http;
pub(crate) mod trust;
use http::*;
use trust::Rr3FetchTrust;

/// 必填在线参数表（flag + 缺失点名文案）。
const RR3_ONLINE_REQ: [(&str, &str); 4] = [
    ("--url", "在线升级必须显式传 --url <制品基址>"),
    ("--platform", "在线升级必须显式传 --platform <平台>"),
    ("--board", "在线升级必须显式传 --board <板型>"),
    ("--version", "在线升级必须显式传 --version <目标版本>"),
];

/// 在线下载参数面（`fetch` 与 `online-upgrade` 共用）。
struct Rr3OnlineArgs {
    url: String,
    platform: String,
    board: String,
    version: String,
    current: Option<String>,
    allow_downgrade: bool,
    pubkey: Option<PathBuf>,
    pub_dir: Option<PathBuf>,
}

/// 按表取四项必填参数（表驱动，缺项文案逐项点名）。
fn rr3_online_req(args: &[String]) -> Rr3Res<[String; 4]> {
    let mut out: [String; 4] = std::array::from_fn(|_| String::new());
    for (i, (flag, why)) in RR3_ONLINE_REQ.iter().enumerate() {
        out[i] = rr3_req_arg(args, flag, why)?;
    }
    Ok(out)
}

/// 公钥来源：二选一解析后过装配受控密钥目录/root 属主校验；回填**解析后真身**
/// （S49-437）——后续验签读公钥与门校验同一路径，不再「门放行符号链接、读按原始
/// 路径 O_NOFOLLOW 拒」。
fn rr3_online_key_src(
    args: &[String],
    trust: &Rr3FetchTrust,
) -> Rr3Res<(Option<PathBuf>, Option<PathBuf>)> {
    let (pubkey, pub_dir) = rr3_key_src(args)?;
    let pubkey = pubkey.map(|p| trust.rr3_key_chk("pub", &p)).transpose()?;
    let pub_dir = pub_dir
        .map(|d| trust.rr3_key_chk("pub-dir", &d))
        .transpose()?;
    Ok((pubkey, pub_dir))
}

/// 平台/板型/版本形制门（与 manifest 字段同一真值）：三者会拼进下载文件名与 URL
/// 且发生在验签之前，须在碰任何路径前 fail-closed，防 `..`/`/` 把落盘带出 --out-dir。
fn rr3_online_shape(platform: &str, board: &str, version: &str) -> Rr3Res<()> {
    sign::rr3_token_check(platform, 32, "--platform").map_err(rr3_use)?;
    sign::rr3_token_check(board, 32, "--board").map_err(rr3_use)?;
    sign::rr3_version_parse(version).map_err(|e| rr3_use(format!("--version 形制非法：{e}")))?;
    Ok(())
}

/// 解析在线参数面（URL 与公钥路径过装配信任表；不发网络）。
fn rr3_online_args(args: &[String]) -> Rr3Res<Rr3OnlineArgs> {
    let [url, platform, board, version] = rr3_online_req(args)?;
    rr3_online_shape(&platform, &board, &version)?;
    let trust = Rr3FetchTrust::rr3_load();
    let url = rr3_url_check(&url).and_then(|u| trust.rr3_url_chk(&u))?;
    let current = rr3_opt_use(args, "--current-version")?;
    let allow_downgrade = rr3_flag(args, "--allow-downgrade");
    rr3_downgrade_ok(allow_downgrade, current.as_ref())?;
    let (pubkey, pub_dir) = rr3_online_key_src(args, &trust)?;
    Ok(Rr3OnlineArgs {
        url,
        platform,
        board,
        version,
        current,
        allow_downgrade,
        pubkey,
        pub_dir,
    })
}

/// 下载三件套到 `dir`（manifest/sig 先于镜像），返回三路径。
fn rr3_download_all(
    agent: &ureq::Agent,
    a: &Rr3OnlineArgs,
    dir: &Path,
    img_max: u64,
    text_max: u64,
) -> Rr3Res<(PathBuf, PathBuf, PathBuf)> {
    let (img, man, sig) = rr3_names(&a.platform, &a.version);
    let plan = [(&man, text_max), (&sig, text_max), (&img, img_max)];
    for (name, max) in plan {
        rr3_http_get(agent, &rr3_url_join(&a.url, name), &dir.join(name), max)?;
    }
    Ok((dir.join(&img), dir.join(&man), dir.join(&sig)))
}

/// 组装唯一验签链入参（与 `verify` 子命令同构）。
fn rr3_verify_args(a: &Rr3OnlineArgs, image: &Path, manifest: &Path, sig: &Path) -> Rr3VerifyArgs {
    Rr3VerifyArgs {
        manifest: manifest.to_path_buf(),
        sig: sig.to_path_buf(),
        pubkey: a.pubkey.clone(),
        pub_dir: a.pub_dir.clone(),
        image: Some(image.to_path_buf()),
        platform: Some(a.platform.clone()),
        board: Some(a.board.clone()),
        current: a.current.clone(),
        allow_downgrade: a.allow_downgrade,
    }
}

/// 核对 manifest 声明的 version/image 名与请求/规范名一致（防 URL 错配）。
fn rr3_check_names(a: &Rr3OnlineArgs, c: &Rr3Checked) -> Rr3Res<()> {
    if c.version != a.version {
        return Err(rr3_fail(format!(
            "版本错配：请求 version={} 但 manifest 签的是 version={}",
            a.version, c.version
        )));
    }
    let m = sign::rr3_manifest_parse(&c.manifest)
        .map_err(|e| rr3_fail(format!("manifest 非法：{e}")))?;
    let want = rr3_names(&a.platform, &a.version).0;
    if m.image != want {
        return Err(rr3_fail(format!(
            "镜像名错配：manifest image={} 与规范名 {want} 不一致",
            m.image
        )));
    }
    Ok(())
}

/// 下载件走唯一验签链并核对版本/镜像名。
fn rr3_verify_fetched(
    a: &Rr3OnlineArgs,
    image: &Path,
    manifest: &Path,
    sig: &Path,
) -> Rr3Res<Rr3Checked> {
    let va = rr3_verify_args(a, image, manifest, sig);
    let c = rr3_check_pkg(&va)?;
    rr3_check_names(a, &c).map(|()| c)
}

/// 独占新建临时工作目录（0700），Drop 时整目录删除。
struct Rr3WorkDir {
    path: PathBuf,
}

impl Rr3WorkDir {
    fn rr3_new() -> Rr3Res<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("rr3-ota-online-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&path)
            .map_err(|e| rr3_fail(format!("创建临时工作目录 {} 失败：{e}", path.display())))?;
        rr3_chmod_700(&path);
        Ok(Self { path })
    }
}

impl Drop for Rr3WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 已存在输出路径形制判定：真目录 → `Ok(true)`；缺省 → `Ok(false)`；符号链接/非目录拒。
fn rr3_out_exist(dir: &Path, opt: &str) -> Rr3Res<bool> {
    let md = match std::fs::symlink_metadata(dir) {
        Ok(md) => md,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Ok(false);
            }
            return Err(rr3_fail(format!(
                "读输出目录 {} 元数据失败：{e}",
                dir.display()
            )));
        }
    };
    if md.file_type().is_symlink() {
        return Err(rr3_use(format!(
            "{opt} {} 是符号链接（拒绝跟随，防落盘目录越界）",
            dir.display()
        )));
    }
    if !md.file_type().is_dir() {
        return Err((
            format!("{opt} {} 不是目录", dir.display()),
            ExitCode::from(2),
        ));
    }
    Ok(true)
}

/// 校验并准备输出目录：已存在的真目录直接用（不改其权限）；符号链接拒（不跟随、
/// 不 chmod 目标）；不存在则新建并收 0700。
pub(crate) fn rr3_dir_prepare(raw: &str, opt: &str) -> Rr3Res<PathBuf> {
    let dir = PathBuf::from(raw);
    if rr3_out_exist(&dir, opt)? {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| rr3_fail(format!("创建目录 {} 失败：{e}", dir.display())))?;
    rr3_chmod_700(&dir);
    Ok(dir)
}

fn rr3_out_dir(raw: &str) -> Rr3Res<PathBuf> {
    rr3_dir_prepare(raw, "--out-dir")
}

/// `fetch` 输出目录参数（必填 + 目录形制校验）。
fn rr3_fetch_out(args: &[String]) -> Rr3Res<PathBuf> {
    let raw = rr3_req_arg(args, "--out-dir", "fetch 必须显式传 --out-dir <输出目录>")?;
    rr3_out_dir(&raw)
}

/// `fetch` 成功回执文案。
fn rr3_fetch_msg(a: &Rr3OnlineArgs, c: &Rr3Checked) -> String {
    format!(
        "下载并验签通过：kind={} platform={} board={} version={} bytes={} key_id={} image={}（来源 {}）",
        c.kind,
        c.platform,
        c.board,
        c.version,
        c.bytes,
        sign::rr3_hex_encode(&c.key_id),
        c.image.display(),
        a.url
    )
}

/// 规范镜像文件名（stage-update 复核暂存件字节数用；命名单点仍在 http::rr3_names）。
pub(crate) fn rr3_img_name(platform: &str, version: &str) -> String {
    rr3_names(platform, version).0
}

/// `fetch`：下载到 `--out-dir` 并验签，只落盘不碰槽位/env/引导。
pub(crate) fn rr3_cmd_fetch(args: &[String]) -> Rr3Res<String> {
    let a = rr3_online_args(args)?;
    let out = rr3_fetch_out(args)?;
    let (image, manifest, sig) = rr3_download_all(
        &rr3_agent(),
        &a,
        &out,
        RR3_FETCH_IMG_MAX,
        RR3_FETCH_TEXT_MAX,
    )?;
    let c = rr3_verify_fetched(&a, &image, &manifest, &sig)?;
    Ok(rr3_fetch_msg(&a, &c))
}

/// online-upgrade 拒 `--out-dir`（临时目录由工具独占管理）。
fn rr3_no_out(args: &[String]) -> Rr3Res<()> {
    rr3_opt_use(args, "--out-dir").and_then(|v| {
        v.is_none().then_some(()).ok_or_else(|| {
            rr3_use("online-upgrade 不接受 --out-dir（使用独占临时工作目录并自动清理）".into())
        })
    })
}

fn rr3_four_opt(args: &[String]) -> Rr3Res<[Option<String>; 4]> {
    let mut out: [Option<String>; 4] = std::array::from_fn(|_| None);
    let flags = ["--index-url", "--channel", "--url", "--version"];
    for (i, flag) in flags.iter().enumerate() {
        out[i] = rr3_opt_use(args, flag)?;
    }
    Ok(out)
}

fn rr3_index_mode(args: &[String]) -> Rr3Res<bool> {
    let m = rr3_four_opt(args)?;
    match (&m[0], &m[1], &m[2], &m[3]) {
        (None, None, _, _) => Ok(false),
        (Some(_), Some(_), None, None) => Ok(true),
        _ => Err(rr3_use(
            "索引模式 --index-url/--channel 必须成对，且与 --url/--version 互斥".into(),
        )),
    }
}

fn rr3_idx_args(args: &[String]) -> Rr3Res<Rr3OnlineArgs> {
    let hit = update_index_cmd::rr3_query_hit(args)?;
    if hit.action != "update-available" {
        return Err(rr3_fail(format!(
            "索引判定 action={} latest={} min_supported={} serial={} reason={}（不执行升级）",
            hit.action, hit.version, hit.min_supported, hit.serial, hit.reason
        )));
    }
    let platform = rr3_req_arg(args, "--platform", "索引模式必须显式传 --platform")?;
    let board = rr3_req_arg(args, "--board", "索引模式必须显式传 --board")?;
    let current = rr3_req_arg(
        args,
        "--current-version",
        "索引模式必须显式传 --current-version",
    )?;
    let trust = Rr3FetchTrust::rr3_load();
    let (pubkey, pub_dir) = rr3_online_key_src(args, &trust)?;
    Ok(Rr3OnlineArgs {
        url: hit.base_url,
        platform,
        board,
        version: hit.version,
        current: Some(current),
        allow_downgrade: false,
        pubkey,
        pub_dir,
    })
}

fn rr3_online_pick(args: &[String]) -> Rr3Res<Rr3OnlineArgs> {
    if rr3_index_mode(args)? {
        rr3_idx_args(args)
    } else {
        rr3_online_args(args)
    }
}

/// online-upgrade 参数预检：拒 out-dir、解析在线参数（显式或索引模式）、确认门、解析升级四步参数。
fn rr3_online_pre(args: &[String]) -> Rr3Res<(Rr3OnlineArgs, Rr3UpArgs)> {
    rr3_no_out(args)?;
    let a = rr3_online_pick(args)?;
    rr3_up_confirm(args)?;
    rr3_up_args(args).map(|up| (a, up))
}

/// 读取 cmdline/bootconf 并执行标准四步升级（写槽+回读 → 上膛 → 切引导）。
fn rr3_online_exec(args: &[String], up: &Rr3UpArgs, c: &Rr3Checked) -> Rr3Res<String> {
    let cmdline = rr3_req_arg(args, "--cmdline", "online-upgrade 必须显式传 --cmdline")?;
    let bootconf = rr3_req_arg(args, "--bootconf", "online-upgrade 必须显式传 --bootconf")?;
    let active = rr3_up_active(Path::new(&cmdline), up.test_allow_cmdline)?;
    rr3_up_conf(Path::new(&bootconf), active).and_then(|_| rr3_up_exec(up, c, active))
}

/// online-upgrade 成功回执文案（下载摘要 + 四步升级回执）。
fn rr3_online_msg(a: &Rr3OnlineArgs, c: &Rr3Checked, done: &str) -> String {
    format!(
        "在线下载并验签通过（来源 {}，version={} bytes={} key_id={}）；\n{done}",
        a.url,
        c.version,
        c.bytes,
        sign::rr3_hex_encode(&c.key_id)
    )
}

/// `online-upgrade`：下载 → 验签 → 标准四步升级；临时工作目录用完即删。
pub(crate) fn rr3_cmd_online(args: &[String]) -> Rr3Res<String> {
    let (a, up) = rr3_online_pre(args)?;
    let work = Rr3WorkDir::rr3_new()?;
    let (image, manifest, sig) = rr3_download_all(
        &rr3_agent(),
        &a,
        &work.path,
        RR3_FETCH_IMG_MAX,
        RR3_FETCH_TEXT_MAX,
    )?;
    let c = rr3_verify_fetched(&a, &image, &manifest, &sig)?;
    rr3_online_exec(args, &up, &c).map(|done| rr3_online_msg(&a, &c, &done))
}

#[cfg(test)]
mod tests;

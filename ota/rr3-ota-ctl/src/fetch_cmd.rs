// SPDX-License-Identifier: Apache-2.0
//! 在线 OTA 下载链（M6 板上批收口）：`fetch` 只下载并验签，`online-upgrade`
//! 在临时工作目录完成下载 → 验签 → 标准四步升级（写对侧槽+回读 → 上膛 →
//! 切引导），任何一步失败都不碰槽位/env/引导并清理临时件。
//!
//! 安全边界：
//! - 只收 http/https URL；制品文件名由 platform/version 规范拼出，不接受调用方
//!   拼路径；每个文件有独立字节上限（镜像 512 MiB / 短文本 64 KiB），流式落盘，
//!   超限即断并删临时件；
//! - 下载件一律先过既有唯一验签链（[`crate::sign_cmd::rr3_check_pkg`]），并核对
//!   manifest 声明的 version/image 名与请求一致（防 URL/版本错配）；
//! - 临时工作目录独占新建（0700），Drop 时整目录删除；`fetch` 用户指定的
//!   `--out-dir` 只清自己写的 `.part` 残留，不删用户目录。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use rr_ota::sign;

use crate::args::{rr3_flag, rr3_opt_arg, rr3_use, rr3_val_arg};
use crate::sign_cmd::{rr3_check_pkg, rr3_downgrade_ok, rr3_key_src, Rr3Checked, Rr3VerifyArgs};
use crate::upgrade_cmd::{
    rr3_up_active, rr3_up_args, rr3_up_conf, rr3_up_confirm, rr3_up_exec, Rr3UpArgs,
};

/// 在线命令统一结果型（业务/IO 错 exit 1，用法错 exit 2）。
type Rr3Res<T> = Result<T, (String, ExitCode)>;

/// 镜像下载上限（512 MiB；rootfs 镜像量级远小于此，上限是防恶意/异常响应撑盘）。
const RR3_FETCH_IMG_MAX: u64 = 512 * 1024 * 1024;
/// 短文本（manifest/sig）下载上限（64 KiB；manifest 解析上限 4 KiB）。
const RR3_FETCH_TEXT_MAX: u64 = 64 * 1024;
/// 连接超时。
const RR3_FETCH_CONNECT_SECS: u64 = 15;
/// 单次读超时（流式下载按块续读）。
const RR3_FETCH_READ_SECS: u64 = 60;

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

/// 业务/IO 失败（exit 1）。
fn rr3_fail(msg: String) -> (String, ExitCode) {
    (msg, ExitCode::from(1))
}

/// URL 形制判据：http/https 且不含空白/控制字符。
fn rr3_url_ok(raw: &str) -> bool {
    let scheme = ["http://", "https://"].iter().any(|p| raw.starts_with(p));
    let clean = raw
        .bytes()
        .all(|b| !(b.is_ascii_control() | b.is_ascii_whitespace()));
    scheme & clean
}

/// URL 门：只收 http/https，去尾部 `/`；其余形制当场拒。
fn rr3_url_check(raw: &str) -> Rr3Res<String> {
    if rr3_url_ok(raw) {
        return Ok(raw.trim_end_matches('/').to_string());
    }
    Err(rr3_use(format!(
        "--url 只收 http:// 或 https:// 地址且不得含空白/控制字符（收到 \"{raw}\"）"
    )))
}

/// 必填字符串参数（缺一即用法错点名）。
fn rr3_req(args: &[String], flag: &str, why: &str) -> Rr3Res<String> {
    rr3_val_arg(args, flag, why).map_err(rr3_use)
}

/// 按表取四项必填参数（表驱动，缺项文案逐项点名）。
fn rr3_online_req(args: &[String]) -> Rr3Res<[String; 4]> {
    let mut out: [String; 4] = std::array::from_fn(|_| String::new());
    for (i, (flag, why)) in RR3_ONLINE_REQ.iter().enumerate() {
        out[i] = rr3_req(args, flag, why)?;
    }
    Ok(out)
}

/// 解析在线参数面（全部纯解析，不碰路径、不发网络）。
fn rr3_online_args(args: &[String]) -> Rr3Res<Rr3OnlineArgs> {
    let [url, platform, board, version] = rr3_online_req(args)?;
    let url = rr3_url_check(&url)?;
    let current = rr3_opt_arg(args, "--current-version").map_err(rr3_use)?;
    let allow_downgrade = rr3_flag(args, "--allow-downgrade");
    rr3_downgrade_ok(allow_downgrade, current.as_ref())?;
    let (pubkey, pub_dir) = rr3_key_src(args)?;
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

/// 规范文件名三元组（与 `rock3-tools/deploy/ota-bundle.sh` 同源命名）。
fn rr3_names(platform: &str, version: &str) -> (String, String, String) {
    let image = format!("rr3-rootfs-{platform}-{version}.img");
    let manifest = format!("{image}.manifest");
    let sig = format!("{image}.sig");
    (image, manifest, sig)
}

/// 基址 + 文件名 → URL（基址已去尾斜杠）。
fn rr3_url_join(base: &str, name: &str) -> String {
    format!("{base}/{name}")
}

/// 临时件路径（同目录 `.part`，写完整再 rename，避免半截文件被当成品）。
fn rr3_part_path(dst: &Path) -> PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// 建 HTTP 代理（超时封顶，无 gzip 解压面）。
fn rr3_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(RR3_FETCH_CONNECT_SECS))
        .timeout_read(Duration::from_secs(RR3_FETCH_READ_SECS))
        .timeout_write(Duration::from_secs(RR3_FETCH_READ_SECS))
        .build()
}

/// HTTP 请求失败 → 点名 URL 与状态/传输根因。
fn rr3_http_err(url: &str, e: ureq::Error) -> (String, ExitCode) {
    let why = match e {
        ureq::Error::Status(code, _) => format!("返回 HTTP {code}"),
        ureq::Error::Transport(t) => format!("传输错误（{t}）"),
    };
    rr3_fail(format!("下载失败：{url} {why}"))
}

/// Content-Length 预检：声明值超上限即拒，不先落盘。
fn rr3_http_clen(resp: &ureq::Response, url: &str, max: u64) -> Rr3Res<()> {
    let declared = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > max);
    if let Some(n) = declared {
        return Err(rr3_fail(format!(
            "下载拒绝：{url} 声明 {n}B 超过上限 {max}B"
        )));
    }
    Ok(())
}

/// 发起请求并校验 200 与声明长度。
fn rr3_http_open(agent: &ureq::Agent, url: &str, max: u64) -> Rr3Res<ureq::Response> {
    let resp = agent.get(url).call().map_err(|e| rr3_http_err(url, e))?;
    let code = resp.status();
    if code == 200 {
        return rr3_http_clen(&resp, url, max).map(|()| resp);
    }
    Err(rr3_fail(format!("下载失败：{url} 返回 HTTP {code}")))
}

/// `.part` 临时件守卫：未 `rr3_keep` 前 Drop 自动删除，任何失败路径都不留残件。
struct Rr3Part {
    path: PathBuf,
    armed: bool,
}

impl Rr3Part {
    fn rr3_create(dst: &Path) -> Rr3Res<(Self, File)> {
        let path = rr3_part_path(dst);
        File::create(&path)
            .map_err(|e| rr3_fail(format!("创建临时件 {} 失败：{e}", path.display())))
            .map(|file| (Self { path, armed: true }, file))
    }

    fn rr3_keep(&mut self) {
        self.armed = false;
    }
}

impl Drop for Rr3Part {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// 流式复制到临时件并执行字节上限（reader 已 take(max+1)）。
fn rr3_http_copy(reader: &mut impl Read, file: &mut File, url: &str, max: u64) -> Rr3Res<u64> {
    let total =
        std::io::copy(reader, file).map_err(|e| rr3_fail(format!("下载读写失败：{url}（{e}）")))?;
    if total > max {
        return Err(rr3_fail(format!("下载拒绝：{url} 超过上限 {max}B")));
    }
    Ok(total)
}

/// 临时件 fsync 后原子落位；失败由守卫清理 `.part`。
fn rr3_http_commit(mut part: Rr3Part, file: File, dst: &Path, total: u64) -> Rr3Res<u64> {
    file.sync_all()
        .map_err(|e| rr3_fail(format!("fsync 临时件失败：{e}")))?;
    drop(file);
    std::fs::rename(&part.path, dst)
        .map_err(|e| rr3_fail(format!("落位 {} 失败：{e}", dst.display())))?;
    part.rr3_keep();
    Ok(total)
}

/// 流式下载单个文件到 `dst`：非 200 / 超上限 / 传输失败均显式回错并删 `.part`。
fn rr3_http_get(agent: &ureq::Agent, url: &str, dst: &Path, max: u64) -> Rr3Res<u64> {
    let resp = rr3_http_open(agent, url, max)?;
    let (part, mut file) = Rr3Part::rr3_create(dst)?;
    let mut reader = resp.into_reader().take(max + 1);
    let total = rr3_http_copy(&mut reader, &mut file, url, max)?;
    rr3_http_commit(part, file, dst, total)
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

/// unix 下把目录/文件权限收成 0700（尽力而为，失败不阻断主流程）。
fn rr3_chmod_700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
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

/// 校验并准备输出目录（存在须是目录；不存在则新建，unix 下 0700）。
fn rr3_out_dir(raw: &str) -> Rr3Res<PathBuf> {
    let dir = PathBuf::from(raw);
    if dir.exists() && !dir.is_dir() {
        return Err((
            format!("--out-dir {} 不是目录", dir.display()),
            ExitCode::from(2),
        ));
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| rr3_fail(format!("创建输出目录 {} 失败：{e}", dir.display())))?;
    rr3_chmod_700(&dir);
    Ok(dir)
}

/// `fetch` 输出目录参数（必填 + 目录形制校验）。
fn rr3_fetch_out(args: &[String]) -> Rr3Res<PathBuf> {
    let raw = rr3_req(args, "--out-dir", "fetch 必须显式传 --out-dir <输出目录>")?;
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
    rr3_opt_arg(args, "--out-dir")
        .map_err(rr3_use)
        .and_then(|v| {
            v.is_none().then_some(()).ok_or_else(|| {
                rr3_use("online-upgrade 不接受 --out-dir（使用独占临时工作目录并自动清理）".into())
            })
        })
}

/// online-upgrade 参数预检：拒 out-dir、解析在线参数、确认门、解析升级四步参数。
fn rr3_online_pre(args: &[String]) -> Rr3Res<(Rr3OnlineArgs, Rr3UpArgs)> {
    rr3_no_out(args)?;
    let a = rr3_online_args(args)?;
    rr3_up_confirm(args)?;
    rr3_up_args(args).map(|up| (a, up))
}

/// 读取 cmdline/bootconf 并执行标准四步升级（写槽+回读 → 上膛 → 切引导）。
fn rr3_online_exec(args: &[String], up: &Rr3UpArgs, c: &Rr3Checked) -> Rr3Res<String> {
    let cmdline =
        rr3_val_arg(args, "--cmdline", "online-upgrade 必须显式传 --cmdline").map_err(rr3_use)?;
    let bootconf =
        rr3_val_arg(args, "--bootconf", "online-upgrade 必须显式传 --bootconf").map_err(rr3_use)?;
    let active = rr3_up_active(Path::new(&cmdline))?;
    rr3_up_conf(Path::new(&bootconf), active).and_then(|conf| rr3_up_exec(up, c, active, &conf))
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

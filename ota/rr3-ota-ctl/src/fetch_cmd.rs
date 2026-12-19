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
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use rr_ota::sign;

use crate::args::{rr3_flag, rr3_opt_arg, rr3_use, rr3_val_arg};
use crate::sign_cmd::{rr3_check_pkg, rr3_downgrade_ok, rr3_key_src, Rr3Checked, Rr3VerifyArgs};
use crate::upgrade_cmd::{rr3_up_active, rr3_up_args, rr3_up_conf, rr3_up_confirm, rr3_up_exec};

/// 镜像下载上限（512 MiB；rootfs 镜像量级远小于此，上限是防恶意/异常响应撑盘）。
const RR3_FETCH_IMG_MAX: u64 = 512 * 1024 * 1024;
/// 短文本（manifest/sig）下载上限（64 KiB；manifest 解析上限 4 KiB）。
const RR3_FETCH_TEXT_MAX: u64 = 64 * 1024;
/// 连接超时。
const RR3_FETCH_CONNECT_SECS: u64 = 15;
/// 单次读超时（流式下载按块续读）。
const RR3_FETCH_READ_SECS: u64 = 60;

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

/// URL 门：只收 http/https，去尾部 `/`；其余形制当场拒。
fn rr3_url_check(raw: &str) -> Result<String, (String, ExitCode)> {
    if !(raw.starts_with("http://") || raw.starts_with("https://")) {
        return Err(rr3_use(format!(
            "--url 只收 http:// 或 https:// 地址（收到 \"{raw}\"）"
        )));
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(rr3_use("--url 不得含空白或控制字符".into()));
    }
    Ok(raw.trim_end_matches('/').to_string())
}

/// 必填字符串参数（缺一即用法错点名）。
fn rr3_req(args: &[String], flag: &str, why: &str) -> Result<String, (String, ExitCode)> {
    rr3_val_arg(args, flag, why).map_err(rr3_use)
}

/// 解析在线参数面（全部纯解析，不碰路径、不发网络）。
fn rr3_online_args(args: &[String]) -> Result<Rr3OnlineArgs, (String, ExitCode)> {
    let url = rr3_url_check(&rr3_req(
        args,
        "--url",
        "在线升级必须显式传 --url <制品基址>",
    )?)?;
    let platform = rr3_req(args, "--platform", "在线升级必须显式传 --platform <平台>")?;
    let board = rr3_req(args, "--board", "在线升级必须显式传 --board <板型>")?;
    let version = rr3_req(args, "--version", "在线升级必须显式传 --version <目标版本>")?;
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

/// 流式下载单个文件到 `dst`：非 200 / 超上限 / 传输失败均显式回错并删 `.part`。
fn rr3_http_get(
    agent: &ureq::Agent,
    url: &str,
    dst: &Path,
    max: u64,
) -> Result<u64, (String, ExitCode)> {
    let fail = |msg: String| (msg, ExitCode::from(1));
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => fail(format!("下载失败：{url} 返回 HTTP {code}")),
        ureq::Error::Transport(t) => fail(format!("下载失败：{url} 传输错误（{t}）")),
    })?;
    if resp.status() != 200 {
        return Err(fail(format!("下载失败：{url} 返回 HTTP {}", resp.status())));
    }
    if let Some(len) = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
    {
        if len > max {
            return Err(fail(format!("下载拒绝：{url} 声明 {len}B 超过上限 {max}B")));
        }
    }
    let part = rr3_part_path(dst);
    let mut file = File::create(&part)
        .map_err(|e| fail(format!("创建临时件 {} 失败：{e}", part.display())))?;
    let mut reader = resp.into_reader().take(max + 1);
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(fail(format!("下载读取失败：{url}（{e}）")));
            }
        };
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max {
            let _ = std::fs::remove_file(&part);
            return Err(fail(format!("下载拒绝：{url} 超过上限 {max}B")));
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            let _ = std::fs::remove_file(&part);
            return Err(fail(format!("写临时件 {} 失败：{e}", part.display())));
        }
    }
    if let Err(e) = file.sync_all() {
        let _ = std::fs::remove_file(&part);
        return Err(fail(format!("fsync 临时件 {} 失败：{e}", part.display())));
    }
    drop(file);
    if let Err(e) = std::fs::rename(&part, dst) {
        let _ = std::fs::remove_file(&part);
        return Err(fail(format!("落位 {} 失败：{e}", dst.display())));
    }
    Ok(total)
}

/// 下载三件套到 `dir`（image/manifest/sig），返回三路径。
fn rr3_download_all(
    agent: &ureq::Agent,
    a: &Rr3OnlineArgs,
    dir: &Path,
    img_max: u64,
    text_max: u64,
) -> Result<(PathBuf, PathBuf, PathBuf), (String, ExitCode)> {
    let (img_name, man_name, sig_name) = rr3_names(&a.platform, &a.version);
    let image = dir.join(&img_name);
    let manifest = dir.join(&man_name);
    let sig = dir.join(&sig_name);
    rr3_http_get(agent, &rr3_url_join(&a.url, &man_name), &manifest, text_max)?;
    rr3_http_get(agent, &rr3_url_join(&a.url, &sig_name), &sig, text_max)?;
    rr3_http_get(agent, &rr3_url_join(&a.url, &img_name), &image, img_max)?;
    Ok((image, manifest, sig))
}

/// 下载件走唯一验签链，并核对 manifest 的 version/image 名与请求/规范名一致
/// （防"URL 指 0.0.9 实际签的是 0.0.8"这类错配）。
fn rr3_verify_fetched(
    a: &Rr3OnlineArgs,
    image: &Path,
    manifest: &Path,
    sig: &Path,
) -> Result<Rr3Checked, (String, ExitCode)> {
    let va = Rr3VerifyArgs {
        manifest: manifest.to_path_buf(),
        sig: sig.to_path_buf(),
        pubkey: a.pubkey.clone(),
        pub_dir: a.pub_dir.clone(),
        image: Some(image.to_path_buf()),
        platform: Some(a.platform.clone()),
        board: Some(a.board.clone()),
        current: a.current.clone(),
        allow_downgrade: a.allow_downgrade,
    };
    let c = rr3_check_pkg(&va)?;
    if c.version != a.version {
        return Err((
            format!(
                "版本错配：请求 version={} 但 manifest 签的是 version={}",
                a.version, c.version
            ),
            ExitCode::from(1),
        ));
    }
    let m = sign::rr3_manifest_parse(&c.manifest)
        .map_err(|e| (format!("manifest 非法：{e}"), ExitCode::from(1)))?;
    let want = rr3_names(&a.platform, &a.version).0;
    if m.image != want {
        return Err((
            format!(
                "镜像名错配：manifest image={} 与规范名 {want} 不一致",
                m.image
            ),
            ExitCode::from(1),
        ));
    }
    Ok(c)
}

/// 独占新建临时工作目录（0700），Drop 时整目录删除。
struct Rr3WorkDir {
    path: PathBuf,
}

impl Rr3WorkDir {
    fn rr3_new() -> Result<Self, (String, ExitCode)> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for seq in 0..64u32 {
            let path = base.join(format!("rr3-ota-online-{pid}-{seq}"));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                    }
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err((
                        format!("创建临时工作目录 {} 失败：{e}", path.display()),
                        ExitCode::from(1),
                    ));
                }
            }
        }
        Err((
            "创建临时工作目录失败：候选名全部被占".to_string(),
            ExitCode::from(1),
        ))
    }
}

impl Drop for Rr3WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 校验并准备输出目录（存在须是目录；不存在则新建，unix 下 0700）。
fn rr3_out_dir(raw: &str) -> Result<PathBuf, (String, ExitCode)> {
    let dir = PathBuf::from(raw);
    if dir.exists() && !dir.is_dir() {
        return Err((
            format!("--out-dir {} 不是目录", dir.display()),
            ExitCode::from(2),
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|e| {
        (
            format!("创建输出目录 {} 失败：{e}", dir.display()),
            ExitCode::from(1),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// `fetch`：下载到 `--out-dir` 并验签，只落盘不碰槽位/env/引导。
pub(crate) fn rr3_cmd_fetch(args: &[String]) -> Result<String, (String, ExitCode)> {
    let a = rr3_online_args(args)?;
    let out = rr3_out_dir(&rr3_req(
        args,
        "--out-dir",
        "fetch 必须显式传 --out-dir <输出目录>",
    )?)?;
    let agent = rr3_agent();
    let (image, manifest, sig) =
        rr3_download_all(&agent, &a, &out, RR3_FETCH_IMG_MAX, RR3_FETCH_TEXT_MAX)?;
    let c = rr3_verify_fetched(&a, &image, &manifest, &sig)?;
    Ok(format!(
        "下载并验签通过：kind={} platform={} board={} version={} bytes={} key_id={} image={}（来源 {}）",
        c.kind,
        c.platform,
        c.board,
        c.version,
        c.bytes,
        sign::rr3_hex_encode(&c.key_id),
        c.image.display(),
        a.url
    ))
}

/// `online-upgrade`：下载 → 验签 → 标准四步升级；临时工作目录用完即删。
pub(crate) fn rr3_cmd_online_upgrade(args: &[String]) -> Result<String, (String, ExitCode)> {
    if rr3_opt_arg(args, "--out-dir").map_err(rr3_use)?.is_some() {
        return Err(rr3_use(
            "online-upgrade 不接受 --out-dir（使用独占临时工作目录并自动清理）".into(),
        ));
    }
    let a = rr3_online_args(args)?;
    rr3_up_confirm(args)?;
    let up = rr3_up_args(args)?;
    let work = Rr3WorkDir::rr3_new()?;
    let agent = rr3_agent();
    let (image, manifest, sig) = rr3_download_all(
        &agent,
        &a,
        &work.path,
        RR3_FETCH_IMG_MAX,
        RR3_FETCH_TEXT_MAX,
    )?;
    let c = rr3_verify_fetched(&a, &image, &manifest, &sig)?;
    let cmdline =
        rr3_val_arg(args, "--cmdline", "online-upgrade 必须显式传 --cmdline").map_err(rr3_use)?;
    let bootconf =
        rr3_val_arg(args, "--bootconf", "online-upgrade 必须显式传 --bootconf").map_err(rr3_use)?;
    let active = rr3_up_active(Path::new(&cmdline))?;
    let conf_text = rr3_up_conf(Path::new(&bootconf), active)?;
    let done = rr3_up_exec(&up, &c, active, &conf_text)?;
    Ok(format!(
        "在线下载并验签通过（来源 {}，version={} bytes={} key_id={}）；\n{done}",
        a.url,
        c.version,
        c.bytes,
        sign::rr3_hex_encode(&c.key_id)
    ))
}

#[cfg(test)]
mod tests;

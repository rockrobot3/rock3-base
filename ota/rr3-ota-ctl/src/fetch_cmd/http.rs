// SPDX-License-Identifier: Apache-2.0
//! 在线 OTA HTTP 下载原语（`fetch_cmd` 子模块）：URL 形制门、规范文件名、
//! 限流限时流式下载、`.part` 守卫与 fsync+rename 原子落位。
//!
//! 安全边界：只收 http/https；每个文件独立字节上限（镜像 512 MiB / 短文本
//! 64 KiB），先查 Content-Length 再流式复制，超限即断；任何失败由 `.part`
//! 守卫删临时件，不留半截成品。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::args::rr3_use;

/// 在线命令统一结果型（业务/IO 错 exit 1，用法错 exit 2）。
pub(super) type Rr3Res<T> = Result<T, (String, ExitCode)>;

/// 镜像下载上限（512 MiB；rootfs 镜像量级远小于此，上限是防恶意/异常响应撑盘）。
pub(super) const RR3_FETCH_IMG_MAX: u64 = 512 * 1024 * 1024;
/// 短文本（manifest/sig）下载上限（64 KiB；manifest 解析上限 4 KiB）。
pub(super) const RR3_FETCH_TEXT_MAX: u64 = 64 * 1024;
/// 连接超时。
const RR3_FETCH_CONNECT_SECS: u64 = 15;
/// 单次读超时（流式下载按块续读）。
const RR3_FETCH_READ_SECS: u64 = 60;

/// 业务/IO 失败（exit 1）。
pub(super) fn rr3_fail(msg: String) -> (String, ExitCode) {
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
pub(super) fn rr3_url_check(raw: &str) -> Rr3Res<String> {
    if rr3_url_ok(raw) {
        return Ok(raw.trim_end_matches('/').to_string());
    }
    Err(rr3_use(format!(
        "--url 只收 http:// 或 https:// 地址且不得含空白/控制字符（收到 \"{raw}\"）"
    )))
}

/// 规范文件名三元组（与 `rock3-tools/deploy/ota-bundle.sh` 同源命名）。
pub(super) fn rr3_names(platform: &str, version: &str) -> (String, String, String) {
    let image = format!("rr3-rootfs-{platform}-{version}.img");
    let manifest = format!("{image}.manifest");
    let sig = format!("{image}.sig");
    (image, manifest, sig)
}

/// 基址 + 文件名 → URL（基址已去尾斜杠）。
pub(super) fn rr3_url_join(base: &str, name: &str) -> String {
    format!("{base}/{name}")
}

/// 临时件路径（同目录 `.part`，写完整再 rename，避免半截文件被当成品）。
fn rr3_part_path(dst: &Path) -> PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// 建 HTTP 代理（超时封顶，无 gzip 解压面）。
///
/// `redirects(0)`：host 允许表只校验首跳 URL；跟随 3xx 会把请求发往表外主机
/// （允许表绕过 / SSRF）。3xx 由 [`rr3_http_open`] 点名拒绝。
pub(super) fn rr3_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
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
    if (300..400).contains(&code) {
        return Err(rr3_fail(format!(
            "下载拒绝：{url} 返回 HTTP {code}（重定向不跟随：host 允许表只约束请求目标）"
        )));
    }
    Err(rr3_fail(format!("下载失败：{url} 返回 HTTP {code}")))
}

/// `.part` 临时件守卫：未 `rr3_keep` 前 Drop 自动删除，任何失败路径都不留残件。
struct Rr3Part {
    path: PathBuf,
    armed: bool,
}

impl Rr3Part {
    /// 独占建 `.part`（先清残留再 `create_new`，unix 下建时即 0600）：与
    /// rr-ipc persist 的 tmp 同一纪律——`File::create` 会跟预置符号链接写穿，
    /// root 侧下载器不得变成任意文件截断器。
    fn rr3_create(dst: &Path) -> Rr3Res<(Self, File)> {
        let path = rr3_part_path(dst);
        let _ = std::fs::remove_file(&path);
        let mut opt = std::fs::OpenOptions::new();
        opt.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opt.mode(0o600);
        }
        opt.open(&path)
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
    // 父目录 fsync（尽力而为）：rename 的目录项掉电后仍成立，与 persist 同口径。
    let _ = rr_ipc::rr3_sync_dir(dst);
    Ok(total)
}

/// 流式下载单个文件到 `dst`：非 200 / 超上限 / 传输失败均显式回错并删 `.part`。
pub(super) fn rr3_http_get(agent: &ureq::Agent, url: &str, dst: &Path, max: u64) -> Rr3Res<u64> {
    let resp = rr3_http_open(agent, url, max)?;
    let (part, mut file) = Rr3Part::rr3_create(dst)?;
    let mut reader = resp.into_reader().take(max + 1);
    let total = rr3_http_copy(&mut reader, &mut file, url, max)?;
    rr3_http_commit(part, file, dst, total)
}

/// unix 下把目录/文件权限收成 0700（尽力而为，失败不阻断主流程）。
pub(super) fn rr3_chmod_700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
}

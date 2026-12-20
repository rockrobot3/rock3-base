// SPDX-License-Identifier: Apache-2.0
//! 在线下载信任面（`fetch_cmd` 子模块）：URL scheme 白名单（https）+ host 允许表、
//! 公钥受控密钥目录（root 属主、组/其他不可写）。策略表由装配数据注入的环境
//! 变量 `RR3_OTA_TRUST_HOSTS` / `RR3_OTA_TRUST_KEYS` 提供；缺表即空表，fail-closed。
//! 测试构建放行本地回环 http 与临时目录，生产面不放行。

use std::path::{Path, PathBuf};

use crate::args::rr3_use;

use super::http::{rr3_fail, Rr3Res};

/// 在线命令信任表（装配数据注入；测试构建放行本地回环 http 与临时目录）。
pub(super) struct Rr3FetchTrust {
    pub(super) hosts: Vec<String>,
    pub(super) allow_http: bool,
    pub(super) key_dirs: Vec<PathBuf>,
    pub(super) require_root_keys: bool,
}

impl Rr3FetchTrust {
    /// 装载信任表：测试构建用固定本地夹具，生产面只读装配环境变量。
    pub(super) fn rr3_load() -> Self {
        #[cfg(test)]
        {
            Self {
                hosts: vec!["127.0.0.1".into()],
                allow_http: true,
                key_dirs: vec![std::env::temp_dir(), PathBuf::from("/tmp")],
                require_root_keys: false,
            }
        }
        #[cfg(not(test))]
        {
            let split = |var: &str, sep: char| -> Vec<String> {
                std::env::var(var)
                    .ok()
                    .map(|v| {
                        v.split(sep)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            Self {
                hosts: split("RR3_OTA_TRUST_HOSTS", ',')
                    .into_iter()
                    .map(|h| h.to_ascii_lowercase())
                    .collect(),
                // 回环 HTTP 显式装配开关（仅本地冒烟/离线演练显式设 1；缺省 false）。
                allow_http: std::env::var("RR3_OTA_TRUST_ALLOW_HTTP").is_ok_and(|v| v == "1"),
                key_dirs: split("RR3_OTA_TRUST_KEYS", ':')
                    .into_iter()
                    .map(PathBuf::from)
                    .collect(),
                require_root_keys: true,
            }
        }
    }

    /// URL：scheme 白名单（生产面只收 https；显式装配开关下仅放行回环 http）+ host 允许表。
    pub(super) fn rr3_url_chk(&self, raw: &str) -> Rr3Res<String> {
        let (rest, is_http) = rr3_url_split(raw, self.allow_http)?;
        let host =
            rr3_url_host(rest).ok_or_else(|| rr3_fail(format!("--url 缺合法 host：{raw}")))?;
        if rr3_http_host_bad(is_http, &host) {
            return Err(rr3_fail(format!(
                "--url http 仅放行回环地址（收到 host {host}）"
            )));
        }
        self.rr3_host_allow(&host)?;
        Ok(raw.trim_end_matches('/').to_string())
    }

    /// host 允许表判据：空表 fail-closed 拒；不在表内点名拒。
    fn rr3_host_allow(&self, host: &str) -> Rr3Res<()> {
        if self.hosts.is_empty() {
            return Err(rr3_fail(
                "--url host 允许表为空（装配数据未注入，fail-closed 拒）".into(),
            ));
        }
        if self.hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            return Ok(());
        }
        Err(rr3_fail(format!(
            "--url host {host} 不在装配数据 host 允许表内"
        )))
    }

    /// 公钥路径：词法拒 `..` → 解析符号链接 → 受控密钥目录 + root 属主校验。
    pub(super) fn rr3_key_chk(&self, key: &str, path: &Path) -> Rr3Res<()> {
        let raw = path.to_string_lossy().into_owned();
        let p = PathBuf::from(&raw);
        if rr3_key_path_bad(&raw, &p) {
            return Err(rr3_fail(format!(
                "--{key} 路径 {raw} 非法（须绝对路径且不得含 .. 穿越分量）"
            )));
        }
        let resolved = rr3_fetch_resolve(&p, key)?;
        let base = self.rr3_key_base(&resolved, key)?;
        self.rr3_key_meta(&base, key)
    }

    fn rr3_key_base(&self, resolved: &Path, key: &str) -> Rr3Res<PathBuf> {
        if self.key_dirs.is_empty() {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录表为空（装配数据未注入，fail-closed 拒）"
            )));
        }
        rr3_key_dir_find(&self.key_dirs, resolved, key)
    }

    #[cfg(unix)]
    fn rr3_key_meta(&self, dir: &Path, key: &str) -> Rr3Res<()> {
        use std::os::unix::fs::MetadataExt;
        if !self.require_root_keys {
            return Ok(());
        }
        let md = std::fs::metadata(dir).map_err(|e| {
            rr3_fail(format!(
                "--{key} 受控密钥目录 {} 不可读：{e}",
                dir.display()
            ))
        })?;
        let euid = rr3_euid();
        if !rr3_key_owner_ok(md.uid(), euid) {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录 {} 属主 uid={} 既非 root 也非进程自身（euid={euid}），拒自签公钥",
                dir.display(),
                md.uid()
            )));
        }
        if md.mode() & 0o022 != 0 {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录 {} 可被组/其他写，拒用",
                dir.display()
            )));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn rr3_key_meta(&self, _dir: &Path, key: &str) -> Rr3Res<()> {
        if self.require_root_keys {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录无法校验 root 属主（非 unix 平台）"
            )));
        }
        Ok(())
    }
}

/// 公钥路径解析：存在则 canonicalize；不存在则解析父目录后拼名。
fn rr3_fetch_resolve(p: &Path, key: &str) -> Rr3Res<PathBuf> {
    if std::fs::symlink_metadata(p).is_ok() {
        return std::fs::canonicalize(p)
            .map_err(|e| rr3_fail(format!("--{key} 路径 {} 解析失败：{e}", p.display())));
    }
    rr3_resolve_missing(p, key)
}

/// 路径尚不存在：解析父目录真身并拼回文件名（词法穿越由调用方先拒）。
fn rr3_resolve_missing(p: &Path, key: &str) -> Rr3Res<PathBuf> {
    let par = p
        .parent()
        .ok_or_else(|| rr3_fail(format!("--{key} 路径 {} 缺父目录", p.display())))?;
    let name = p
        .file_name()
        .ok_or_else(|| rr3_fail(format!("--{key} 路径 {} 缺文件名", p.display())))?;
    let base = std::fs::canonicalize(par)
        .map_err(|e| rr3_fail(format!("--{key} 路径 {} 父目录不可解析：{e}", p.display())))?;
    Ok(base.join(name))
}

/// 在受控密钥目录表里找解析后路径的前缀归属（命中即返回目录真身）。
fn rr3_key_dir_find(dirs: &[PathBuf], resolved: &Path, key: &str) -> Rr3Res<PathBuf> {
    dirs.iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .find(|b| resolved.starts_with(b))
        .ok_or_else(|| {
            rr3_fail(format!(
                "--{key} 路径 {} 不在受控密钥目录内（拒客户端自签公钥路径）",
                resolved.display()
            ))
        })
}

/// URL authority → 小写 host（剥离 userinfo 与端口；支持 `[IPv6]`）。
///
/// authority 在 `/`、`?`、`#`、`\` 任一出现处终止：`https://evil.test?@allowed.test`
/// 的真实 host 是 `evil.test`（`?` 之后是 query），只按 `/` 切会把 query 里的
/// `@allowed.test` 误当 host 通过允许表（SSRF 绕过）；`\` 在 http(s) 的 WHATWG
/// 解析里等价路径分隔符，同样终止 authority。端口位必须是纯数字（空端口也拒）。
fn rr3_url_host(rest: &str) -> Option<String> {
    let auth = rest.split(['/', '?', '#', '\\']).next()?;
    if auth.is_empty() {
        return None;
    }
    let hp = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = rr3_authority_host(hp)?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// authority 内 `host[:port]` → host；`[IPv6]` 走括号分支，端口位纯数字校验。
fn rr3_authority_host(hp: &str) -> Option<String> {
    if let Some(v6) = hp.strip_prefix('[') {
        return rr3_ipv6_host(v6);
    }
    let Some((h, port)) = hp.split_once(':') else {
        return Some(hp.to_string());
    };
    rr3_port_ok(port).then(|| h.to_string())
}

/// `[` 之后的部分：`<addr>]<tail>`，tail 只能为空或 `:端口`。
fn rr3_ipv6_host(v6: &str) -> Option<String> {
    let end = v6.find(']')?;
    if !rr3_ipv6_tail_ok(&v6[end + 1..]) {
        return None;
    }
    Some(format!("[{}]", &v6[..end]))
}

/// IPv6 括号后的尾巴：空合法，否则必须是 `:纯数字端口`。
fn rr3_ipv6_tail_ok(tail: &str) -> bool {
    tail.is_empty() || tail.strip_prefix(':').is_some_and(rr3_port_ok)
}

/// 端口位：非空且全 ASCII 数字。
fn rr3_port_ok(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
}

/// http 仅在回环地址上放行；https 不受此门限制。
fn rr3_http_host_bad(is_http: bool, host: &str) -> bool {
    is_http && !rr3_is_loopback(host)
}

/// 路径词法门：含 NUL、非绝对、或带 `..` 穿越分量一律非法。
fn rr3_key_path_bad(raw: &str, p: &Path) -> bool {
    raw.contains('\0')
        || !p.is_absolute()
        || p.components().any(|c| c == std::path::Component::ParentDir)
}

/// 受控目录属主必须是 root 或进程自身 euid。
#[cfg(unix)]
fn rr3_key_owner_ok(uid: u32, euid: u32) -> bool {
    uid == 0 || uid == euid
}

/// URL scheme 拆分与门：只收 https（或 allow_http 下的 http），其它一律用法错拒。
fn rr3_url_split(raw: &str, allow_http: bool) -> Rr3Res<(&str, bool)> {
    if let Some(r) = raw.strip_prefix("https://") {
        return Ok((r, false));
    }
    if let Some(r) = raw.strip_prefix("http://") {
        if allow_http {
            return Ok((r, true));
        }
    }
    Err(rr3_use(format!(
        "--url 只收 https:// 地址（拒绝 http:// 等其它 scheme，收到 \"{raw}\"）"
    )))
}

/// 回环主机判定（仅本地冒烟/离线演练的 http 放行面）。
fn rr3_is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "[::1]" | "localhost")
}

/// 进程有效 uid（读 /proc/self/status；读不到或解析失败返回 u32::MAX，即只认 root 属主）。
fn rr3_euid() -> u32 {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open("/proc/self/status") else {
        return u32::MAX;
    };
    let mut status = String::new();
    if f.by_ref().take(8192).read_to_string(&mut status).is_err() {
        return u32::MAX;
    }
    rr3_status_uid(&status).unwrap_or(u32::MAX)
}

/// 从 `/proc/self/status` 文本取 `Uid:` 行第二列（euid）。
fn rr3_status_uid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(1)?.parse::<u32>().ok()
}

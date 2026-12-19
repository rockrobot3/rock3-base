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
            return Self {
                hosts: vec!["127.0.0.1".into()],
                allow_http: true,
                key_dirs: vec![std::env::temp_dir(), PathBuf::from("/tmp")],
                require_root_keys: false,
            };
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
                allow_http: false,
                key_dirs: split("RR3_OTA_TRUST_KEYS", ':')
                    .into_iter()
                    .map(PathBuf::from)
                    .collect(),
                require_root_keys: true,
            }
        }
    }

    /// URL：scheme 白名单（生产面只收 https）+ host 允许表。
    pub(super) fn rr3_url_chk(&self, raw: &str) -> Rr3Res<String> {
        let rest = if let Some(r) = raw.strip_prefix("https://") {
            r
        } else if self.allow_http {
            raw.strip_prefix("http://").ok_or_else(|| {
                rr3_use(format!(
                    "--url 只收 https:// 地址（拒绝其它 scheme，收到 \"{raw}\"）"
                ))
            })?
        } else {
            return Err(rr3_use(format!(
                "--url 只收 https:// 地址（拒 http:// 等其它 scheme，收到 \"{raw}\"）"
            )));
        };
        let host = rr3_url_host(rest)
            .ok_or_else(|| rr3_fail(format!("--url 缺合法 host：{raw}")))?;
        if self.hosts.is_empty() {
            return Err(rr3_fail(
                "--url host 允许表为空（装配数据未注入，fail-closed 拒）".into(),
            ));
        }
        if self.hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            return Ok(raw.trim_end_matches('/').to_string());
        }
        Err(rr3_fail(format!(
            "--url host {host} 不在装配数据 host 允许表内"
        )))
    }

    /// 公钥路径：词法拒 `..` → 解析符号链接 → 受控密钥目录 + root 属主校验。
    pub(super) fn rr3_key_chk(&self, key: &str, path: &Path) -> Rr3Res<()> {
        let raw = path.to_string_lossy().into_owned();
        let p = PathBuf::from(&raw);
        let bad = raw.contains('\0')
            || !p.is_absolute()
            || p.components().any(|c| c == std::path::Component::ParentDir);
        if bad {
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
        self.key_dirs
            .iter()
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .find(|b| resolved.starts_with(b))
            .ok_or_else(|| {
                rr3_fail(format!(
                    "--{key} 路径 {} 不在受控密钥目录内（拒客户端自签公钥路径）",
                    resolved.display()
                ))
            })
    }

    #[cfg(unix)]
    fn rr3_key_meta(&self, dir: &Path, key: &str) -> Rr3Res<()> {
        use std::os::unix::fs::MetadataExt;
        if !self.require_root_keys {
            return Ok(());
        }
        let md = std::fs::metadata(dir).map_err(|e| {
            rr3_fail(format!("--{key} 受控密钥目录 {} 不可读：{e}", dir.display()))
        })?;
        if md.uid() != 0 {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录 {} 非 root 属主（uid={}），拒自签公钥",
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

/// URL authority → 小写 host（剥离 userinfo 与端口；支持 `[IPv6]`）。
fn rr3_url_host(rest: &str) -> Option<String> {
    let auth = rest.split('/').next()?;
    if auth.is_empty() {
        return None;
    }
    let hp = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = if let Some(v6) = hp.strip_prefix('[') {
        format!("[{}]", v6.split(']').next()?)
    } else {
        hp.split(':').next()?.to_string()
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

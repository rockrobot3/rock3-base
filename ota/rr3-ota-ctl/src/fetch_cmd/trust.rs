// SPDX-License-Identifier: Apache-2.0
//! 在线下载信任面（`fetch_cmd` 子模块）：URL scheme 白名单（https）+ host 允许表、
//! 公钥受控密钥目录（root 属主、组/其他不可写）。策略表由装配数据注入的环境
//! 变量 `RR3_OTA_TRUST_HOSTS` / `RR3_OTA_TRUST_KEYS` 提供；缺表即空表，fail-closed。
//! 测试构建放行本地回环 http 与临时目录，生产面不放行。

use std::path::{Path, PathBuf};

use rr_ipc::url::rr3_url_host;

use crate::args::rr3_use;

use crate::args::rr3_fail;

use super::http::Rr3Res;

/// 在线命令信任表（装配数据注入；测试构建放行本地回环 http 与临时目录）。
pub(crate) struct Rr3FetchTrust {
    pub(super) hosts: Vec<String>,
    pub(super) allow_http: bool,
    pub(super) key_dirs: Vec<PathBuf>,
    pub(super) require_root_keys: bool,
}

impl Rr3FetchTrust {
    /// 装载信任表：测试构建用固定本地夹具，生产面只读装配环境变量。
    pub(crate) fn rr3_load() -> Self {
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
            use crate::args::{rr3_env_is_one, rr3_env_of};

            let split = |var: &str, sep: char| -> Vec<String> {
                rr3_env_of(var, std::env::var_os(var))
                    .unwrap_or_else(|e| {
                        eprintln!("{e}");
                        None
                    })
                    .unwrap_or_default()
                    .split(sep)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            };
            Self {
                hosts: split("RR3_OTA_TRUST_HOSTS", ',')
                    .into_iter()
                    .map(|h| h.to_ascii_lowercase())
                    .collect(),
                // 回环 HTTP 显式装配开关（仅本地冒烟/离线演练显式设 1；缺省 false）。
                allow_http: rr3_env_is_one("RR3_OTA_TRUST_ALLOW_HTTP"),
                key_dirs: split("RR3_OTA_TRUST_KEYS", ':')
                    .into_iter()
                    .map(PathBuf::from)
                    .collect(),
                require_root_keys: true,
            }
        }
    }

    /// URL：scheme 白名单（生产面只收 https；显式装配开关下仅放行回环 http）+ host 允许表。
    pub(crate) fn rr3_url_chk(&self, raw: &str) -> Rr3Res<String> {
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

    /// 公钥路径：词法拒 `..` → 解析符号链接 → 受控密钥目录 + 对象自身形制校验；
    /// 返回**解析后真身**（S49-437）——后续验签读公钥须与门校验同一路径（按原始路径
    /// 读会在符号链接上被 O_NOFOLLOW 拒，与门放行自相矛盾）。
    pub(crate) fn rr3_key_chk(&self, key: &str, path: &Path) -> Rr3Res<PathBuf> {
        let raw = path.to_string_lossy();
        if rr3_key_path_bad(&raw, path) {
            return Err(rr3_fail(format!(
                "--{key} 路径 {raw} 非法（须绝对路径且不得含 .. 穿越分量）"
            )));
        }
        let resolved = rr3_fetch_resolve(path, key)?;
        let base = self.rr3_key_base(&resolved, key)?;
        self.rr3_key_meta(&base, &resolved, key)?;
        Ok(resolved)
    }

    fn rr3_key_base(&self, resolved: &Path, key: &str) -> Rr3Res<PathBuf> {
        if self.key_dirs.is_empty() {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥目录表为空（装配数据未注入，fail-closed 拒）"
            )));
        }
        rr3_key_dir_find(&self.key_dirs, resolved, key)
    }

    /// 受控目录链与公钥对象自身都须受控：只查受控根锁不住根下可写子目录被换包，
    /// 只查对象锁不住目录内既有公钥被就地改写（组/其他可写）或类型错配。
    #[cfg(unix)]
    fn rr3_key_meta(&self, dir: &Path, obj: &Path, key: &str) -> Rr3Res<()> {
        if !self.require_root_keys {
            return Ok(());
        }
        let want_dir = key == "pub-dir";
        let start = if want_dir {
            obj
        } else {
            obj.parent().unwrap_or(obj)
        };
        if start.starts_with(dir) {
            rr3_chain_chk(dir, start, key)?;
        }
        if want_dir {
            return Ok(());
        }
        rr3_obj_chk(obj, key)
    }

    #[cfg(not(unix))]
    fn rr3_key_meta(&self, _dir: &Path, _obj: &Path, key: &str) -> Rr3Res<()> {
        if self.require_root_keys {
            return Err(rr3_fail(format!(
                "--{key} 受控密钥路径无法校验 root 属主（非 unix 平台）"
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

/// 受控根到公钥所在目录（或 --pub-dir 自身）逐级目录判据（S49-444）：只查受控根
/// 会漏根下可写子目录被换包塞入/替换公钥。
#[cfg(unix)]
fn rr3_chain_chk(base: &Path, start: &Path, key: &str) -> Rr3Res<()> {
    start
        .ancestors()
        .take_while(|d| d.starts_with(base))
        .try_for_each(|d| rr3_dir_one_chk(d, key))
}

/// 单级目录判据：须目录、属主受控、组/其他不可写（symlink_metadata 不跟链）。
#[cfg(unix)]
fn rr3_dir_one_chk(dir: &Path, key: &str) -> Rr3Res<()> {
    use std::os::unix::fs::MetadataExt;
    let md = rr3_meta_of(dir, key)?;
    rr3_kind_ok(&md, dir, key, true)?;
    rr3_meta_ok(md.uid(), md.mode(), dir, key)
}

/// 公钥文件对象判据：须普通文件、属主受控、组/其他不可写。
#[cfg(unix)]
fn rr3_obj_chk(obj: &Path, key: &str) -> Rr3Res<()> {
    use std::os::unix::fs::MetadataExt;
    let md = rr3_meta_of(obj, key)?;
    rr3_kind_ok(&md, obj, key, false)?;
    rr3_meta_ok(md.uid(), md.mode(), obj, key)
}

/// 路径元数据读取（symlink_metadata：符号链接不跟随，类型门按链接自身拒）。
#[cfg(unix)]
fn rr3_meta_of(path: &Path, key: &str) -> Rr3Res<std::fs::Metadata> {
    std::fs::symlink_metadata(path)
        .map_err(|e| rr3_fail(format!("--{key} 路径 {} 不可读：{e}", path.display())))
}

/// 类型判据：--pub 须普通文件、--pub-dir 须目录（错配点名拒）。
#[cfg(unix)]
fn rr3_kind_ok(md: &std::fs::Metadata, path: &Path, key: &str, want_dir: bool) -> Rr3Res<()> {
    let ok = (md.is_dir() & want_dir) | (md.is_file() & !want_dir);
    if ok {
        return Ok(());
    }
    Err(rr3_fail(format!(
        "--{key} 路径 {} 类型不符（--pub 须普通文件，--pub-dir 须目录），拒用",
        path.display()
    )))
}

/// 属主/权限判据：属主须 root 或进程自身 euid；组/其他不可写。
#[cfg(unix)]
fn rr3_meta_ok(uid: u32, mode: u32, path: &Path, key: &str) -> Rr3Res<()> {
    let euid = rr3_euid();
    if !rr3_key_owner_ok(uid, euid) {
        return Err(rr3_fail(format!(
            "--{key} 路径 {} 属主 uid={uid} 既非 root 也非进程自身（euid={euid}），拒自签公钥",
            path.display()
        )));
    }
    if mode & 0o022 != 0 {
        return Err(rr3_fail(format!(
            "--{key} 路径 {} 可被组/其他写，拒用",
            path.display()
        )));
    }
    Ok(())
}

/// URL scheme 拆分与门：只收 https（或 allow_http 下的 http），其它一律用法错拒。
fn rr3_url_split(raw: &str, allow_http: bool) -> Rr3Res<(&str, bool)> {
    let https = raw.strip_prefix("https://").map(|r| (r, false));
    let http = raw
        .strip_prefix("http://")
        .filter(|_| allow_http)
        .map(|r| (r, true));
    https.or(http).ok_or_else(|| {
        rr3_use(format!(
            "--url 只收 https:// 地址（拒绝 http:// 等其它 scheme，收到 \"{raw}\"）"
        ))
    })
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
    status
        .lines()
        .find(|l| l.starts_with("Uid:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u32>().ok())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// 受控密钥目录内既有公钥对象自身也须受控：组/其他可写（可就地改写公钥）
    /// 或类型不符（--pub 指目录 / --pub-dir 指文件）都点名拒，不得只信目录门。
    #[test]
    fn key_obj_meta_gate() {
        let dir = std::env::temp_dir().join(format!("rr3-ota-keyobj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let trust = Rr3FetchTrust {
            hosts: vec!["ghcr.io".into()],
            allow_http: false,
            key_dirs: vec![dir.clone()],
            require_root_keys: true,
        };
        let pubf = dir.join("k.pub");
        std::fs::write(&pubf, "aa\n").unwrap();
        std::fs::set_permissions(&pubf, std::fs::Permissions::from_mode(0o666)).unwrap();
        let e = trust.rr3_key_chk("pub", &pubf).unwrap_err().0;
        assert!(e.contains("可被组/其他写"), "可写公钥须拒: {e}");
        std::fs::set_permissions(&pubf, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(trust.rr3_key_chk("pub", &pubf).is_ok(), "受控公钥应放行");
        let e = trust.rr3_key_chk("pub-dir", &pubf).unwrap_err().0;
        assert!(e.contains("类型不符"), "pub-dir 指文件须拒: {e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 受控根与公钥之间的中间目录也须受控：根下可写子目录可被换包塞入自签公钥。
    #[test]
    fn key_subdir_chain_gate() {
        let dir = std::env::temp_dir().join(format!("rr3-ota-keychain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mid = dir.join("incoming");
        let leaf = mid.join("keys");
        std::fs::create_dir_all(&leaf).unwrap();
        for (p, m) in [(&dir, 0o755), (&mid, 0o777), (&leaf, 0o755)] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        }
        let trust = Rr3FetchTrust {
            hosts: vec!["ghcr.io".into()],
            allow_http: false,
            key_dirs: vec![dir.clone()],
            require_root_keys: true,
        };
        let pubf = leaf.join("a.pub");
        std::fs::write(&pubf, "aa\n").unwrap();
        std::fs::set_permissions(&pubf, std::fs::Permissions::from_mode(0o600)).unwrap();
        let e = trust.rr3_key_chk("pub", &pubf).unwrap_err().0;
        assert!(e.contains("可被组/其他写"), "中间可写目录须拒: {e}");
        std::fs::set_permissions(&mid, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(trust.rr3_key_chk("pub", &pubf).is_ok(), "收紧后正例应过");
        std::fs::set_permissions(&mid, std::fs::Permissions::from_mode(0o777)).unwrap();
        let e = trust.rr3_key_chk("pub-dir", &leaf).unwrap_err().0;
        assert!(e.contains("可被组/其他写"), "pub-dir 上层可写目录须拒: {e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

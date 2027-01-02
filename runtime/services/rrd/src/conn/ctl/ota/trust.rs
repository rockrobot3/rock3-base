// SPDX-License-Identifier: Apache-2.0
//! `ctl.ota` 受控值域表（路径前缀 / 公钥目录 / URL host 允许表）。
//!
//! 策略来自装配数据注入的环境变量（不在判据里硬编码装机路径）：
//! `RR3_OTA_TRUST_BOOTCONF` / `RR3_OTA_TRUST_ENV` / `RR3_OTA_TRUST_CMDLINE` /
//! `RR3_OTA_TRUST_KEYS` / `RR3_OTA_TRUST_SLOT_DEV`（冒号分隔目录前缀）与
//! `RR3_OTA_TRUST_HOSTS`（逗号分隔 host）。缺表即空表，未知目录/主机一律
//! Invalid 拒（fail-closed）。

use std::path::{Component, Path, PathBuf};

use rr_ipc::url::rr3_url_host;

use super::{rr3_ota_err, Rr3OtaRes};

/// 环境变量键（装配数据注入面；与 rr3-ota-ctl 同口径）。
const RR3_TRUST_BOOTCONF: &str = "RR3_OTA_TRUST_BOOTCONF";
const RR3_TRUST_ENV: &str = "RR3_OTA_TRUST_ENV";
const RR3_TRUST_CMDLINE: &str = "RR3_OTA_TRUST_CMDLINE";
const RR3_TRUST_KEYS: &str = "RR3_OTA_TRUST_KEYS";
const RR3_TRUST_SLOT_DEV: &str = "RR3_OTA_TRUST_SLOT_DEV";
const RR3_TRUST_HOSTS: &str = "RR3_OTA_TRUST_HOSTS";

/// 受控值域表（装配数据注入；空表不放行）。
#[derive(Debug, Clone, Default)]
pub(super) struct Rr3OtaTrust {
    pub(super) bootconf: Vec<PathBuf>,
    pub(super) env: Vec<PathBuf>,
    pub(super) cmdline: Vec<PathBuf>,
    pub(super) keys: Vec<PathBuf>,
    pub(super) slot_dev: Vec<PathBuf>,
    pub(super) hosts: Vec<String>,
    pub(super) require_root_keys: bool,
}

impl Rr3OtaTrust {
    /// 从装配环境变量装载受控表；生产面恒要求密钥目录 root 属主。
    pub(super) fn rr3_from_env() -> Self {
        Self {
            bootconf: rr3_env_paths(RR3_TRUST_BOOTCONF),
            env: rr3_env_paths(RR3_TRUST_ENV),
            cmdline: rr3_env_paths(RR3_TRUST_CMDLINE),
            keys: rr3_env_paths(RR3_TRUST_KEYS),
            slot_dev: rr3_env_paths(RR3_TRUST_SLOT_DEV),
            hosts: rr3_env_hosts(RR3_TRUST_HOSTS),
            require_root_keys: true,
        }
    }

    /// 按参数键校验值域：路径键验受控目录前缀，url 验 https+host 允许表。
    pub(super) fn rr3_val_chk(&self, key: &str, val: &str) -> Rr3OtaRes<()> {
        let dirs = [
            ("bootconf", &self.bootconf),
            ("env", &self.env),
            ("cmdline", &self.cmdline),
            ("slot_dev", &self.slot_dev),
            ("dev_dir", &self.slot_dev),
        ];
        if let Some((_, d)) = dirs.iter().find(|(k, _)| *k == key) {
            return self.rr3_path_chk(key, val, d).map(|_| ());
        }
        match key {
            "url" | "index_url" => self.rr3_url_chk(key, val),
            "pub" | "pub_dir" => self.rr3_key_chk(key, val),
            "channel" => rr3_channel_chk(val),
            _ => rr3_text_chk(key, val),
        }
    }

    /// 读面路径键解析（status 用）：与写面同一受控目录前缀表核验，回解析后的路径。
    pub(super) fn rr3_path_resolve(&self, key: &str, raw: &str) -> Rr3OtaRes<PathBuf> {
        let dirs = [
            ("bootconf", &self.bootconf),
            ("env", &self.env),
            ("cmdline", &self.cmdline),
        ];
        let Some((_, d)) = dirs.iter().find(|(k, _)| *k == key) else {
            return Err(rr3_ota_err(format!(
                "ota 状态参数 {key} 不在允许表（bootconf/env/cmdline）"
            )));
        };
        self.rr3_path_chk(key, raw, d).map(|(_, p)| p)
    }

    /// 路径键：词法拒 `..` → 解析符号链接 → 再验受控目录前缀；回（受控根, 解析路径）。
    fn rr3_path_chk(
        &self,
        key: &str,
        raw: &str,
        dirs: &[PathBuf],
    ) -> Rr3OtaRes<(PathBuf, PathBuf)> {
        let p = rr3_lex(raw).map_err(|e| rr3_ota_err(format!("ota 参数 {key}：{e}")))?;
        let resolved = rr3_resolve(&p).map_err(|e| rr3_ota_err(format!("ota 参数 {key}：{e}")))?;
        let base = rr3_match(&resolved, dirs, key).map_err(rr3_ota_err)?;
        Ok((base, resolved))
    }

    /// 公钥路径：受控密钥目录前缀 + 从受控根到公钥所在目录逐级过属主/权限判据；
    /// `--pub-dir` 查该目录自身（S49-443：此前只查 parent 链，漏目录自身），
    /// `--pub` 再查公钥文件对象自身（普通文件 + 属主 + 组/其他不可写）。
    fn rr3_key_chk(&self, key: &str, raw: &str) -> Rr3OtaRes<()> {
        let (base, resolved) = self.rr3_path_chk(key, raw, &self.keys)?;
        let dir = if key == "pub_dir" {
            resolved.as_path()
        } else {
            resolved
                .parent()
                .filter(|d| d.starts_with(&base))
                .map_or(base.as_path(), |p| p)
        };
        rr3_dir_chain(&base, dir, self.require_root_keys).map_err(rr3_ota_err)?;
        if key == "pub" {
            rr3_obj_chk(&resolved, self.require_root_keys).map_err(rr3_ota_err)?;
        }
        Ok(())
    }

    /// URL：只收 https，host 必须在装配数据允许表内（`url`/`index_url` 共用同一判据）。
    fn rr3_url_chk(&self, key: &str, raw: &str) -> Rr3OtaRes<()> {
        let Some(rest) = raw.strip_prefix("https://") else {
            return Err(rr3_ota_err(format!(
                "ota 参数 {key} 只收 https://（拒 http:// 等其它 scheme，收到 {raw}）"
            )));
        };
        if rest
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(rr3_ota_err(format!("ota 参数 {key} 不得含空白或控制字符")));
        }
        let host = rr3_url_host(rest)
            .ok_or_else(|| rr3_ota_err(format!("ota 参数 {key} 缺合法 host（收到 {raw}）")))?;
        if self.hosts.is_empty() {
            return Err(rr3_ota_err(format!(
                "ota 参数 {key} 的 host 允许表为空（装配数据未注入，fail-closed 拒）"
            )));
        }
        if self.hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            return Ok(());
        }
        Err(rr3_ota_err(format!(
            "ota 参数 {key} host {host} 不在装配数据 host 允许表内"
        )))
    }
}

/// 通道参数：必须在 rr-ota 通道词表内（与索引解析同一张表）。
fn rr3_channel_chk(val: &str) -> Rr3OtaRes<()> {
    if rr_ota::update_index::RR3_INDEX_CHANNELS.contains(&val) {
        return Ok(());
    }
    Err(rr3_ota_err(format!(
        "ota 参数 channel {val} 不在通道词表（在册：{}）",
        rr_ota::update_index::RR3_INDEX_CHANNELS.join("/")
    )))
}

/// 自由文本参数（platform/board/version/slot/altcmd 等）：拒控制字符与前导
/// `-`，防被 ota-ctl 的 `--flag` 扫描误认成开关（如 `--allow-downgrade`）。
fn rr3_text_chk(key: &str, val: &str) -> Rr3OtaRes<()> {
    if val.starts_with('-') || val.bytes().any(|b| b.is_ascii_control()) {
        return Err(rr3_ota_err(format!(
            "ota 参数 {key} 不得以 '-' 开头或含控制字符（收到 '{val}'）"
        )));
    }
    Ok(())
}

/// 信任面环境读口（单一裁决，UTF-8 判定收口到 `rr_ipc::rr3_env_utf8`）：未设 →
/// 空串；非 UTF-8 → 点名后按未设（fail-closed 空表，不静默误报「装配数据未注入」）。
/// 点名走统一 WARN 出口（stderr + 日志环 + rrd.log）：本函数在 ctl 臂运行期被调，
/// 裸 eprintln 只到守护 stderr，远程 `ctl.logs` 里只剩下游"表为空"的误导文案。
fn rr3_env_raw(name: &str, raw: Option<std::ffi::OsString>) -> String {
    rr_ipc::rr3_env_utf8(name, raw)
        .unwrap_or_else(|e| {
            crate::rr3_log_warn(&format!("{e}（按未注入处理，fail-closed 空表）"));
            None
        })
        .unwrap_or_default()
}

/// 环境变量路径表（冒号分隔；空项丢弃）。
fn rr3_env_paths(var: &str) -> Vec<PathBuf> {
    rr3_env_raw(var, std::env::var_os(var))
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// 环境变量 host 允许表（逗号分隔；小写归一）。
fn rr3_env_hosts(var: &str) -> Vec<String> {
    rr3_env_raw(var, std::env::var_os(var))
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

/// 词法门：必须绝对路径、拒 NUL 与 `..` 穿越分量。
fn rr3_lex(raw: &str) -> Result<PathBuf, String> {
    if raw.contains('\0') {
        return Err("ota 路径含 NUL 字符，拒绝".to_string());
    }
    let p = Path::new(raw);
    if !p.is_absolute() {
        return Err(format!("ota 路径 {raw} 必须是绝对路径"));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("ota 路径 {raw} 含 .. 穿越分量，拒绝"));
    }
    Ok(p.to_path_buf())
}

/// 解析路径：存在则 canonicalize（跟符号链接）；不存在则解析父目录后拼文件名。
fn rr3_resolve(p: &Path) -> Result<PathBuf, String> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => std::fs::canonicalize(p)
            .map_err(|e| format!("ota 路径 {} 解析符号链接失败：{e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => rr3_resolve_missing(p),
        Err(e) => Err(format!("ota 路径 {} 不可访问：{e}", p.display())),
    }
}

/// 目标尚未创建：父目录必须存在且可解析，再拼上原文件名。
fn rr3_resolve_missing(p: &Path) -> Result<PathBuf, String> {
    let parent = p
        .parent()
        .ok_or_else(|| format!("ota 路径 {} 没有父目录", p.display()))?;
    let name = p
        .file_name()
        .ok_or_else(|| format!("ota 路径 {} 没有文件名", p.display()))?;
    let base = std::fs::canonicalize(parent)
        .map_err(|e| format!("ota 路径 {} 的父目录不可解析：{e}", p.display()))?;
    Ok(base.join(name))
}

/// 前缀门：解析后的路径必须落在任一受控目录下；空表不放行。
fn rr3_match(resolved: &Path, dirs: &[PathBuf], key: &str) -> Result<PathBuf, String> {
    if dirs.is_empty() {
        return Err(format!(
            "ota 参数 {key} 的受控目录表为空（装配数据未注入，fail-closed 拒）"
        ));
    }
    let hit = dirs
        .iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .find(|base| resolved.starts_with(base));
    hit.ok_or_else(|| {
        format!(
            "ota 参数 {key} 路径 {} 不在受控目录前缀表内（来源校验拒绝）",
            resolved.display()
        )
    })
}

/// 受控根到公钥所在目录逐级判据：只查受控根会漏掉根下可写子目录里被塞入的公钥。
fn rr3_dir_chain(base: &Path, dir: &Path, require_root: bool) -> Result<(), String> {
    dir.ancestors()
        .take_while(|d| d.starts_with(base))
        .try_for_each(|d| rr3_dir_chk(d, require_root))
}

/// 公钥文件对象判据（S49-443）：路径尚不存在放行（后续读取必点名）；存在则须
/// 普通文件，且属主/权限受控。
fn rr3_obj_chk(path: &Path, require_root: bool) -> Result<(), String> {
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("受控公钥 {} 不可读：{e}", path.display())),
    };
    if !md.file_type().is_file() {
        return Err(format!("受控公钥 {} 不是普通文件，拒用", path.display()));
    }
    rr3_obj_meta_chk(path, &md, require_root)
}

#[cfg(unix)]
fn rr3_obj_meta_chk(path: &Path, md: &std::fs::Metadata, require_root: bool) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if require_root && md.uid() != 0 {
        return Err(format!(
            "受控公钥 {} 非 root 属主（uid={}），拒用",
            path.display(),
            md.uid()
        ));
    }
    if md.mode() & 0o022 != 0 {
        return Err(format!(
            "受控公钥 {} 可被组/其他写（mode={:o}），拒用",
            path.display(),
            md.mode() & 0o777
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn rr3_obj_meta_chk(
    path: &Path,
    _md: &std::fs::Metadata,
    require_root: bool,
) -> Result<(), String> {
    if require_root {
        return Err(format!(
            "受控公钥 {} 无法校验 root 属主（非 unix 平台）",
            path.display()
        ));
    }
    Ok(())
}

/// 密钥目录属主/权限判据（纯函数便于正反例对拍）。
pub(super) fn rr3_dir_meta_chk(uid: u32, mode: u32, require_root: bool) -> Result<(), String> {
    if require_root && uid != 0 {
        return Err(format!(
            "受控密钥目录非 root 属主（uid={uid}），拒客户端自签公钥路径"
        ));
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "受控密钥目录可被组/其他写（mode={:o}），拒用",
            mode & 0o777
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn rr3_dir_chk(dir: &Path, require_root: bool) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(dir)
        .map_err(|e| format!("受控密钥目录 {} 不可读：{e}", dir.display()))?;
    rr3_dir_meta_chk(md.uid(), md.mode(), require_root)
        .map_err(|e| format!("受控密钥目录 {}：{e}", dir.display()))
}

#[cfg(not(unix))]
fn rr3_dir_chk(dir: &Path, require_root: bool) -> Result<(), String> {
    if require_root {
        return Err(format!(
            "受控密钥目录 {} 无法校验 root 属主（非 unix 平台）",
            dir.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_env_bad_named() {
        assert_eq!(rr3_env_raw("RR3_OTA_TRUST_HOSTS", None), "");
        assert_eq!(
            rr3_env_raw("RR3_OTA_TRUST_HOSTS", Some("a,b".into())),
            "a,b"
        );
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff]);
            assert_eq!(
                rr3_env_raw("RR3_OTA_TRUST_HOSTS", Some(bad)),
                "",
                "坏值点名后按未注入（fail-closed 空表）"
            );
        }
    }
}

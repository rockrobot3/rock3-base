// SPDX-License-Identifier: Apache-2.0
//! 配网热点凭据存储（U5/U14）：每机独立 SSID（`RR3-<短序列号>`）与随机
//! WPA2 口令，落受控文件（0600），口令不写日志。sim 档返回确定性凭据；
//! placeholder 显式 Unsupported，不静默降级。

use crate::provision_store::rr3_ap_cred_check;
use crate::{Rr3ErrText, Rr3HalError, Rr3SsidText};

/// 配网热点凭据（SSID 定长值 + 口令仅经 HAL/凭据文件流转，不进日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3ApCred {
    pub ssid: Rr3SsidText,
    pub pass: String,
}

/// 配网热点凭据存储面：取当前凭据，首次不存在时生成并落盘。
pub trait Rr3ApCredStore: Send + Sync {
    fn rr3_ap_cred(&self) -> Result<Rr3ApCred, Rr3HalError>;
}

/// Linux 受控文件缺省路径（与面板令牌同目录；文件权限 0600）。
#[cfg(target_os = "linux")]
pub const RR3_AP_CRED_FILE_DEFAULT: &str = "/etc/rockrobot3/ap-cred";

/// Linux 凭据文件后端：首次取凭据时按设备短序列号生成 SSID 与随机口令，
/// 之后同文件稳定读回；文件存在但形制非法即回错，不静默重生成。
#[cfg(target_os = "linux")]
pub struct Rr3FileApCred {
    path: std::path::PathBuf,
    short_sn: Option<String>,
}

#[cfg(target_os = "linux")]
impl Rr3FileApCred {
    pub fn rr3_new(path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            path: path.into(),
            short_sn: None,
        }
    }

    #[cfg(test)]
    fn rr3_new_with_sn(path: impl Into<std::path::PathBuf>, sn: &str) -> Self {
        Self {
            path: path.into(),
            short_sn: Some(sn.to_string()),
        }
    }

    fn rr3_ssid(&self) -> Result<String, Rr3HalError> {
        match &self.short_sn {
            Some(sn) => rr3_name_of(sn),
            None => rr3_device_name(),
        }
    }

    fn rr3_create(&self) -> Result<Rr3ApCred, Rr3HalError> {
        let ssid = self.rr3_ssid()?;
        let pass = rr3_random_pass()?;
        rr3_ap_cred_check(&ssid, &pass)?;
        let text = format!("ssid={ssid}\npass={pass}\n");
        self.rr3_store_cred(&ssid, pass, &text)
    }

    fn rr3_store_cred(
        &self,
        ssid: &str,
        pass: String,
        text: &str,
    ) -> Result<Rr3ApCred, Rr3HalError> {
        if let Err(e) = rr3_write_new(&self.path, text) {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                return self.rr3_read_then_parse();
            }
            return Err(rr3_ap_err(&format!("写入配网热点凭据失败: {e}")));
        }
        Ok(Rr3ApCred {
            ssid: Rr3SsidText::rr3_ssid_text_new(ssid),
            pass,
        })
    }

    fn rr3_read_then_parse(&self) -> Result<Rr3ApCred, Rr3HalError> {
        let text = self
            .rr3_read()?
            .ok_or_else(|| rr3_ap_err("配网热点凭据落盘后不可读"))?;
        rr3_parse_cred(&text)
    }

    fn rr3_read(&self) -> Result<Option<String>, Rr3HalError> {
        rr3_read_text(&self.path, RR3_AP_READ_MAX)
    }
}

#[cfg(target_os = "linux")]
impl Rr3ApCredStore for Rr3FileApCred {
    fn rr3_ap_cred(&self) -> Result<Rr3ApCred, Rr3HalError> {
        let Some(text) = self.rr3_read()? else {
            return self.rr3_create();
        };
        rr3_parse_cred(&text)
    }
}

/// 错误文案构造（避免把文件路径/口令带进错误面）。
pub(crate) fn rr3_ap_err(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

#[cfg(target_os = "linux")]
fn rr3_parse_cred(text: &str) -> Result<Rr3ApCred, Rr3HalError> {
    let (ssid, pass) = rr3_cred_fields(text)?;
    rr3_cred_finish(ssid, pass)
}

#[cfg(target_os = "linux")]
fn rr3_cred_fields(text: &str) -> Result<(&str, &str), Rr3HalError> {
    let mut ssid: Option<&str> = None;
    let mut pass: Option<&str> = None;
    for line in text.lines() {
        rr3_take_cred_line(line, &mut ssid, &mut pass)?;
    }
    let ssid = ssid.ok_or_else(|| rr3_ap_err("配网热点凭据文件缺字段"))?;
    let pass = pass.ok_or_else(|| rr3_ap_err("配网热点凭据文件缺字段"))?;
    Ok((ssid, pass))
}

#[cfg(target_os = "linux")]
fn rr3_take_cred_line<'a>(
    line: &'a str,
    ssid: &mut Option<&'a str>,
    pass: &mut Option<&'a str>,
) -> Result<(), Rr3HalError> {
    if let Some(v) = line.strip_prefix("ssid=") {
        return rr3_set_cred_field(ssid, v, "ssid");
    }
    if let Some(v) = line.strip_prefix("pass=") {
        return rr3_set_cred_field(pass, v, "pass");
    }
    if line.trim().is_empty() {
        return Ok(());
    }
    Err(rr3_ap_err("配网热点凭据文件格式非法"))
}

#[cfg(target_os = "linux")]
fn rr3_set_cred_field<'a>(
    slot: &mut Option<&'a str>,
    v: &'a str,
    name: &str,
) -> Result<(), Rr3HalError> {
    if slot.replace(v).is_some() {
        return Err(rr3_ap_err(&format!("配网热点凭据文件重复 {name}")));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rr3_cred_finish(ssid: &str, pass: &str) -> Result<Rr3ApCred, Rr3HalError> {
    rr3_ap_cred_check(ssid, pass)?;
    Ok(Rr3ApCred {
        ssid: Rr3SsidText::rr3_ssid_text_new(ssid),
        pass: pass.to_string(),
    })
}

/// 首次生成落盘：父目录按需创建，文件独占新建且权限 0600；写失败清理残件。
#[cfg(target_os = "linux")]
pub(crate) fn rr3_write_new(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| f.flush()) {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

/// 受控凭据文件读取上界（字节；正常 AP 凭据 <100B）。
#[cfg(target_os = "linux")]
pub(crate) const RR3_AP_READ_MAX: u64 = 512;

/// 带帽文本读取（⑨-aa 生产面禁裸整读）：不存在回 `None`，超帽/非 UTF-8 显式回错。
#[cfg(target_os = "linux")]
pub(crate) fn rr3_read_text(
    path: &std::path::Path,
    max: u64,
) -> Result<Option<String>, Rr3HalError> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let opened = rr_ipc::read::rr3_open_regular(path);
    if let Err(e) = &opened {
        if e.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
    }
    let f = opened.map_err(|e| rr3_ap_err(&format!("读取配网热点凭据失败: {e}")))?;
    let Ok(meta) = f.metadata() else {
        return Err(rr3_ap_err("读取配网热点凭据失败（元数据不可读）"));
    };
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(rr3_ap_err(&format!(
            "凭据文件权限过宽（{:o}，须 0600），拒读",
            meta.permissions().mode() & 0o777
        )));
    }
    let mut bytes = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| rr3_ap_err(&format!("读取配网热点凭据失败: {e}")))?;
    if bytes.len() as u64 > max {
        return Err(rr3_ap_err("配网热点凭据文件超上界（坏挂载或误指）"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| rr3_ap_err(&format!("配网热点凭据文件非 UTF-8: {e}")))
}

/// 设备短序列号源文件带帽读（≤64B；系统文件不套凭据权限门）。
#[cfg(target_os = "linux")]
fn rr3_sn_read(p: &str) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let f = std::fs::File::open(p).ok()?;
    f.take(65).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 64 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// 设备短序列号尾 4 位：优先设备树 serial-number，回落 `/etc/machine-id`。
#[cfg(target_os = "linux")]
fn rr3_device_sn_tail() -> Option<String> {
    ["/proc/device-tree/serial-number", "/etc/machine-id"]
        .iter()
        .find_map(|p| rr3_sn_read(p).and_then(|raw| rr3_sn_tail(&raw)))
}

fn rr3_sn_tail(raw: &str) -> Option<String> {
    let norm: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let n = norm.len();
    (n > 0).then(|| norm[n.saturating_sub(4)..].to_string())
}

pub(crate) fn rr3_name_of(sn: &str) -> Result<String, Rr3HalError> {
    let Some(tail) = rr3_sn_tail(sn) else {
        return Err(rr3_ap_err("设备短序列号不可读（无法生成每机热点名）"));
    };
    Ok(format!("RR3-{tail}"))
}

#[cfg(target_os = "linux")]
pub(crate) fn rr3_device_name() -> Result<String, Rr3HalError> {
    let Some(tail) = rr3_device_sn_tail() else {
        return Err(rr3_ap_err("设备短序列号不可读（无法生成每机热点名）"));
    };
    rr3_name_of(&tail)
}

/// 16 位随机口令（去掉易混字符，符号集不含 '-'，满足 WPA2/argv 形制门）。
#[cfg(target_os = "linux")]
fn rr3_random_pass() -> Result<String, Rr3HalError> {
    use std::io::Read;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut buf = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| rr3_ap_err(&format!("随机源不可用（/dev/urandom）: {e}")))?;
    Ok(buf
        .iter()
        .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
        .collect())
}

/// sim 凭据档：确定性凭据，供 sim/e2e 复现（非真实生产口令）。
pub struct Rr3SimApCred;

impl Rr3ApCredStore for Rr3SimApCred {
    fn rr3_ap_cred(&self) -> Result<Rr3ApCred, Rr3HalError> {
        Ok(Rr3ApCred {
            ssid: Rr3SsidText::rr3_ssid_text_new("RR3-SIM"),
            pass: "sim-ap-pass-1234".to_string(),
        })
    }
}

/// 占位凭据档：能力缺失显式 Unsupported。
pub struct Rr3ApCredUnavailable;

impl Rr3ApCredStore for Rr3ApCredUnavailable {
    fn rr3_ap_cred(&self) -> Result<Rr3ApCred, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ap-cred"))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn rr3_tmp(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("rr3-ap-cred-{}-{nanos}-{tag}", std::process::id()))
    }

    #[test]
    fn file_cred_create_then_stable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = rr3_tmp("stable");
        let path = dir.join("ap-cred");
        let store = Rr3FileApCred::rr3_new_with_sn(&path, "abcd1234");
        let c1 = store.rr3_ap_cred().unwrap();
        assert_eq!(c1.ssid.rr3_ssid_text_as_str(), "RR3-1234");
        assert!((8..=63).contains(&c1.pass.chars().count()));
        assert!(!c1.pass.starts_with('-'));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "凭据文件必须 0600");
        let c2 = store.rr3_ap_cred().unwrap();
        assert_eq!(c1, c2, "第二次读回同一凭据");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_cred_bad_content_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = rr3_tmp("bad");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ap-cred");
        let store = Rr3FileApCred::rr3_new_with_sn(&path, "abcd1234");
        std::fs::write(&path, "ssid=RR3-1234\npass=short\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(store.rr3_ap_cred().is_err(), "非法凭据文件必须显式回错");
        assert_eq!(std::fs::read(&path).unwrap(), before, "不静默重生成覆盖");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_cred_loose_perm_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = rr3_tmp("perm");
        let path = dir.join("ap-cred");
        let store = Rr3FileApCred::rr3_new_with_sn(&path, "abcd1234");
        let c1 = store.rr3_ap_cred().unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = store.rr3_ap_cred().unwrap_err().to_string();
        assert!(e.contains("权限过宽"), "宽松权限须拒读: {e}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(store.rr3_ap_cred().unwrap(), c1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sim_cred_valid() {
        let c = Rr3SimApCred.rr3_ap_cred().unwrap();
        assert_eq!(c.ssid.rr3_ssid_text_as_str(), "RR3-SIM");
        assert!(rr3_ap_cred_check(c.ssid.rr3_ssid_text_as_str(), &c.pass).is_ok());
        assert!(Rr3ApCredUnavailable.rr3_ap_cred().is_err());
    }

    #[test]
    fn sn_read_bounded() {
        let dir = rr3_tmp("sn");
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok");
        std::fs::write(&ok, "a".repeat(64)).unwrap();
        assert_eq!(rr3_sn_read(ok.to_str().unwrap()).map(|s| s.len()), Some(64));
        let big = dir.join("big");
        std::fs::write(&big, "a".repeat(65)).unwrap();
        assert!(rr3_sn_read(big.to_str().unwrap()).is_none(), "超 64B 拒读");
        assert!(rr3_sn_read("/nonexistent-rr3-sn").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

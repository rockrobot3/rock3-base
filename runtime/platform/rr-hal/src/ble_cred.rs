// SPDX-License-Identifier: Apache-2.0
//! BLE GATT 配网凭据（U14）：广播名复用每机 `RR3-<短序列号>`，一次性 6 位
//! 配对码落受控文件（0600），不写日志。sim 档确定性凭据；placeholder 显式
//! Unsupported，不静默降级。

use crate::{Rr3HalError, Rr3SsidText};

/// BLE 配网凭据（广播名 + 6 位配对码；码仅经 HAL/受控文件流转，不进日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rr3BleCred {
    pub name: Rr3SsidText,
    pub pin: String,
}

/// BLE 配网凭据存储面：取当前凭据，首次不存在时生成并落盘；配网成功后
/// 轮换一次性配对码（缺省 Unsupported，调用方显式留痕不静默）。
pub trait Rr3BleCredStore: Send + Sync {
    fn rr3_ble_cred(&self) -> Result<Rr3BleCred, Rr3HalError>;

    fn rr3_ble_rotate(&self) -> Result<Rr3BleCred, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-cred-rotate"))
    }
}

/// 广播名形制：1..=32 octets、无控制字符、不以 '-' 开头（拒绝 argv 注入面）。
pub(crate) fn rr3_ble_name_check(name: &str) -> Result<(), Rr3HalError> {
    let ok = (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && !name.chars().any(char::is_control);
    if !ok {
        return Err(crate::ap_cred::rr3_ap_err(
            "BLE 广播名须为 1..=32 字节且无控制字符/不以 '-' 开头",
        ));
    }
    Ok(())
}

/// 配对码形制：严格 6 位 ASCII 数字（一次性配对门）。
pub(crate) fn rr3_ble_pin_check(pin: &str) -> Result<(), Rr3HalError> {
    if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(crate::ap_cred::rr3_ap_err("BLE 配对码须为 6 位数字"));
    }
    Ok(())
}

/// Linux 受控配对码文件缺省路径（文件权限 0600）。
#[cfg(target_os = "linux")]
pub const RR3_BLE_PIN_FILE: &str = "/etc/rockrobot3/ble-pin";

#[cfg(target_os = "linux")]
fn rr3_new_pin() -> Result<String, Rr3HalError> {
    let pin = rr_ipc::rr3_rand_digits(6)
        .map_err(|e| crate::ap_cred::rr3_ap_err(&format!("随机源不可用: {e}")))?;
    rr3_ble_pin_check(&pin)?;
    Ok(pin)
}

/// Linux 配对码文件后端：首次生成 6 位随机码落盘，之后稳定读回；非法内容
/// fail-closed 回错不静默重生成；广播名与 AP SSID 同源（`RR3-<短序列号>`）。
#[cfg(target_os = "linux")]
pub struct Rr3FileBlePin {
    path: std::path::PathBuf,
    short_sn: Option<String>,
}

#[cfg(target_os = "linux")]
impl Rr3FileBlePin {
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

    fn rr3_name(&self) -> Result<String, Rr3HalError> {
        match &self.short_sn {
            Some(sn) => crate::ap_cred::rr3_name_of(sn),
            None => crate::ap_cred::rr3_device_name(),
        }
    }

    fn rr3_read(&self) -> Result<Option<String>, Rr3HalError> {
        crate::ap_cred::rr3_read_text(&self.path, 64)
    }

    fn rr3_create(&self, name: &str) -> Result<Rr3BleCred, Rr3HalError> {
        let pin = rr3_new_pin()?;
        let text = format!("{pin}\n");
        if let Err(e) = crate::ap_cred::rr3_write_new(&self.path, &text) {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                return self.rr3_existing();
            }
            return Err(crate::ap_cred::rr3_ap_err(&format!(
                "写入 BLE 配对码失败: {e}"
            )));
        }
        Ok(Rr3BleCred {
            name: Rr3SsidText::rr3_ssid_text_new(name),
            pin,
        })
    }

    fn rr3_store_pin(&self, pin: &str) -> Result<(), Rr3HalError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| crate::ap_cred::rr3_ap_err(&format!("建 BLE 配对码目录失败: {e}")))?;
        }
        let tmp = rr_ipc::persist::rr3_tmp_of(&self.path, "tmp");
        let body = format!("{pin}\n");
        rr_ipc::persist::rr3_store_perm(&self.path, &tmp, body.as_bytes(), 0o600)
            .map_err(|e| crate::ap_cred::rr3_ap_err(&format!("轮换 BLE 配对码失败: {e}")))
    }

    fn rr3_rotate(&self) -> Result<Rr3BleCred, Rr3HalError> {
        let name = self.rr3_name()?;
        rr3_ble_name_check(&name)?;
        let pin = rr3_new_pin()?;
        self.rr3_store_pin(&pin)?;
        Ok(Rr3BleCred {
            name: Rr3SsidText::rr3_ssid_text_new(&name),
            pin,
        })
    }

    fn rr3_existing(&self) -> Result<Rr3BleCred, Rr3HalError> {
        let Some(text) = self.rr3_read()? else {
            return Err(crate::ap_cred::rr3_ap_err("BLE 配对码落盘后不可读"));
        };
        let pin = text.trim();
        rr3_ble_pin_check(pin)?;
        let name = self.rr3_name()?;
        rr3_ble_name_check(&name)?;
        Ok(Rr3BleCred {
            name: Rr3SsidText::rr3_ssid_text_new(&name),
            pin: pin.to_string(),
        })
    }
}

#[cfg(target_os = "linux")]
impl Rr3BleCredStore for Rr3FileBlePin {
    fn rr3_ble_cred(&self) -> Result<Rr3BleCred, Rr3HalError> {
        if self.rr3_read()?.is_some() {
            return self.rr3_existing();
        }
        let name = self.rr3_name()?;
        rr3_ble_name_check(&name)?;
        self.rr3_create(&name)
    }

    fn rr3_ble_rotate(&self) -> Result<Rr3BleCred, Rr3HalError> {
        self.rr3_rotate()
    }
}

/// sim 凭据档：确定性凭据，供 sim/e2e 复现。
pub struct Rr3SimBleCred;

impl Rr3BleCredStore for Rr3SimBleCred {
    fn rr3_ble_cred(&self) -> Result<Rr3BleCred, Rr3HalError> {
        Ok(Rr3BleCred {
            name: Rr3SsidText::rr3_ssid_text_new("RR3-SIM"),
            pin: "123456".to_string(),
        })
    }

    fn rr3_ble_rotate(&self) -> Result<Rr3BleCred, Rr3HalError> {
        self.rr3_ble_cred()
    }
}

/// 占位凭据档：能力缺失显式 Unsupported。
pub struct Rr3BleCredUnavailable;

impl Rr3BleCredStore for Rr3BleCredUnavailable {
    fn rr3_ble_cred(&self) -> Result<Rr3BleCred, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-cred"))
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
        std::env::temp_dir().join(format!("rr3-ble-pin-{}-{nanos}-{tag}", std::process::id()))
    }

    #[test]
    fn file_pin_create_then_stable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = rr3_tmp("stable");
        let path = dir.join("ble-pin");
        let store = Rr3FileBlePin::rr3_new_with_sn(&path, "abcd1234");
        let c1 = store.rr3_ble_cred().unwrap();
        assert_eq!(c1.name.rr3_ssid_text_as_str(), "RR3-1234");
        assert!(rr3_ble_pin_check(&c1.pin).is_ok());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(store.rr3_ble_cred().unwrap(), c1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_pin_rotate_atomic_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = rr3_tmp("rotate");
        let path = dir.join("ble-pin");
        let store = Rr3FileBlePin::rr3_new_with_sn(&path, "abcd1234");
        let c1 = store.rr3_ble_cred().unwrap();
        let c2 = store.rr3_ble_rotate().unwrap();
        assert_eq!(c2.name.rr3_ssid_text_as_str(), "RR3-1234");
        assert!(rr3_ble_pin_check(&c2.pin).is_ok());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n", c2.pin)
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(store.rr3_ble_cred().unwrap(), c2);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "轮换后不得残留 tmp"
        );
        assert!(rr3_ble_pin_check(&c1.pin).is_ok());
        assert!(Rr3BleCredUnavailable.rr3_ble_rotate().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_pin_bad_content_kept() {
        let dir = rr3_tmp("bad");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ble-pin");
        let store = Rr3FileBlePin::rr3_new_with_sn(&path, "abcd1234");
        std::fs::write(&path, "12ab\n").unwrap();
        assert!(store.rr3_ble_cred().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "12ab\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sim_and_shape_checks() {
        let c = Rr3SimBleCred.rr3_ble_cred().unwrap();
        assert_eq!(c.name.rr3_ssid_text_as_str(), "RR3-SIM");
        assert!(rr3_ble_pin_check(&c.pin).is_ok());
        assert!(rr3_ble_pin_check("12345").is_err());
        assert!(rr3_ble_pin_check("12345x").is_err());
        assert!(rr3_ble_name_check("-bad").is_err());
        assert!(Rr3BleCredUnavailable.rr3_ble_cred().is_err());
    }
}

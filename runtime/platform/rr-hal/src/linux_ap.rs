// SPDX-License-Identifier: Apache-2.0
//! Linux 无网配网热点后端（§0.22.3 全形态 AP 主通道）。
//!
//! 首选 NetworkManager hotspot：用稳定连接名 [`RR3_NM_AP_CON`] 承载 AP 配置，
//! `ipv4.method shared` 让 NM 提供 DHCP/DNS，不依赖 hostapd/dnsmasq 命令包；
//! 能力探测按“nmcli 可执行且版本可查”判 NM，二者都不可用则显式
//! [`Rr3ApBackend::Unsupported`]，不静默假装热点可用。
//!
//! 凭证形制复用 [`rr3_ap_cred_check`]（WPA2 8 位下限 + argv 注入门）；口令
//! 只进 nmcli argv，不写日志/错误文案（[`rr3_nm_run`] 已按键脱敏）。
//! 配置状态用 terse 查询现读现报，不缓存“记得开过”的假状态。

use std::path::PathBuf;
use std::time::Duration;

use crate::nmcli_support::{rr3_nm_field, rr3_nm_run, rr3_nm_unescape};
use crate::provision_store::rr3_ap_cred_check;
use crate::{Rr3ApBackend, Rr3ApState, Rr3HalError, Rr3SsidText};

/// 本后端承载配网热点的固定 NetworkManager 连接名（稳定主键，换口令走 modify）
pub(crate) const RR3_NM_AP_CON: &str = "rr3-hotspot";

/// Linux 配网热点后端：接口名、nmcli 路径与超时由链路后端注入。
pub(crate) struct Rr3LinuxAp {
    ifname: String,
    nmcli: PathBuf,
    nmcli_timeout: Duration,
}

impl Rr3LinuxAp {
    pub(crate) fn rr3_linux_ap_new(
        ifname: impl Into<String>,
        nmcli: impl Into<PathBuf>,
        nmcli_timeout: Duration,
    ) -> Self {
        Self {
            ifname: ifname.into(),
            nmcli: nmcli.into(),
            nmcli_timeout,
        }
    }

    fn nm(&self, args: &[&str]) -> Result<String, Rr3HalError> {
        rr3_nm_run(&self.nmcli, args, self.nmcli_timeout)
    }

    /// 能力探测：nmcli 可执行（`--version` 成功）即具备 NM hotspot 能力；
    /// 否则显式 Unsupported（hostapd+dnsmasq 回退不在本轮交付，见文档敞口）。
    pub(crate) fn rr3_ap_capability(&self) -> Rr3ApBackend {
        match self.nm(&["--version"]) {
            Ok(_) => Rr3ApBackend::NetworkManager,
            Err(_) => Rr3ApBackend::Unsupported,
        }
    }

    /// 固定连接名是否在 NetworkManager 在册（查询失败显式回错，不当作不在册）。
    fn rr3_ap_in_register(&self) -> Result<bool, Rr3HalError> {
        let names = self.nm(&["-t", "-f", "NAME", "con", "show"])?;
        Ok(names.lines().any(|l| l.trim() == RR3_NM_AP_CON))
    }

    fn rr3_ap_require_backend(&self) -> Result<Rr3ApBackend, Rr3HalError> {
        match self.rr3_ap_capability() {
            Rr3ApBackend::Unsupported => Err(Rr3HalError::Unsupported("wifi-ap")),
            b => Ok(b),
        }
    }

    /// 拉起配网热点：在册则 modify 更新 SSID/口令，不在册则 add 新建；随后
    /// `con up` 激活。任何一步失败都显式回错，不声称已启动。
    pub(crate) fn rr3_ap_start(&self, ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
        self.rr3_ap_require_backend()?;
        rr3_ap_cred_check(ssid, pass)?;
        let exists = self.rr3_ap_in_register()?;
        let verb = if exists { "modify" } else { "add" };
        let args = rr3_ap_upsert_args(verb, &self.ifname, ssid, pass);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.nm(&refs)?;
        self.nm(&["con", "up", RR3_NM_AP_CON]).map(|_| ())
    }

    /// 关闭配网热点：不在册/未激活均幂等成功；真正 down 失败显式回错。
    pub(crate) fn rr3_ap_stop(&self) -> Result<(), Rr3HalError> {
        self.rr3_ap_require_backend()?;
        if !self.rr3_ap_in_register()? {
            return Ok(());
        }
        let st = self.rr3_ap_state_nm()?;
        if !st.active {
            return Ok(());
        }
        self.nm(&["con", "down", RR3_NM_AP_CON]).map(|_| ())
    }

    /// 当前热点状态：以 NM 的 ACTIVE 实值为准，激活时读回 SSID；非激活
    /// 不携带 SSID（不把配置里的旧 SSID 冒充在线广播）。
    fn rr3_ap_state_nm(&self) -> Result<Rr3ApState, Rr3HalError> {
        let backend = Rr3ApBackend::NetworkManager;
        if !self.rr3_ap_in_register()? {
            return Ok(Rr3ApState::rr3_ap_state_new(false, None, backend));
        }
        let out = self.nm(&["-t", "-f", "NAME,ACTIVE", "con", "show"])?;
        let active = out
            .lines()
            .find_map(|l| l.strip_prefix(RR3_NM_AP_CON)?.strip_prefix(':'))
            .map(|v| v.trim() == "yes")
            .unwrap_or(false);
        let ssid = if active {
            self.rr3_ap_active_ssid()
        } else {
            None
        };
        Ok(Rr3ApState::rr3_ap_state_new(active, ssid, backend))
    }

    fn rr3_ap_active_ssid(&self) -> Option<Rr3SsidText> {
        let out = self
            .nm(&[
                "-t",
                "-f",
                "802-11-wireless.ssid",
                "con",
                "show",
                RR3_NM_AP_CON,
            ])
            .ok()?;
        let v = rr3_nm_field(&out, "802-11-wireless.ssid")
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "--")?;
        Some(Rr3SsidText::rr3_ssid_text_new(&rr3_nm_unescape(v)))
    }

    pub(crate) fn rr3_ap_state(&self) -> Result<Rr3ApState, Rr3HalError> {
        let backend = self.rr3_ap_require_backend()?;
        if backend != Rr3ApBackend::NetworkManager {
            return Err(Rr3HalError::Unsupported("wifi-ap"));
        }
        self.rr3_ap_state_nm()
    }
}

/// 组装 NM add/modify 参数：soft AP + WPA2-PSK + shared IPv4（NM 内置 DHCP）。
fn rr3_ap_upsert_args(verb: &str, ifname: &str, ssid: &str, pass: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["con".into(), verb.into()];
    if verb == "modify" {
        args.push(RR3_NM_AP_CON.into());
    } else {
        for s in ["type", "wifi", "ifname", ifname, "con-name", RR3_NM_AP_CON] {
            args.push(s.into());
        }
    }
    for s in [
        "connection.autoconnect",
        "no",
        "802-11-wireless.ssid",
        ssid,
        "802-11-wireless.mode",
        "ap",
        "802-11-wireless.band",
        "bg",
        "802-11-wireless-security.key-mgmt",
        "wpa-psk",
        "802-11-wireless-security.psk",
        pass,
        "ipv4.method",
        "shared",
        "ipv6.method",
        "ignore",
    ] {
        args.push(s.into());
    }
    args
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

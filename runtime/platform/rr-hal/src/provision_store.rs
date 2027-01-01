// SPDX-License-Identifier: Apache-2.0
//! 配网凭据存储后端（MC-6）：station 侧凭据由本后端持久化，消费方只管状态不管存。
//!
//! linux 落 NetworkManager 连接配置：件内不写文件、不出现落盘路径字面量，只经
//! nmcli 子进程下单。连接名锚 [`RR3_NM_PROVISION_CON`] 是稳定主键（换网 = 同名
//! profile 改 ssid/psk，不为每个 SSID 建连接）。
//!
//! nmcli 序列：在册查询 → connect（快照旧凭据 → 在册 `con modify`/不在册
//! `con add`，key-mgmt 显式 wpa-psk → `con up` 激活关联，失败回滚旧凭据或
//! 清理新档；密码长度策略归模块侧）→ forget（不在册即 Ok，未连先忘幂等）→
//! SSID 读回。psk 经 argv 传递，与 `nmcli dev wifi connect … password` 同口径
//! （同机 ps 可见是 nmcli 全家共有暴露面）。
//!
//! 编译门 `cfg(any(linux, test))`：假 nmcli 以 `NMCONF_HOME` 为配置目录模拟 NM
//! 持久化，同夹具重建后端即"重启后仍在册"。
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::nmcli_support::{rr3_nm_field, rr3_nm_run, rr3_nm_unescape};
use crate::{Rr3ErrText, Rr3HalError, Rr3SsidText};

#[cfg(target_os = "linux")]
pub use crate::ap_cred::Rr3FileApCred;
pub use crate::ap_cred::{Rr3ApCred, Rr3ApCredStore, Rr3ApCredUnavailable, Rr3SimApCred};
#[cfg(target_os = "linux")]
pub use crate::ble_cred::Rr3FileBlePin;
pub use crate::ble_cred::{Rr3BleCred, Rr3BleCredStore, Rr3BleCredUnavailable, Rr3SimBleCred};

/// 配网连接的固定 profile 名（本后端的在册锚，见模块 doc）
pub const RR3_NM_PROVISION_CON: &str = "rr3-provision";

/// 配网凭据形制校验（fail-closed）：nmcli 用 GOption 解析 argv，值位置以 `-`
/// 开头的串会被当选项——这是本后端唯一"用户数据进 argv"的面，必须在入口挡。
/// 其余规则取 802.11/WPA2-PSK 物理上限（SSID ≤32 字节、口令 ≤63 字符，或
/// 恰 64 位十六进制原始 PSK）与控制字符拒（argv 里 NUL 会截断）。密码强度
/// （≥8）归模块侧 legacy 语义，本层不重复策略。
pub(crate) fn rr3_wifi_cred_check(ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
    let shape: [(bool, &str); 4] = [
        (ssid.is_empty(), "SSID 为空（配网凭据拒存）"),
        (
            ssid.len() > 32,
            "SSID 超 32 字节（802.11 上限，配网凭据拒存）",
        ),
        (pass.is_empty(), "密码为空（配网凭据拒存）"),
        (
            !rr3_psk_len_ok(pass),
            "密码超 63 字符（WPA2-PSK 上限，64 位十六进制 PSK 例外，配网凭据拒存）",
        ),
    ];
    if let Some((_, why)) = shape.iter().find(|(bad, _)| *bad) {
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why)));
    }
    for (what, v) in [("SSID", ssid), ("密码", pass)] {
        let why = if v.starts_with('-') {
            format!("{what} 以 '-' 开头会被 nmcli 当选项（拒存）")
        } else if v.chars().any(|c| c.is_control()) {
            format!("{what} 含控制字符（拒存）")
        } else {
            continue;
        };
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
            &why,
        )));
    }
    Ok(())
}

/// 配网热点凭据形制：≈ WPA2-PSK 下限 8 字符（避免开放/弱口令热点）。
/// 复用凭据检查的 802.11 上限与 argv 注入门，供 Linux NM 与 sim 后端共用。
pub(crate) fn rr3_ap_cred_check(ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
    rr3_wifi_cred_check(ssid, pass)?;
    if pass.chars().count() < 8 {
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
            "配网热点口令至少 8 位（WPA2-PSK 上限与字符约束同配网凭据）",
        )));
    }
    Ok(())
}

/// 口令长度形制：≤63 字符（passphrase）或恰 64 位 ASCII 十六进制（原始 PSK）。
fn rr3_psk_len_ok(pass: &str) -> bool {
    let n = pass.chars().count();
    n <= 63 || (n == 64 && pass.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// 配网凭据存储面（MC-6）：三动作——connect 落盘、forget 真删、在册查询。
/// 全部由后端承载（linux = NM 连接配置）；实现方构造不触设备（选择函数
/// 口径），首次调用才起子进程。
pub trait Rr3WifiStore: Send + Sync {
    /// 应用凭据并激活关联（持久化承载：在册更新、不在册新建；激活失败须回滚
    /// 旧凭据或清理新档后回错。调用方在成功后自行转移配网态——失败时状态机
    /// 不动，fail-closed）
    fn rr3_wifi_connect(&self, ssid: &str, pass: &str) -> Result<(), Rr3HalError>;
    /// 删除在册凭据（不在册 = 幂等 Ok；删除失败显式回错——"forget 后配置
    /// 真消失"要求失败不得静默装成功）
    fn rr3_wifi_forget(&self) -> Result<(), Rr3HalError>;
    /// 在册 SSID（None = 不在册）：重启后模块据此恢复配网态
    fn rr3_wifi_ssid(&self) -> Result<Option<Rr3SsidText>, Rr3HalError>;
}

/// linux NetworkManager 凭据存储（[`Rr3WifiStore`] 的 linux 后端，nmcli 子进程
/// 承载）。机制本体（spawn + 超时守护 + 管道读）与链路读数后端共用
/// [`crate::nmcli_support`] 一份真值。
pub struct Rr3NmWifiStore {
    nmcli: PathBuf,
    nmcli_timeout: Duration,
    ifname: String,
}

impl Rr3NmWifiStore {
    /// 指定 nmcli 程序路径、子进程超时与关联接口构造（选择函数从模块 config
    /// 的 `timeout_ms` 与生效绑定 `link_ifname` 传入——与链路读数后端同一档，
    /// 没有代码缺省；测试传假脚本绝对路径注入编排，零全局环境污染）
    pub fn rr3_nm_wifi_new(
        nmcli: impl Into<PathBuf>,
        nmcli_timeout: Duration,
        ifname: impl Into<String>,
    ) -> Self {
        Self {
            nmcli: nmcli.into(),
            nmcli_timeout,
            ifname: ifname.into(),
        }
    }

    /// 在册吗：`-t -f NAME con show` 逐行找锚名（NAME 值不含 terse 转义——
    /// 锚名是本后端常量，无冒号无反斜杠）
    fn in_register(&self) -> Result<bool, Rr3HalError> {
        let names = rr3_nm_run(
            &self.nmcli,
            &["-t", "-f", "NAME", "con", "show"],
            self.nmcli_timeout,
        )?;
        Ok(names.lines().any(|l| l.trim() == RR3_NM_PROVISION_CON))
    }

    /// add/modify 公共属性段：ssid + psk + key-mgmt（add 与 modify 同形状，
    /// 假脚本与真 nmcli 同一份属性解析）。返回 owned 串——argv 引用面在
    /// 调用点收敛（&str 混 'static 字面量与调用方借用会拉出多生命周期）。
    fn upsert_args(&self, verb: &str, ssid: &str, pass: &str) -> Vec<String> {
        let mut args: Vec<String> = vec!["con".into(), verb.into()];
        if verb == "modify" {
            args.push(RR3_NM_PROVISION_CON.into());
        } else {
            args.extend(["type", "wifi", "con-name"].iter().map(|s| s.to_string()));
            args.push(RR3_NM_PROVISION_CON.into());
        }
        args.extend(
            [
                "802-11-wireless.ssid",
                ssid,
                "802-11-wireless-security.psk",
                pass,
                "802-11-wireless-security.key-mgmt",
                "wpa-psk",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args
    }

    fn upsert(&self, ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
        let verb = if self.in_register()? { "modify" } else { "add" };
        let args = self.upsert_args(verb, ssid, pass);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        rr3_nm_run(&self.nmcli, &refs, self.nmcli_timeout).map(|_| ())
    }

    fn show_secrets(&self) -> Result<String, Rr3HalError> {
        rr3_nm_run(
            &self.nmcli,
            &[
                "-s",
                "-t",
                "-f",
                "802-11-wireless.ssid,802-11-wireless-security.psk",
                "con",
                "show",
                RR3_NM_PROVISION_CON,
            ],
            self.nmcli_timeout,
        )
    }

    fn snapshot(&self) -> Result<Option<(String, String)>, Rr3HalError> {
        if !self.in_register()? {
            return Ok(None);
        }
        let out = self.show_secrets()?;
        rr3_nm_snapshot_of(&out)
            .map(Some)
            .ok_or_else(|| rr3_store_err("旧凭据快照失败（在册配置缺 SSID/PSK，拒覆盖）"))
    }

    fn activate(&self) -> Result<(), Rr3HalError> {
        rr3_nm_run(
            &self.nmcli,
            &["con", "up", RR3_NM_PROVISION_CON, "ifname", &self.ifname],
            self.nmcli_timeout,
        )
        .map(|_| ())
    }

    fn drop_profile(&self) -> Result<(), Rr3HalError> {
        if !self.in_register()? {
            return Ok(());
        }
        rr3_nm_run(
            &self.nmcli,
            &["con", "delete", RR3_NM_PROVISION_CON],
            self.nmcli_timeout,
        )
        .map(|_| ())
    }

    fn rollback(&self, prev: Option<(String, String)>, why: Rr3HalError) -> Rr3HalError {
        let res = if let Some((ssid, pass)) = prev {
            self.upsert(&ssid, &pass)
                .and_then(|()| self.activate())
                .map(|()| "已回滚旧凭据")
        } else {
            self.drop_profile().map(|()| "已清理新凭据")
        };
        let msg = res.map_or_else(
            |r| format!("回滚旧凭据/清理新档失败（{r}）；WiFi 关联失败: {why}"),
            |note| format!("{note}（WiFi 关联失败: {why}）"),
        );
        rr3_store_err(&msg)
    }
}

/// 存储侧错误包装：统一 InvalidParam 文案承载，调用方按前缀归类。
fn rr3_store_err(why: &str) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(why))
}

fn rr3_nm_snapshot_of(out: &str) -> Option<(String, String)> {
    let pair = rr3_nm_field(out, "802-11-wireless.ssid")
        .zip(rr3_nm_field(out, "802-11-wireless-security.psk"))
        .map(|(s, p)| (rr3_nm_unescape(s), rr3_nm_unescape(p)));
    let (ssid, psk) = pair?;
    let ok = [ssid.is_empty(), psk.is_empty(), psk == "--"]
        .iter()
        .all(|bad| !*bad);
    ok.then_some((ssid, psk))
}

impl Rr3WifiStore for Rr3NmWifiStore {
    fn rr3_wifi_connect(&self, ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
        rr3_wifi_cred_check(ssid, pass)?;
        let prev = self.snapshot()?;
        self.upsert(ssid, pass)?;
        if let Err(e) = self.activate() {
            return Err(self.rollback(prev, e));
        }
        Ok(())
    }

    fn rr3_wifi_forget(&self) -> Result<(), Rr3HalError> {
        self.drop_profile()
    }

    fn rr3_wifi_ssid(&self) -> Result<Option<Rr3SsidText>, Rr3HalError> {
        if !self.in_register()? {
            return Ok(None);
        }
        let out = rr3_nm_run(
            &self.nmcli,
            &[
                "-t",
                "-f",
                "802-11-wireless.ssid",
                "con",
                "show",
                RR3_NM_PROVISION_CON,
            ],
            self.nmcli_timeout,
        )?;
        // terse 单字段行 `802-11-wireless.ssid:<值>`（字段提取与链路读数共用
        // nmcli_support 一份真值）；NM 空值 `--`/空串 → None
        Ok(rr3_nm_ssid_of(&out))
    }
}

/// 在册 SSID 取值：NM 空值 `--`/空串 → None，其余反转义收编定长文本。
fn rr3_nm_ssid_of(out: &str) -> Option<Rr3SsidText> {
    let v = rr3_nm_field(out, "802-11-wireless.ssid")
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "--");
    v.map(|s| Rr3SsidText::rr3_ssid_text_new(&rr3_nm_unescape(s)))
}

/// sim 凭据存储（内存档）：sim 是显式档不是持久化承载——进程内存态即"在册"，
/// 进程重启即失（sim 档无"重启仍在"语义，如实，不装）。
#[derive(Default)]
pub struct Rr3SimWifiStore {
    ssid: Mutex<Option<String>>,
}

impl Rr3WifiStore for Rr3SimWifiStore {
    fn rr3_wifi_connect(&self, ssid: &str, _pass: &str) -> Result<(), Rr3HalError> {
        *self.ssid.lock().unwrap_or_else(|e| e.into_inner()) = Some(ssid.to_string());
        Ok(())
    }

    fn rr3_wifi_forget(&self) -> Result<(), Rr3HalError> {
        *self.ssid.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn rr3_wifi_ssid(&self) -> Result<Option<Rr3SsidText>, Rr3HalError> {
        Ok(self
            .ssid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(|s| Rr3SsidText::rr3_ssid_text_new(&s)))
    }
}

/// 占位凭据存储：能力缺失显式回错（同 [`Rr3UnavailableSource`](rr-hal-api) 口径
/// ——不静默换后端，选择面落 placeholder 时使用处 Unsupported 点名）。
pub struct Rr3WifiStoreUnavailable;

impl Rr3WifiStore for Rr3WifiStoreUnavailable {
    fn rr3_wifi_connect(&self, _ssid: &str, _pass: &str) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("placeholder/wifi-store"))
    }
    fn rr3_wifi_forget(&self) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("placeholder/wifi-store"))
    }
    fn rr3_wifi_ssid(&self) -> Result<Option<Rr3SsidText>, Rr3HalError> {
        Err(Rr3HalError::Unsupported("placeholder/wifi-store"))
    }
}

#[cfg(test)]
mod tests;

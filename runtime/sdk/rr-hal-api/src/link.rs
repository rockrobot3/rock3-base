// SPDX-License-Identifier: Apache-2.0
//! 链路契约：链路状态摘要、SSID 定长文本、扫描摘要与链路读数面。

use crate::err::{rr3_copy_trim, Rr3HalError};

/// SSID 定长文本（[`Rr3LinkState`] 载荷）。IEEE 802.11 SSID 上限 32 octets，
/// 定长 + 长度承载，`⊙` 跨片不再过 `String`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rr3SsidText {
    bytes: [u8; 32],
    len: u8,
}

impl Rr3SsidText {
    /// 缓冲容量（octets，IEEE 802.11 SSID 上限）
    pub const fn rr3_ssid_text_cap() -> usize {
        32
    }

    /// 空 SSID（定长值类型的零值；扫描摘要数组初始化用）
    pub const fn rr3_ssid_text_empty() -> Self {
        Self {
            bytes: [0u8; 32],
            len: 0,
        }
    }

    /// 从字符串构造，按 char 边界截断到 32 octets（SSID 是观测读数不是指令，
    /// 超长截断进摘要；真 SSID 本就不该超限）
    pub fn rr3_ssid_text_new(s: &str) -> Self {
        let mut bytes = [0u8; 32];
        let len = rr3_copy_trim(s, &mut bytes);
        Self {
            bytes,
            len: len as u8,
        }
    }

    /// 文本视图
    pub fn rr3_ssid_text_as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

/// 单条扫描可见 AP（定长值类型，跨片无堆）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3WifiAp {
    /// 广播 SSID（空 SSID 的隐藏网在解析层已跳过）
    pub ssid: Rr3SsidText,
    /// 信号强度 dBm（读不到为 None，不编造）
    pub rssi_dbm: Option<i8>,
    /// 是否加密（有安全套件为 true）
    pub auth: bool,
}

impl Rr3WifiAp {
    /// 空条目（数组初始化零值）
    pub const fn rr3_wifi_ap_empty() -> Self {
        Self {
            ssid: Rr3SsidText::rr3_ssid_text_empty(),
            rssi_dbm: None,
            auth: false,
        }
    }
}

/// 扫描结果条数上限（固定容量，跨片无堆；超出丢弃最弱之外的靠后条目）。
pub const RR3_WIFI_SCAN_MAX: usize = 16;

/// 一次扫描的 AP 摘要表（固定容量 + 长度；不排序、不编造）。
#[derive(Debug, Clone, Copy)]
pub struct Rr3WifiScan {
    aps: [Rr3WifiAp; RR3_WIFI_SCAN_MAX],
    len: usize,
}

impl Rr3WifiScan {
    /// 空扫描表
    pub const fn rr3_wifi_scan_new() -> Self {
        Self {
            aps: [Rr3WifiAp::rr3_wifi_ap_empty(); RR3_WIFI_SCAN_MAX],
            len: 0,
        }
    }

    /// 追加一条（满则拒，返回 false；不静默覆盖已有条目）
    pub fn rr3_wifi_scan_push(&mut self, ap: Rr3WifiAp) -> bool {
        if self.len >= RR3_WIFI_SCAN_MAX {
            return false;
        }
        self.aps[self.len] = ap;
        self.len += 1;
        true
    }

    /// 当前条数
    pub fn rr3_wifi_scan_len(&self) -> usize {
        self.len
    }

    /// 已填条目视图
    pub fn rr3_wifi_scan_aps(&self) -> &[Rr3WifiAp] {
        &self.aps[..self.len]
    }
}

impl Default for Rr3WifiScan {
    fn default() -> Self {
        Self::rr3_wifi_scan_new()
    }
}

/// 链路状态摘要
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3LinkState {
    pub up: bool,
    pub ssid: Option<Rr3SsidText>,
    pub rssi_dbm: Option<i8>,
}

/// 网络链路读数
pub trait Rr3Link {
    fn state(&self) -> Result<Rr3LinkState, Rr3HalError>;

    /// 扫描可见 AP（固定容量摘要）。后端不支持时显式回错，不返回空表冒充
    /// "周围没有网"。
    fn scan(&self) -> Result<Rr3WifiScan, Rr3HalError>;
}

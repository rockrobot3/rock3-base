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
        crate::rr3_text_as_str(&self.bytes, self.len)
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

/// 无网配网热点后端能力（全形态 AP 主通道，ADR §0.22.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3ApBackend {
    Unsupported,
    NetworkManager,
    HostapdDnsmasq,
    Sim,
}

impl Rr3ApBackend {
    pub const fn rr3_ap_backend_name(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::NetworkManager => "nm-hotspot",
            Self::HostapdDnsmasq => "hostapd+dnsmasq",
            Self::Sim => "sim",
        }
    }
}

/// 配网热点状态快照（`active` 只表本机热点已拉起，不推演上游链路）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3ApState {
    pub active: bool,
    pub ssid: Option<Rr3SsidText>,
    pub backend: Rr3ApBackend,
}

impl Rr3ApState {
    pub const fn rr3_ap_state_new(
        active: bool,
        ssid: Option<Rr3SsidText>,
        backend: Rr3ApBackend,
    ) -> Self {
        Self {
            active,
            ssid,
            backend,
        }
    }
}

/// BLE GATT 配网服务 UUID（RockRobot3 自定义 128-bit 命名空间，U12 契约）。
pub const RR3_BLE_SVC_UUID: &str = "52524b33-0001-4b33-8000-000000000001";
/// 配对码特征：write-only，严格 6 位 ASCII 数字，一次性，错 3 次锁死。
pub const RR3_BLE_PAIR_UUID: &str = "52524b33-0002-4b33-8000-000000000002";
/// 配网状态特征：read，单字节 ASCII：`0`=待配对、`1`=已配对、`2`=已锁定。
pub const RR3_BLE_STATUS_UUID: &str = "52524b33-0003-4b33-8000-000000000003";

/// BLE 外设真后端能力（U5/U14）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rr3BleBackend {
    Unsupported,
    BlueZ,
    Sim,
}

impl Rr3BleBackend {
    pub const fn rr3_ble_backend_name(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::BlueZ => "bluez-gatt",
            Self::Sim => "sim",
        }
    }
}

/// BLE 配网外设状态快照（广播在播 + 会话配对态 + 中心在链 + 配对锁定；
/// 不推演上游链路）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3BleState {
    pub active: bool,
    pub advertising: bool,
    pub paired: bool,
    pub connected: bool,
    pub locked: bool,
    pub name: Option<Rr3SsidText>,
    pub backend: Rr3BleBackend,
}

impl Rr3BleState {
    pub const fn rr3_ble_state_new(
        active: bool,
        advertising: bool,
        paired: bool,
        connected: bool,
        locked: bool,
        name: Option<Rr3SsidText>,
        backend: Rr3BleBackend,
    ) -> Self {
        Self {
            active,
            advertising,
            paired,
            connected,
            locked,
            name,
            backend,
        }
    }
}

/// 网络链路读数与无网热点能力面
pub trait Rr3Link {
    fn state(&self) -> Result<Rr3LinkState, Rr3HalError>;

    /// 扫描可见 AP（固定容量摘要）。后端不支持时显式回错，不返回空表冒充
    /// "周围没有网"。
    fn scan(&self) -> Result<Rr3WifiScan, Rr3HalError>;

    /// 当前可用的热点后端能力查询（构造不触设备的约定下，首次调用才探测）。
    fn ap_capability(&self) -> Rr3ApBackend {
        Rr3ApBackend::Unsupported
    }

    /// 拉起配网热点；凭据形制由后端校验，失败显式回错且不声称已启动。
    fn ap_start(&self, _ssid: &str, _pass: &str) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("wifi-ap"))
    }

    /// 关闭配网热点（未启动即幂等成功；删除连接配置由运维面另做）。
    fn ap_stop(&self) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("wifi-ap"))
    }

    /// 读取热点当前状态（未支持/未启动都如实回，不编造 SSID）。
    fn ap_state(&self) -> Result<Rr3ApState, Rr3HalError> {
        Err(Rr3HalError::Unsupported("wifi-ap"))
    }

    /// 当前可用的 BLE 外设真后端能力查询（首次调用才探测系统总线/适配器）。
    fn bt_capability(&self) -> Rr3BleBackend {
        Rr3BleBackend::Unsupported
    }

    /// 拉起 BLE GATT 配网服务并广播（`name` 为广播名，`pin` 为 6 位配对码；
    /// 形制非法/后端不可用/注册失败显式回错，不声称已广播）。
    fn ble_start(&self, _name: &str, _pin: &str) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-gatt"))
    }

    /// 关闭 BLE 广播并注销 GATT 应用（未启动即幂等成功）。
    fn ble_stop(&self) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-gatt"))
    }

    /// 读取 BLE 配网服务状态（未支持/未启动如实回，不编造配对态）。
    fn ble_state(&self) -> Result<Rr3BleState, Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-gatt"))
    }

    /// 取出一条已通过分片重组与 CRC 校验的 BLE 控制请求整帧；无请求回 `None`。
    fn ble_poll_req(&self, _out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        Ok(None)
    }

    /// 写入 BLE 应答整帧（校验帧形制后保存，供回复特征读回）。
    fn ble_post_reply(&self, _frame: &[u8]) -> Result<(), Rr3HalError> {
        Err(Rr3HalError::Unsupported("ble-gatt"))
    }
}

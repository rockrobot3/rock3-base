// SPDX-License-Identifier: Apache-2.0
//! Linux（NetworkManager）链路读数后端。编译门单重：`target_os = "linux"`。
//!
//! 链路读写选 **nmcli 子进程轮询**（配网/对拍命令已在 nmcli 上，保持零额外链路
//! D-Bus 面）；BLE GATT 外设另走 `linux_ble.rs` 的 BlueZ system D-Bus（zbus 阻塞
//! 面，仅 Linux 目标依赖）。HAL 每次 `state()` 现读现报，不持 fd。
//!
//! 一轮两次调用（terse `-t`）：① `dev show <if>` 取 STATE=100 即 up、CONNECTION、TYPE；
//! ② up 且 wifi 时 `dev wifi list --rescan no` 取 `*` 行，SIGNAL 按 q/2−100 近似折算；
//! 缓存空/失败 → SSID 回落 CONNECTION（仅 wifi）、RSSI None，不编造。
//!
//! 分工同 sim：NM 承载配网与重连，模块侧只读翻转上报；`up=false` 时 ssid/rssi 强制 None。
//! 非 wifi 在链同样不上报 ssid——CONNECTION 是有线也有的连接名，不是广播名（批834）。
//!
//! 超时：每次调用受模块 `timeout_ms` 管住——到点 kill 并显式回错；管道读各挂一档
//! `timeout`（与 conventions 的"各读独立一档"同口径，均为幸存孙进程兜底）。

use std::path::PathBuf;
use std::time::Duration;

use crate::nmcli_support::{rr3_nm_field, rr3_nm_run, rr3_nm_unescape};
use crate::{
    Rr3ApBackend, Rr3ApState, Rr3BleBackend, Rr3BleState, Rr3HalError, Rr3Link, Rr3LinkState,
    Rr3SsidText, Rr3WifiAp, Rr3WifiScan, RR3_WIFI_SCAN_MAX,
};

/// GENERAL.STATE 值 → 在链：取首个空格前的数字段 == 100（NM terse 形如
/// `100 (connected)` / `30 (disconnected)`）。解析失败一律 false——不认的
/// 状态不编造成在线。
fn rr3_nm_state_up(value: &str) -> bool {
    value
        .split_whitespace()
        .next()
        .and_then(|t| t.parse::<u8>().ok())
        .map(|n| n == 100)
        .unwrap_or(false)
}

/// GENERAL.CONNECTION 值 → SSID 候选：`--`（NM 空值）或空串 → None。
fn rr3_nm_ssid_opt(value: &str) -> Option<String> {
    let v = value.trim();
    (!["", "--"].contains(&v)).then(|| rr3_nm_unescape(v))
}

/// `dev wifi list` 一行 → (ssid, 质量百分比)。IN-USE 是行首段（`*` 表示
/// 当前连接的 AP），SIGNAL 是行尾数字段，中间整段是 SSID（可能含转义冒号，
/// 两端夹逼中间不拆）。IN-USE 非 `*` 返回 None（调用方逐行找当前 AP）。
fn rr3_nm_wifi_row(line: &str) -> Option<(String, u8)> {
    let (in_use, rest) = line.split_once(':')?;
    let (ssid_raw, sig_raw) = rest.rsplit_once(':')?;
    let q = sig_raw.trim().parse::<u8>().ok()?;
    (in_use == "*").then(|| (rr3_nm_unescape(ssid_raw), q))
}

/// 质量百分比 → dBm（经验线性 dBm ≈ q/2 − 100；NM 不出 dBm，近似折算注释
/// 钉死）。q=0（无信号读数）→ None，不报假的 −100。
fn rr3_nm_signal_to_dbm(q: u8) -> Option<i8> {
    if q == 0 {
        return None;
    }
    let dbm = (q as i32 / 2) - 100;
    Some(dbm.clamp(-100, -1) as i8)
}

/// `dev wifi list` 扫描行 → (AP 摘要, 质量百分比)：四段
/// `IN-USE:SSID:SIGNAL:SECURITY`。SSID 可含转义冒号（两端夹逼中间不拆），
/// SECURITY 可能带空格（如 `WPA1 WPA2`），故从右往左切两刀。空 SSID（隐藏网）
/// 与信号段非数字的行跳过（不编造）。
fn rr3_nm_scan_row(line: &str) -> Option<(Rr3WifiAp, u8)> {
    let (_in_use, rest) = line.split_once(':')?;
    let (head, sec_raw) = rest.rsplit_once(':')?;
    let (ssid_raw, sig_raw) = head.rsplit_once(':')?;
    let ssid = rr3_nm_unescape(ssid_raw);
    let q = sig_raw.trim().parse::<u8>().ok()?;
    let sec = sec_raw.trim();
    (!ssid.trim().is_empty()).then(|| {
        (
            Rr3WifiAp {
                ssid: Rr3SsidText::rr3_ssid_text_new(&ssid),
                rssi_dbm: rr3_nm_signal_to_dbm(q),
                auth: !(sec.is_empty() | (sec == "--")),
            },
            q,
        )
    })
}

/// 去重写入一格：同 SSID 保留信号最强（q 高者胜，同 q 保留先到），表满丢弃。
fn rr3_nm_scan_put(
    items: &mut [(Rr3WifiAp, u8); RR3_WIFI_SCAN_MAX],
    n: &mut usize,
    ap: Rr3WifiAp,
    q: u8,
) {
    let text = ap.ssid.rr3_ssid_text_as_str();
    let pos = items[..*n]
        .iter()
        .position(|(x, _)| x.ssid.rr3_ssid_text_as_str() == text);
    let Some(i) = pos else {
        if *n < RR3_WIFI_SCAN_MAX {
            items[*n] = (ap, q);
            *n += 1;
        }
        return;
    };
    let _ = (q > items[i].1).then(|| items[i] = (ap, q));
}

/// 扫描输出 → 去重摘要表：同 SSID 保留信号最强一条（q 高者胜；q 同保留先到者），
/// 顺序沿用 nmcli 输出序（按信号降序），表满后丢弃靠后条目。
fn rr3_nm_scan_parse(out: &str) -> Rr3WifiScan {
    let mut items = [(Rr3WifiAp::rr3_wifi_ap_empty(), 0u8); RR3_WIFI_SCAN_MAX];
    let mut n = 0usize;
    out.lines()
        .filter_map(rr3_nm_scan_row)
        .for_each(|(ap, q)| rr3_nm_scan_put(&mut items, &mut n, ap, q));
    let mut scan = Rr3WifiScan::rr3_wifi_scan_new();
    items[..n].iter().for_each(|(ap, _)| {
        let _ = scan.rr3_wifi_scan_push(*ap);
    });
    scan
}

/// linux NetworkManager 链路读数（[`crate::Rr3Link`] 的 linux 后端）。
///
/// 选择函数（[`crate::backend::rr3_hal_link`]）不触设备：构造只记接口名、
/// nmcli 程序路径与子进程超时，首次 `state()` 才起子进程（构造零副作用同
/// pwm/gpio/power 后端口径）。`nmcli` 程序路径与超时都是构造参数：缺省路径
/// `nmcli` 走 PATH，超时由模块 config 的 `timeout_ms` 传入（N-2 生效点），
/// 测试传假脚本绝对路径注入编排，零全局环境污染。
pub struct Rr3LinuxNmLink {
    ifname: String,
    nmcli: PathBuf,
    nmcli_timeout: Duration,
    ap: crate::linux_ap::Rr3LinuxAp,
    ble: crate::linux_ble::Rr3LinuxBle,
}

impl Rr3LinuxNmLink {
    /// 指定接口、nmcli 程序路径与子进程超时构造（选择函数从生效物理绑定取
    /// `link_ifname`，批D④ fail-closed——接口名没有代码缺省，描述符/env 都没
    /// 给就在选择面点名；超时也没有代码缺省，模块 config `timeout_ms` 传入。
    /// 测试传假脚本绝对路径注入编排，零全局环境污染）
    pub fn rr3_linux_link_new(
        ifname: impl Into<String>,
        nmcli: impl Into<PathBuf>,
        nmcli_timeout: Duration,
    ) -> Self {
        let ifname = ifname.into();
        let nmcli = nmcli.into();
        let ap = crate::linux_ap::Rr3LinuxAp::rr3_linux_ap_new(
            ifname.clone(),
            nmcli.clone(),
            nmcli_timeout,
        );
        Self {
            ifname,
            nmcli,
            nmcli_timeout,
            ap,
            ble: crate::linux_ble::Rr3LinuxBle::rr3_default(),
        }
    }

    /// 起一次 nmcli 子进程：spawn + 超时守护 + 管道读的机制本体在
    /// [`crate::nmcli_support::rr3_nm_run`]（M-γ 起与配网凭据存储共享，一个
    /// 事实一个真值点），此处只绑定本后端的程序路径与超时。
    fn nm(&self, args: &[&str]) -> Result<String, Rr3HalError> {
        rr3_nm_run(&self.nmcli, args, self.nmcli_timeout)
    }
}

impl Rr3Link for Rr3LinuxNmLink {
    fn state(&self) -> Result<Rr3LinkState, Rr3HalError> {
        let show = self.nm(&[
            "-t",
            "-f",
            "GENERAL.STATE,GENERAL.CONNECTION,GENERAL.TYPE",
            "dev",
            "show",
            &self.ifname,
        ])?;
        let up = rr3_nm_field(&show, "GENERAL.STATE")
            .map(rr3_nm_state_up)
            .unwrap_or(false);
        // 断链强制 None（同 sim 断链语义）；非 wifi 设备无 SSID/RSSI 词汇。
        // 契约面 SSID 是定长 Rr3SsidText（批I F1），nmcli 读出的 String 收编入
        // 32 octets 缓冲（超长截断——SSID 域本身 ≤32 octets，截断是防御面）
        let mut st = Rr3LinkState {
            up,
            ssid: rr3_link_ssid(&show, up),
            rssi_dbm: None,
        };
        self.rr3_wifi_fill(&show, &mut st);
        Ok(st)
    }

    /// 真扫描：`nmcli dev wifi list --rescan yes`（让 NM 现扫）；NM 拒绝立即
    /// 重扫（刚扫过/无权限）时回落 `--rescan no` 取 NM 现有缓存表，仍失败即
    /// 回错——绝不返回空表冒充"周围没有网"。
    fn scan(&self) -> Result<Rr3WifiScan, Rr3HalError> {
        let mut base: Vec<&str> = vec![
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY",
            "dev",
            "wifi",
            "list",
            "ifname",
            &self.ifname,
        ];
        let mut yes = base.clone();
        yes.extend(["--rescan", "yes"]);
        base.extend(["--rescan", "no"]);
        let out = self.nm(&yes).or_else(|_| self.nm(&base))?;
        Ok(rr3_nm_scan_parse(&out))
    }

    fn ap_capability(&self) -> Rr3ApBackend {
        self.ap.rr3_ap_capability()
    }

    fn ap_start(&self, ssid: &str, pass: &str) -> Result<(), Rr3HalError> {
        self.ap.rr3_ap_start(ssid, pass)
    }

    fn ap_stop(&self) -> Result<(), Rr3HalError> {
        self.ap.rr3_ap_stop()
    }

    fn ap_state(&self) -> Result<Rr3ApState, Rr3HalError> {
        self.ap.rr3_ap_state()
    }

    fn bt_capability(&self) -> Rr3BleBackend {
        self.ble.rr3_bt_capability()
    }

    fn ble_start(&self, name: &str, pin: &str) -> Result<(), Rr3HalError> {
        self.ble.rr3_ble_start(name, pin)
    }

    fn ble_stop(&self) -> Result<(), Rr3HalError> {
        self.ble.rr3_ble_stop()
    }

    fn ble_state(&self) -> Result<Rr3BleState, Rr3HalError> {
        self.ble.rr3_ble_state()
    }

    fn ble_poll_req(&self, out: &mut [u8]) -> Result<Option<usize>, Rr3HalError> {
        self.ble.rr3_ble_poll_req(out)
    }

    fn ble_post_reply(&self, frame: &[u8]) -> Result<(), Rr3HalError> {
        self.ble.rr3_ble_post_reply(frame)
    }
}

impl Rr3LinuxNmLink {
    /// wifi 支路补齐 SSID/RSSI（非 wifi / 断链不动；缓存空或调用失败静默回落，
    /// 不编造）。
    fn rr3_wifi_fill(&self, show: &str, st: &mut Rr3LinkState) {
        if !st.up || rr3_nm_field(show, "GENERAL.TYPE") != Some("wifi") {
            return;
        }
        // 只读缓存不触发扫描（扫描秒级阻塞，不进周期拍）；失败回落
        // CONNECTION 的 SSID、RSSI None，不编造
        let Ok(list) = self.nm(&[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL",
            "dev",
            "wifi",
            "list",
            "ifname",
            &self.ifname,
            "--rescan",
            "no",
        ]) else {
            return;
        };
        rr3_wifi_pick(&list, st);
    }
}

/// 从 `wifi list` 行里取活动网络（SSID + 信号），取不到即不动读数。
fn rr3_wifi_pick(list: &str, st: &mut Rr3LinkState) {
    if let Some((pick_ssid, q)) = list.lines().find_map(rr3_nm_wifi_row) {
        st.ssid = Some(Rr3SsidText::rr3_ssid_text_new(&pick_ssid));
        st.rssi_dbm = rr3_nm_signal_to_dbm(q);
    }
}

/// 断链或非 wifi 强制 None（同 sim 断链语义）；在线 wifi 取活动连接名作候选
/// ——GENERAL.CONNECTION 是连接配置名，有线设备也有，不能当广播名上报（批834）。
fn rr3_link_ssid(show: &str, up: bool) -> Option<Rr3SsidText> {
    if !up || rr3_nm_field(show, "GENERAL.TYPE") != Some("wifi") {
        return None;
    }
    rr3_nm_field(show, "GENERAL.CONNECTION")
        .and_then(rr3_nm_ssid_opt)
        .map(|s| Rr3SsidText::rr3_ssid_text_new(&s))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

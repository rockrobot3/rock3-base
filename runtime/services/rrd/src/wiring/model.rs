// SPDX-License-Identifier: Apache-2.0
//! 接线档模型与路径定位（批898 自 `wiring.rs` 按职责拆出）：线组/整档的不可变
//! 快照，以及由 `--profile` 与 `--machine` 推导 `<root>/hardware/machines/*.toml`
//! 的路径单点。文本解析与逐键校验留在父模块。

use std::path::PathBuf;
/// 一条线组（§4.3 九字段，不可变快照）
#[derive(Debug, Clone, PartialEq)]
pub struct Rr3Wire {
    /// 板上连接器位号（一连接器一组线，本档内唯一）
    pub connector: String,
    /// 排针物理序号（与 hdr 丝印一致），与 signal 位序对应
    pub hdr_pin: Vec<i64>,
    /// 每个导体的信号名：`vcc`/`gnd` 或 [pins] 的 pin_id
    pub signal: Vec<String>,
    /// 电力网络 → domains 外键（`"none"` = 纯信号/地线组的合法显式值）
    pub net: String,
    /// 本线承载的下游线组位号（F-10 的修法：额定电流按加总判，不按单角色判；
    /// 无下游显式写 []）
    pub feeds: Vec<String>,
    /// 对端连接器型号 → devices.toml 的 mate 外键（`"none"` = 排针/焊线直连）
    pub mate: String,
    /// 有无物理防呆（缺失即红，§5 缺失语义列）
    pub keyed: bool,
    /// 线材额定电流 A（校验⑦-c 的判据面，批N2 消费）
    pub rated_a: f64,
    /// 共地点标识（"单点共地铁律"的数据位；无地导体显式写 "none"）
    pub gnd_common: String,
}

/// 一份接线档（不可变快照）。声明序 = TOML 序，不携带顺序语义。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rr3Wiring {
    pub wires: Vec<Rr3Wire>,
}

/// 解析最终 machine 并给出接线档路径（与 modules-root 同一布局纪律，见模块
/// 头注释）：`<root>/hardware/machines/<machine>.toml`。machine 缺省读装配单顶层
/// `machine` 键（缺键即明确报错，不回落文件名 stem），`Some` 为 `--machine` 覆盖。
/// 返回 (路径, 最终 machine)——boot 与自检要的正是这两件，单点解析不各自重读
/// 装配单造第二真值点。
pub fn rr3_wiring_locate(
    profile: &std::path::Path,
    machine: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let abs = crate::profile::rr3_profile_abs(profile)?;
    let machine = machine
        .map(str::to_string)
        .map_or_else(|| crate::profile::rr3_profile_machine(&abs), Ok)?;
    if !crate::profile::rr3_machine_ok(&machine) {
        return Err(format!(
            "machine 值「{machine}」非法（须为字母数字与 -_，不得含路径分隔符）"
        ));
    }
    let root = crate::profile::rr3_profiles_root(&abs)?;
    let path = crate::profile::rr3_layout_dir(root, "hardware")
        .join("machines")
        .join(format!("{machine}.toml"));
    Ok((path, machine))
}

/// 由装配单路径推导接线档路径（不看 `--machine` 覆盖）。
pub fn rr3_wiring_path(profile: &std::path::Path) -> Result<PathBuf, String> {
    rr3_wiring_locate(profile, None).map(|(path, _)| path)
}

/// 指定最终 machine 的接线档路径（`--machine` 覆盖入口）。
pub fn rr3_wiring_path_for(profile: &std::path::Path, machine: &str) -> Result<PathBuf, String> {
    rr3_wiring_locate(profile, Some(machine)).map(|(path, _)| path)
}

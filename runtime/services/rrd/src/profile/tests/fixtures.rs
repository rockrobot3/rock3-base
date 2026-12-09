// SPDX-License-Identifier: Apache-2.0
//! profile 测试面的共享夹具（自 `tests.rs` 原样迁出）：真档文本 `GOOD`/`ESP32_GOOD`、
//! 接线档底稿、`Root` 临时仓与三类构造器、`boot_inputs*` 装载助手。
//! 判据用例仍按被试面分居 `tests/` 各子模块，只经 `pub(super)` 消费本文件。

use std::path::{Path, PathBuf};

use super::super::*;

pub(super) const GOOD: &str = concat!(
    r#"
schema_version = 5

[os]
route = "distro"

[runtime]
log_ring_cap = 512
hal_backend = "sim"

[platform]
tier = "host"
chip = "rk3566"

[supplies]
watchdog_present = true
watchdog_timeout_ms = 15000
watchdog_feeder = "rrd"
tick_period_ms = 200
tick_jitter_ms = 100
safety_core_interval_ms = 1000

"#,
    include_str!("../../testdata/domain_batt_none.toml"),
    include_str!("../../testdata/domain_rail5v.toml"),
    r#"
# [supplies.budget]（schema 4，校验⑩ 分母）：host 档合法不适用必须显式写，不许留空
[supplies.budget]
not_applicable = true

"#,
    include_str!("../../testdata/mod3_bindings_enabled.toml"),
    r#"
[slots]
present = ["act.servo", "cognition.llm", "power.charger"]

"#,
    include_str!("../../testdata/pin_servo_pan.toml"),
    r#"
[[pin]]
role = "power.charger.meter"
controller = "i2c1"
addr = "0x70"
device = "INA219"
direction = "in"
mux_group = []
"#,
);

/// 接线档底稿（§4.3 九字段，与 wiring.rs 测试区 GOOD 同形状）：单一真值
/// `testdata/wiring_bottom.toml`。单线组只挂 vcc/gnd 与电力导体（net=rail5v
/// 在 GOOD 两域在册）——对 [[pin]] 增删免疫，删 pin 的用例不因 ⑦-a 误红。
/// 校验⑦ 反例用 `write_wiring` 覆写。
pub(super) const GOOD_WIRING: &str = include_str!("../../testdata/wiring_bottom.toml");

/// 全部规则走真的 rock3-contracts/capability/slots.toml 与 rock3-contracts/capability/roles.toml（查册真值同源），
/// 夹具落 pid 唯一临时目录
pub(super) struct Root {
    pub(super) dir: PathBuf,
}

impl Root {
    pub(super) fn new(tag: &str) -> Root {
        let dir = std::env::temp_dir().join(format!("rr3-profile-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(dir.join("profiles")).expect("建 profiles 目录");
        // 夹具根一律取 canonicalize 产物：生产面推导接线档会对装配单先 canonicalize，
        // 而 macOS 的 temp_dir 是 /var→/private/var 符号链接——不归一会把"同一条
        // 路径"比成两个（本机门禁实测 /var/folders/… vs /private/var/folders/…）。
        let dir = dir.canonicalize().expect("夹具根可 canonicalize");
        let root = Root { dir };
        root.stage_servo_module();
        root
    }

    /// stage rr3-pa 的 servo 件装配清单（五键 demands，与仓内 servo 件同形状）：
    /// 门 c（⑨-c）起装载链对 kind=power 角色执法预算与覆盖判据，GOOD 夹具的
    /// act.axis.pwm pin 绑 rr3-pa——无 stage 件则所有 boot 用例被 ⑨ 覆盖判据误红。
    /// 反例用例经覆写本文件构造（空申报 / 追加 oled 件）。
    pub(super) fn stage_servo_module(&self) {
        let a = self
            .dir
            .join("rock3-modules/rr3-pa/atoms/servo/assemble.toml");
        std::fs::create_dir_all(a.parent().expect("必有父目录")).expect("建 atoms 目录");
        // 件装配清单单一真值（testdata/servo_assemble.toml，与 e2e_act /
        // domain_write 测试区同一底稿）
        std::fs::write(&a, include_str!("../../testdata/servo_assemble.toml"))
            .expect("stage servo assemble.toml");
    }

    /// 覆写 stage 件申报面为"未申报"（⑨ 覆盖判据红例的构造器）
    pub(super) fn stage_servo_undeclared(&self) {
        let a = self
            .dir
            .join("rock3-modules/rr3-pa/atoms/servo/assemble.toml");
        std::fs::write(
            &a,
            "schema_version = 2\n\n[assemble]\nhandles = [\n  { trait = \"Rr3PwmServo\", desc_key = \"pwm_chip\" },\n]\nops = []\n",
        )
        .expect("覆写 servo assemble.toml");
    }

    /// 追加一件显示件（Rr3Display/spi_device，rail5v 700 critical）——"舵机
    /// 堵转叠加满亮屏超 2A"预算红例与组收窄绿例的构造器（§9 N2 判据列）；
    /// 无对应角色 pin，实例数走归因地板 1（宁超算不漏算）；group 传 TOML
    /// 数组字面量（`[]` = 不分组最坏口径，`["axis"]` = 组互斥申报）
    pub(super) fn stage_display_atom(&self, name: &str, group: &str) {
        let dir = self.dir.join("rock3-modules/rr3-pa/atoms").join(name);
        std::fs::create_dir_all(&dir).expect("建显示件目录");
        std::fs::write(
            dir.join("assemble.toml"),
            concat!(
                "schema_version = 2\n\n[assemble]\n",
                "handles = [\n  { trait = \"Rr3Display\", desc_key = \"spi_device\" },\n]\n",
                "ops = []\n",
                "demands = [\n  { rail = \"rail5v\", peak_ma = 700, sustained_ma = 120, critical = true, concurrency_group = ",
            )
            .to_string()
                + group
                + " },\n]\n",
        )
        .expect("stage 显示件 assemble.toml");
    }

    /// 追加一件内存申报件（校验⑩ 分子面用例构造器）：空注入面（no_injection
    /// 显式）+ 合成内存申报。诚实注记（防 L-24 假绿指控）：申报义务未触发
    /// ——板侧任务映射未建模归 0.0.7 批G/批D1，本批红例用合成申报验判据
    /// 实体与装载拒链，非真实件账。
    pub(super) fn stage_memory_atom(&self, name: &str, stack: i64, heap: i64) {
        let dir = self.dir.join("rock3-modules/rr3-pa/atoms").join(name);
        std::fs::create_dir_all(&dir).expect("建内存申报件目录");
        std::fs::write(
            dir.join("assemble.toml"),
            format!(
                "schema_version = 2\n\n[assemble]\nhandles = []\nops = []\nno_injection = true\ntask_stack_bytes = {stack}\nheap_peak_bytes = {heap}\n"
            ),
        )
        .expect("stage 内存申报件 assemble.toml");
    }

    /// 落装配单并同批 stage 接线档（`rock3-hardware/machines/<machine>.toml`，与
    /// [`crate::wiring::rr3_wiring_path`] 推导同一布局）——装载期
    /// 校验⑦要求装机档必在，缺省给 GOOD_WIRING，反例随后覆写。
    pub(super) fn write_profile(&self, name: &str, text: &str) -> PathBuf {
        let p = self.dir.join("profiles").join(name);
        let stem = Path::new(name)
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .expect("夹具装配单须有文件名");
        // 夹具默认注入顶层 machine = 文件名 stem（真实装配单均显式带该键）；
        // 缺键红例另走 raw 写文件，不经此注入。
        let text = if text
            .lines()
            .any(|l| l.trim_start().starts_with("machine ="))
        {
            text.to_string()
        } else {
            format!("machine = \"{stem}\"\n{text}")
        };
        std::fs::write(&p, text).expect("写装配单");
        self.write_wiring(&p, GOOD_WIRING);
        p
    }

    /// 落一份接线档到 `<root>/hardware/machines/<装配单 stem>.toml`。
    pub(super) fn write_wiring(&self, profile: &Path, text: &str) {
        let stem = profile
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .expect("夹具装配单须有文件名");
        let w = self
            .dir
            .join("hardware")
            .join("machines")
            .join(format!("{stem}.toml"));
        std::fs::create_dir_all(w.parent().expect("接线档必有父目录")).expect("建 hardware 目录");
        std::fs::write(&w, text).expect("写接线档");
    }

    /// 落一份轴档案到 `<root>/hardware/machines/axis/<machine>-<stem>.toml`（件二
    /// 装载器落位；批N3 件三执行轴状态投影的用例夹具，与 write_wiring 同一
    /// 形态目录推导，文件名带机型前缀以按机型隔离）。
    pub(super) fn write_axis(&self, profile: &Path, stem: &str, text: &str) {
        let shape = profile
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .expect("夹具装配单须有文件名");
        let a = self
            .dir
            .join("hardware")
            .join("machines")
            .join("axis")
            .join(format!("{shape}-{stem}.toml"));
        std::fs::create_dir_all(a.parent().expect("轴档案必有父目录")).expect("建 axis 目录");
        std::fs::write(&a, text).expect("写轴档案");
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 测试本地帮手：真契约三册（slots/roles/devices）+ 由装配单路径推导的接线档
/// （`rock3-hardware/machines/<machine>.toml`）——与 daemon `--profile` 正门同一条推导路，
/// 顺带把路径推导钉进每条用例。平台表目录同样走编译期真值（rr-registry 常量，
/// 与真仓 rock3-hardware/soc 同一册——夹具不复制契约，真值同源纪律）。
pub(super) fn boot_inputs(p: &Path) -> Result<Rr3ProfileBoot, String> {
    let wiring = fixture_wiring(p);
    rr3_boot_inputs(
        p,
        Path::new(RR3_CONTRACT_SLOTS_PATH),
        Path::new(RR3_CONTRACT_ROLES_PATH),
        Path::new(RR3_CONTRACT_DEVICES_PATH),
        &wiring,
        Path::new(rr_registry::RR3_CONTRACT_PLATFORM_PATH),
    )
}

/// 夹具接线档路径：正常走装载链同一推导（读装配单顶层 machine）；装配单本身
/// 不可读/超界（如超界拒收用例）时退回 `<root>/hardware/machines/<stem>.toml`，
/// 让带帽读取在 `rr3_boot_inputs` 里报出被测的那条错，而不是在此提前 panic。
fn fixture_wiring(p: &Path) -> std::path::PathBuf {
    if let Ok(w) = crate::wiring::rr3_wiring_path(p) {
        return w;
    }
    let stem = p
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("machine");
    p.parent()
        .and_then(|x| x.parent())
        .unwrap_or_else(|| Path::new("."))
        .join("hardware/machines")
        .join(format!("{stem}.toml"))
}

/// 同 [`boot_inputs`]，探测件注入版（MC-4 门禁用例）。
pub(super) fn boot_inputs_with_probe(
    p: &Path,
    probe: &dyn crate::probe::Rr3Probe,
) -> Result<Rr3ProfileBoot, String> {
    let wiring = fixture_wiring(p);
    rr3_boot_with_probe(
        p,
        Path::new(RR3_CONTRACT_SLOTS_PATH),
        Path::new(RR3_CONTRACT_ROLES_PATH),
        Path::new(RR3_CONTRACT_DEVICES_PATH),
        &wiring,
        Path::new(rr_registry::RR3_CONTRACT_PLATFORM_PATH),
        probe,
    )
}

/// 平台事实表真值点（校验③④⑤⑧的判据前件，esp32 真形态实例——与
/// rr-registry 平台单测同一 include 路径，真值同源不复制）。
pub(super) fn platform_esp32_text() -> &'static str {
    include_str!("../../../../../../../rock3-hardware/soc/esp32.toml")
}

/// 平台文本注入版帮手（施工图 Task 4 Interfaces）：platform 文本落 Root 临时
/// 目录的 `platform/<chip>.toml`——与 daemon 的 rock3-hardware/soc/ 选册同布局，
/// chip 固定 esp32（本组用例的夹具装配单都声明 chip = "esp32"）。
pub(super) fn rr3_profile_from_text_with_platform(
    tag: &str,
    profile_text: &str,
    platform_text: &str,
) -> Result<Rr3ProfileBoot, String> {
    let root = Root::new(tag);
    let p = root.write_profile("plat.toml", profile_text);
    let dir = root.dir.join("platform");
    std::fs::create_dir_all(&dir).expect("建 platform 目录");
    std::fs::write(dir.join("esp32.toml"), platform_text).expect("写平台表");
    boot_inputs_in(&root, &p, &dir)
}

/// [`boot_inputs`] 的平台目录显式版（上面两个帮手的共同实现）。
pub(super) fn boot_inputs_in(
    root: &Root,
    p: &Path,
    platform_dir: &Path,
) -> Result<Rr3ProfileBoot, String> {
    let _ = root; // Root 只为临时目录的生命周期在场（Drop 清树）
    let wiring = crate::wiring::rr3_wiring_path(p).expect("夹具装配单必须能推导接线档");
    rr3_boot_inputs(
        p,
        Path::new(RR3_CONTRACT_SLOTS_PATH),
        Path::new(RR3_CONTRACT_ROLES_PATH),
        Path::new(RR3_CONTRACT_DEVICES_PATH),
        &wiring,
        platform_dir,
    )
}

/// 校验⑤⑧判据的 esp32 夹具底稿（rtos 档真形态）：LEDC 轴 + ADC 直读电表——
/// 电表 pin（controller = adc1、physical = [34]）是 batt 域的模拟测点
/// （sense 按 pin_id 引用，⑥-d 同一语法），34 ∈ esp32 adc_pins ⇒ 全绿基线；
/// 反例经定点替换构造。rtos 档不派生（host 档派生器不识别板侧词形）。
pub(super) const ESP32_GOOD: &str = concat!(
    r#"
schema_version = 5

[runtime]
log_ring_cap = 512
hal_backend = "sim"

[platform]
tier = "rtos"
chip = "esp32"

[supplies]
watchdog_present = true
watchdog_timeout_ms = 15000
watchdog_feeder = "rr-core"
tick_period_ms = 200
tick_jitter_ms = 100
safety_core_interval_ms = 1000

"#,
    include_str!("../../testdata/domain_batt_meter.toml"),
    include_str!("../../testdata/domain_rail5v.toml"),
    r#"
# [supplies.budget]（schema 4，校验⑩ 分母）：栈预算 = 2× 现役 16KB 任务 + 余量
# （board.rs THREAD_STACK/MIC_THREAD_STACK 同源）；堆三键 = ESP32-S3 数据表推算
# 的演练实例，对账归 0.0.7 真板。heap_reserved_bytes 与 rock3-profiles/variants/esp32-mini.toml
# 同账同值（批N4 件二 N-13 ②：16384 UART2_TX_RING + 65536 audio_q 峰值 + 512 渲染
# + 16384 板侧配置服务预留 = 98816——演练形状随真值面同批，防夹具与真值分叉）。
[supplies.budget]
not_applicable = false
task_stack_budget_bytes = 65536
heap_total_bytes = 327680
heap_reserved_bytes = 98816

"#,
    include_str!("../../testdata/mod3_bindings_enabled.toml"),
    r#"
[slots]
present = ["act.servo", "cognition.llm", "power.charger"]

[[pin]]
role = "act.axis.pwm"
instance = "pan"
controller = "ledc0"
channel = 0
physical = [32]
direction = "out"
rail = "rail5v"
failsafe = "release"
mux_group = []

[[pin]]
role = "power.battery.meter"
controller = "adc1"
addr = "none"
physical = [34]
direction = "in"
mux_group = []
"#,
);

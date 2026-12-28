// SPDX-License-Identifier: Apache-2.0
//! supervisor 的请求类型与 "我能起谁" 条目：manifest 解析与 entry 可执行门。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::manifest::{rr3_manifest_abs, rr3_manifest_parse, Rr3ManifestFacts};
use crate::registry::Rr3RestartPlan;
use crate::rr3_log;

/// 模块 manifest 读取上界（1 MiB，批815）：manifest 是 KB 级装配文件，超过即
/// 坏档或误指（日志/镜像）——每次 spawn 的重读不得由文件体量决定监督线程内存
/// （与模块侧 `rr3mod::RR3_BOOT_FILE_MAX` 同一口径）。
pub(super) const RR3_JOB_MANIFEST_MAX: u64 = 1024 * 1024;

/// 一个"我能起谁"的条目（E-1：`jobs` 的全集只由 `--manifest` 填）。
#[derive(Debug, Clone)]
pub struct Rr3SpawnJob {
    /// 每次重启重读（E-2：不加 `Rr3ManifestFacts.text`，身份来源就是这个路径）
    pub manifest_path: PathBuf,
    /// 已按 manifest 所在目录解析成绝对路径，且 E-3 的存在性 + 可执行位已查过
    pub entry: PathBuf,
    pub facts: Rr3ManifestFacts,
    /// 物理绑定描述符文本（ADR-0018 裁定 4、批D④）：装配单 [hardware] 的序列化
    /// 文本，daemon 组装时从装配链透传（`--manifest` 直起路径为空串 = 无描述符）。
    /// spawn 时空值不注入——模块侧 rr-hal 维持"无描述符"fail-closed 状态。
    pub hal_bindings: String,
    /// 执行轴状态注入文本（批N3 件三，件五消歧扩形）：装配链轴档案
    /// （`rock3-hardware/machines/axis/<machine>-*.toml`）中 instance 与轴读数（`RR3_HAL_PERIPH_AXIS`，
    /// 缺省契约常量）相等的恰一份合法装载的投影
    /// （`calibrated=<bool>,hard_stop=<词>,lo=<n>,hi=<n>,center=<n>`），daemon 同位
    /// 透传，spawn 时注入 `RR3_ACT_AXIS_STATE`；空串 = 不注入——模块侧折保守缺省
    /// （未标定不得自动，§6 硬约束），与 hal_bindings 同一条空值不注入纪律。
    pub axis_state: String,
    /// HAL 后端声明（P0-3 根因门）：装配单 [runtime].hal_backend，daemon 透传，
    /// spawn 时注入子进程 `RR3_HAL_BACKEND`。空串 = --manifest 调试路径不注入
    /// （模块侧走平台缺省，CI/本地可显式 env 覆盖）。消除"漏 env 静默落 sim"。
    pub hal_backend: String,
    /// 音频采集面后端覆盖（组合档 Pi×ESP32 用 esp32）：装配单 [runtime].audio_backend，
    /// daemon 透传，spawn 时注入子进程 `RR3_HAL_AUDIO_BACKEND`；None 不注入
    /// （音频面回落全局 hal_backend）。
    pub audio_backend: Option<String>,
    /// 舵机面后端覆盖（P0-4 组合档归属）：装配单 [runtime].servo_backend，daemon
    /// 透传，spawn 时注入子进程 `RR3_HAL_SERVO_BACKEND`；None 不注入（舵机面回落全局）。
    pub servo_backend: Option<String>,
    /// 显示面后端覆盖（P0-4 组合档归属）：装配单 [runtime].display_backend，daemon
    /// 透传，spawn 时注入子进程 `RR3_HAL_DISPLAY_BACKEND`；None 不注入（显示面回落全局）。
    pub display_backend: Option<String>,
    /// 启动装载时从磁盘 manifest 读到的原文 sha256（S03-2）：握手注册时与线上
    /// manifest 文本哈希对账，防 boot 后改盘/伪造同名清单；boot 期解析失败即无 job。
    pub manifest_sha256: String,
}

/// supervisor 的两种请求。`Boot` 来自 daemon 的启动序（E-7），`Restart` 来自
/// conn 收尾与 watchdog 到期那两路交出的计划（`Rr3Death::Broadcast` / `Rr3Expiry.restart`）。
pub enum Rr3SuperMsg {
    Boot(Box<Rr3SpawnJob>),
    Restart(Rr3RestartPlan),
    /// 手动重启（R4-b）：杀该名当前子进程，由既有收尸→崩溃记账→到期重启链拉起。
    RestartNow(String),
}

/// conn 线程与 watchdog 线程各持一份（`Sender` 可 clone）。发送失败只可能是
/// supervisor 已经死了 —— 那时打一行日志即可，两条调用方都不许 panic：
/// 守护进程不该因为起不了子进程就不服务已连上来的模块。
#[derive(Clone)]
pub struct Rr3Supervisor {
    tx: Sender<Rr3SuperMsg>,
}

impl Rr3Supervisor {
    pub fn rr3_new(tx: Sender<Rr3SuperMsg>) -> Self {
        Self { tx }
    }

    pub fn rr3_boot(&self, job: Rr3SpawnJob) {
        // 失败分支要点名是谁：`send` 吞掉的是整个消息，投递之后再读 `job` 已经晚了。
        // 一次 String clone 换"投递失败也报得出对象"，值得——这条路只在守护正在收尾时走。
        let name = job.facts.name.clone();
        if self.tx.send(Rr3SuperMsg::Boot(Box::new(job))).is_err() {
            rr3_log(&format!("supervisor 已退出，boot 投递丢弃: {name}"));
        }
    }

    pub fn rr3_restart(&self, plan: Rr3RestartPlan) {
        let name = plan.name.clone();
        if self.tx.send(Rr3SuperMsg::Restart(plan)).is_err() {
            rr3_log(&format!("supervisor 已退出，重启投递丢弃: {name}"));
        }
    }

    pub fn rr3_restart_now(&self, name: String) {
        if self.tx.send(Rr3SuperMsg::RestartNow(name.clone())).is_err() {
            rr3_log(&format!("supervisor 已退出，手动重启投递丢弃: {name}"));
        }
    }
}

/// boot 期的配置错误不吃预算（E-3）：entry 解析后不存在 / 不是文件 / 没有可执行位 →
/// 打一行 `拒绝启动 {name}：entry {绝对路径} 不存在或不可执行`，**不 own、不 spawn、不记账**。
/// 理由：那是确定性配置错误，吃预算会在 1 秒内烧光 5 次上限并把一个可修的笔误升级成
/// "运行时降级"，而 spec §5.4 的原话是"否则注册阶段直接拒"——语义是**拒**，不是**重试到放弃**。
///
/// 为什么返回 `Option` 而不是 `Result<_, String>`：**两种失败点名的对象不同**——
/// manifest 读不动/解析失败时 rrd 连 `name` 都不知道，只能点名"是哪个文件"（E-7 末句）；
/// entry 不合格时点名的是"哪个模块的哪条 entry"。把文案塞进返回值再让 daemon 打，
/// 就等于逼调用方去猜这两种形状，日志出口反而分散。
pub fn rr3_boot_job_parse(manifest_path: &Path) -> Option<Rr3SpawnJob> {
    let text = rr3_job_text(manifest_path)?;
    let facts = rr3_parse_facts(&text, manifest_path)?;
    let entry = rr3_job_entry(manifest_path, &facts)?;
    Some(Rr3SpawnJob {
        manifest_path: manifest_path.to_path_buf(),
        entry,
        facts,
        // `--manifest` 直起路径没有装配单，描述符/执行轴/HAL 后端由 daemon 组装时统一透传
        hal_bindings: String::new(),
        axis_state: String::new(),
        hal_backend: String::new(),
        audio_backend: None,
        servo_backend: None,
        display_backend: None,
        manifest_sha256: rr3_manifest_sha(&text).unwrap_or_default(),
    })
}

/// manifest 内容哈希（S03-2）：解析成 TOML 值、剔除 `manifest.entry`（entry 走
/// 绝对路径独立核对）后规范化序列化再 sha256——忽略注释/排版/键序，只认语义内容，
/// 既容忍真实模块 `rr3_entry_absolutize` 的 TOML 重排，又能抓到字段篡改。
pub(super) fn rr3_manifest_sha(text: &str) -> Option<String> {
    let mut root: toml::Value = toml::from_str(text).ok()?;
    if let Some(table) = root.get_mut("manifest").and_then(|v| v.as_table_mut()) {
        table.remove("entry");
    }
    let canonical = toml::to_string(&root).ok()?;
    Some(crate::contracts::rr3_sha256_hex(canonical.as_bytes()))
}

/// manifest 文本读取：读不动/超上界点名文件并回 None（读取面在 [`rr3_job_read`]）。
fn rr3_job_text(manifest_path: &Path) -> Option<String> {
    match rr3_job_read(manifest_path) {
        Ok(t) => Some(t),
        Err(e) => {
            rr3_log(&format!(
                "拒绝启动：manifest {} {e}",
                manifest_path.display()
            ));
            None
        }
    }
}

/// 带帽读尽：接入 `crate::read` 单一入口（批825）；文案仍是"读取失败/过大/
/// 非 UTF-8"三段（不含文件前缀，由 [`rr3_job_text`] 统一加）。
fn rr3_job_read(manifest_path: &Path) -> Result<String, String> {
    crate::read::rr3_text_read(manifest_path, RR3_JOB_MANIFEST_MAX).map_err(rr3_job_read_err)
}

/// 读失败文案分流：超界/非 UTF-8 自带判据原样上抛；其余加"读取失败:"前缀。
fn rr3_job_read_err(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::InvalidData {
        return e.to_string();
    }
    format!("读取失败: {e}")
}

fn rr3_parse_facts(text: &str, manifest_path: &Path) -> Option<Rr3ManifestFacts> {
    match rr3_manifest_parse(text) {
        Ok(f) => Some(f),
        Err(errs) => {
            rr3_log(&format!(
                "拒绝启动：manifest {} 解析失败: {}",
                manifest_path.display(),
                errs.join("; ")
            ));
            None
        }
    }
}

/// entry 定位 + E-3 两项检查（存在 / 可执行位）：不合格点名模块与 entry。
fn rr3_job_entry(manifest_path: &Path, facts: &Rr3ManifestFacts) -> Option<PathBuf> {
    let entry = rr3_entry_path(manifest_path, facts);
    // E-3 的两项检查。`PermissionsExt::mode()` 在 `std::os::unix::fs` 里，仍是零外部依赖。
    if rr3_entry_runnable(&entry) {
        Some(entry)
    } else {
        rr3_log(&format!(
            "拒绝启动 {}：entry {} 不存在或不可执行",
            facts.name,
            entry.display()
        ));
        None
    }
}

/// E-7：绝对则原样，否则相对 **manifest 所在目录** join（不是 rrd 的 CWD——装机后模块的
/// 相对 entry 是相对它自己的 manifest 写的，跟着 CWD 走就成了一台机器一个目录树）。
/// 父目录取不到（`--manifest` 给的是裸文件名）时按空串 join，即由 rrd 的 CWD 展开——
/// 那是 CLI 原词本身有歧义，而回显出去的永远是最终解析后的那一条路径，不猜。
fn rr3_entry_path(manifest_path: &Path, facts: &Rr3ManifestFacts) -> PathBuf {
    if rr3_manifest_abs(&facts.entry) {
        PathBuf::from(&facts.entry)
    } else {
        manifest_path
            .parent()
            .unwrap_or(Path::new(""))
            .join(&facts.entry)
    }
}

/// E-3：entry 存在、是文件且可执行。
fn rr3_entry_runnable(entry: &Path) -> bool {
    let Ok(md) = std::fs::metadata(entry) else {
        return false;
    };
    md.is_file() && md.permissions().mode() & 0o111 != 0
}

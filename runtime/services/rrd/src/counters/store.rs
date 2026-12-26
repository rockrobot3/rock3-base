// SPDX-License-Identifier: Apache-2.0
//! 运维计数持久化：路径派生/加载解析/原子写；合并写与线程留在父模块。
//!
//! 本文件只放"账本落在哪、怎么读回来、怎么写下去"：路径判定、目录自建、启动加载
//! 与容错、原子写序与落盘锁。节流判定（`Rr3CountersGate`）与执行面（`rrd-ctr-store`
//! 线程的起子/循环/收场）仍在父模块，三态与故障可读面也在那边——它们描述的是
//! "落盘这件事的结果"，不是存储细节。
//!
//! 文件名常量（`COUNTERS_FILE` / `COUNTERS_TMP`）与计数键常量留在父模块：前者被
//! `counters/tests.rs` 经 `use super::*` 直接引用，挪进来就得为测试把私有常量抬成
//! `pub(crate)`——结构性拆分不改可见性。

use super::*;

/// 进程级落盘互斥：心跳闸门（conn）与 SIGTERM flush 线程可并发写同一固定 tmp
/// 名——无互斥时 create/truncate/rename 交错会写出半截 JSON，下次 boot 起空账。
/// 原子写的"单写者"前提由本锁补上（其它写口各用独立 tmp，不受影响）。
#[cfg(unix)]
static RR3_COUNTERS_STORE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `RR3_DATA_DIR` 裁决：未设或空串 → `Ok(None)`（吃平台缺省）；非 UTF-8 点名拒
/// （不得静默回落缺省数据目录，把计数账写进别的分区）。
pub fn rr3_data_env(raw: Option<std::ffi::OsString>) -> Result<Option<String>, String> {
    let Some(os) = raw else {
        return Ok(None);
    };
    let Some(s) = os.to_str() else {
        return Err("环境变量 RR3_DATA_DIR 非 UTF-8（拒绝回落缺省数据目录）".to_string());
    };
    Ok((!s.is_empty()).then(|| s.to_string()))
}

/// 线上入口：读 env（cfg(linux) 缺省 `/data/rr3`），判定结果只有"路径"与"不持久化"两态；
/// env 坏值（非 UTF-8）返回 Err，由启动链点名拒。
pub fn rr3_counters_path() -> Result<Option<PathBuf>, String> {
    let env = rr3_data_env(std::env::var_os("RR3_DATA_DIR"))?;
    #[cfg(target_os = "linux")]
    let default: Option<&str> = Some("/data/rr3");
    #[cfg(not(target_os = "linux"))]
    let default: Option<&str> = None;
    Ok(rr3_path_with(env.as_deref(), default).map(PathBuf::from))
}

/// 路径判定的纯函数核心（env 与平台缺省都显式传入，测试不碰进程 env）。
/// 空串 env 视同未设置（与线上入口 `rr3_counters_path` 的 filter 同一口径）。
pub fn rr3_path_with(env: Option<&str>, linux_default: Option<&str>) -> Option<String> {
    match env.filter(|s| !s.is_empty()) {
        Some(dir) => Some(rr3_ctr_path(dir)),
        // 非 linux（macOS sim 直跑）无 env 即不持久化；linux 缺省吃 rr_data 分区挂载点
        None => linux_default.map(rr3_ctr_path),
    }
}

/// `dir/counters.json`（lossy、owned）。
fn rr3_ctr_path(dir: &str) -> String {
    Path::new(dir)
        .join(COUNTERS_FILE)
        .to_string_lossy()
        .into_owned()
}

/// 计数档父目录就绪（机制）：缺席即建。出厂镜像的 rr_data 分区出厂为空
/// （genimage `empty = true`），`/data/rr3` 无人预建——不建则首启每次落盘
/// ENOENT、boots 恒 1（与发行版轨 `RR3_DATA_DIR` 缺目录同病形，0.0.6 批E' 已修
/// 一侧）。失败交回调用方点名，不 panic 不吞错。
pub fn rr3_ctr_dir_ensure(path: &Path) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("计数档路径无父目录: {}", path.display()))?;
    rr3_ctr_dir_chk(dir)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("建数据目录 {} 失败: {e}", dir.display()))
}

/// 数据目录形制门：已存在须为真目录且非符号链接（不跟链把计数账写进目标目录）。
fn rr3_ctr_dir_chk(dir: &Path) -> Result<(), String> {
    let Ok(md) = std::fs::symlink_metadata(dir) else {
        return Ok(());
    };
    let ft = md.file_type();
    if ft.is_symlink() {
        return Err(format!("数据目录 {} 是符号链接（拒绝跟随）", dir.display()));
    }
    ft.is_dir()
        .then_some(())
        .ok_or_else(|| format!("建数据目录失败：{} 不是目录", dir.display()))
}

/// 启动加载：读全表。文件不存在 = 首启（空表）；坏文件按空表处理并回显原因
/// （计数账丢了不致命，守护必须照常起来——运维账不许挡产品路）。
pub fn rr3_counters_load(path: &Path) -> (BTreeMap<String, u64>, Option<String>) {
    let text = match rr3_counters_text(path) {
        Ok(t) => t,
        Err(reason) => return (BTreeMap::new(), reason),
    };
    rr3_counters_parse(&text)
}

/// 读计数档：不存在 = 首启（无原因），其余读错/超上界带回显原因。
/// 批825：接入 `crate::read` 单一带帽入口（与 manifest/契约同口径），
/// 文件体量不得决定 boot 内存峰值。
fn rr3_counters_text(path: &Path) -> Result<String, Option<String>> {
    match crate::read::rr3_text_read(path, RR3_CTR_FILE_MAX) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(None),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Err(Some(format!("{COUNTERS_FILE} 读失败（{e}），按坏档起空账")))
        }
        Err(e) => Err(Some(format!("读 {COUNTERS_FILE} 失败: {e}"))),
    }
}

/// 解析计数档：非对象/坏 JSON 按空表起账并回显原因；对象里有非 u64 值时
/// **逐键跳过但不静默**（批772）：账少了一个键必须留一行，否则排障只能猜
/// "是不是被清零了"。
fn rr3_counters_parse(text: &str) -> (BTreeMap<String, u64>, Option<String>) {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => rr3_ctr_rows(map),
        other => (
            BTreeMap::new(),
            Some(format!(
                "{COUNTERS_FILE} 不是 JSON 对象，按空表起账（读到 {} 字节）",
                {
                    let _ = other;
                    text.len()
                }
            )),
        ),
    }
}

fn rr3_ctr_rows(map: serde_json::Map<String, Value>) -> (BTreeMap<String, u64>, Option<String>) {
    let mut out = BTreeMap::new();
    let mut skipped = 0u64;
    for (k, v) in map {
        match v.as_u64() {
            Some(n) => {
                out.insert(k, n);
            }
            None => skipped += 1,
        }
    }
    let note = (skipped > 0).then(|| {
        format!("{COUNTERS_FILE} 有 {skipped} 个键不是非负整数，已跳过（其余键照常起账）")
    });
    (out, note)
}

/// boots 自增（批775）：计数档可能被写坏成 `u64::MAX`，启动路径**不许**因自增
/// 在 debug 下 panic、在 release 下回绕（回绕会破坏"boots 只增"的语义）。饱和
/// 语义与运维计数归并同一条：撞顶停住，绝不回卷。
pub fn rr3_ctr_boot_bump(table: &mut BTreeMap<String, u64>) {
    let b = table.entry(RR3_COUNTERS_BOOTS_KEY.to_string()).or_insert(0);
    *b = b.saturating_add(1);
}

/// 原子写序共享件（批N4 件四 I-20 下沉）：实现原样迁 `rr-ipc/src/persist.rs`
/// （凭据面 rock3-modules/rr3-interact 不依赖 daemon crate，共享件须住双方公共最低层）。
/// 本 re-export 保持 axis.rs 既有 `use crate::counters::rr3_atomic_store` 路径
/// 零改动；全仓仍只有这一份实现——任何落盘写路径出现第二条同形序即红（I-20）。
/// `#[cfg(unix)]` 随 rr-ipc persist 模块门同径（批N9 件一 Windows 复跑时补钉：
/// 此前漏门被 rr-bus 红以"依赖失败 skip 不自报"掩盖，承载面契约化后浮出）。
#[cfg(unix)]
pub use rr_ipc::persist::rr3_atomic_store;

/// write-through 落盘：tmp 写全量 → fsync → rename（同目录原子覆盖），序本体见
/// [`rr3_atomic_store`]。调用面（conn/daemon flush 路径）整体 `#[cfg(unix)]`，
/// 本函数随写盘面同门。
#[cfg(unix)]
pub fn rr3_counters_store(path: &Path, table: &BTreeMap<String, u64>) -> Result<(), String> {
    let _one_writer = RR3_COUNTERS_STORE.lock().unwrap_or_else(|p| p.into_inner());
    rr3_ctr_put(path, table)
}

/// 运行时落盘（异步轮与关停 flush 共用）：**先拿落盘锁再取快照**。写者串行，
/// 每个写者落的是"轮到自己时"的当下账——后写者不可能携带比先写者更旧的快照。
/// 旧实现由调用方在锁外取快照：在飞轮拿着旧快照，可在关停 flush 之后覆盖较新
/// 的盘面，盘上计数静默回退（优雅关停"最后写者最新"被破坏）。
#[cfg(unix)]
pub fn rr3_ctr_store_live(
    path: &Path,
    shared: &std::sync::Mutex<crate::registry::RrdRegistry>,
) -> Result<(), String> {
    let _one_writer = RR3_COUNTERS_STORE.lock().unwrap_or_else(|p| p.into_inner());
    let table = crate::rr3_lock(shared).rr3_reg_counters();
    rr3_ctr_put(path, &table)
}

/// 落盘本体（调用方持 [`RR3_COUNTERS_STORE`]）：目录就绪 → 序列化 → 原子写；
/// 错误里的绝对路径折成固定文件名，日志不暴露部署路径（批734：建目录失败
/// 同样折成 `<data-dir>`——此前只有原子写的 tmp/目标路径被折，建目录错误
/// 会把 `RR3_DATA_DIR` 的绝对路径带进 `ctr_store_err` 与日志）。
#[cfg(unix)]
fn rr3_ctr_put(path: &Path, table: &BTreeMap<String, u64>) -> Result<(), String> {
    let dir = path
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    rr3_ctr_dir_ensure(path).map_err(|e| {
        if dir.is_empty() {
            e
        } else {
            e.replace(&dir, "<data-dir>")
        }
    })?;
    let body = json!(table).to_string();
    let tmp = path.with_file_name(COUNTERS_TMP);
    rr3_atomic_store(path, &tmp, body.as_bytes())
        .map_err(|e| e.replace(&tmp.display().to_string(), COUNTERS_TMP))
        .map_err(|e| e.replace(&path.display().to_string(), COUNTERS_FILE))
}

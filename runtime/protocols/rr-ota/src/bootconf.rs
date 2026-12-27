// SPDX-License-Identifier: Apache-2.0
//! 引导配置（extlinux.conf）改写面（0.0.3 批D，方案 Q3 裁定）。
//!
//! 本版本范围 = **判定与文件改写逻辑**，临时文件夹具主机可测、字节级断言：
//! `switch` 改写 `append root=LABEL=rr_X` 行做 rr_a/rr_b 持久切换；`factory`
//! 把该行切到 `rr_factory` 做一次性引导（出厂恢复环境自带回切职责，
//! rr_factory 分区本体永不写入——分区布局与OTA槽位.md 只读约束不破）。
//! 一切落盘走"读 → 改写 → 同目录临时文件 → rename"（rename 同文件系统原子，
//! 断电只得到旧文本或新文本——分区布局与OTA槽位.md 断电安全约束的文件系统面）。
//!
//! 本模块**只**做 extlinux.conf 的判定与改写：U-Boot 环境变量写侧（回滚链四变量）
//! 在 [`crate::bootenv`]，块设备槽位解析与写入在 [`crate::slot`]，不在本模块重复。
//! 真板上的 U-Boot 加载与回滚链行为仍需板上补证；标准语义与板上核对项清单登记在
//! `rock3-docs/docs-closed/design/分区布局与OTA槽位.md` 增补段。

use std::path::Path;

use crate::Rr3Slot;

/// 根定位 token 前缀（extlinux `append` 行与内核 cmdline 同形）
const RR3_ROOT_TOKEN: &str = "root=LABEL=";

/// 一处根定位 token 在文本中的字节区间与标签
struct Rr3RootSpan {
    label: String,
    start: usize,
    end: usize,
}

/// 扫出全部**生效行**中的 `root=LABEL=<label>` token（逐行手扫，不引正则依赖）。
/// `#` 开头（允许前导空白）的注释行跳过——extlinux.conf 头部注释里提到
/// `root=LABEL=rr_a` 属解说文字，不算生效配置。标签 = token 尾部到首个空白；
/// span 只覆盖**标签字节区间**（`root=LABEL=` 前缀保留在原文里，改写时不必重造）。
fn rr3_root_spans(text: &str) -> Vec<Rr3RootSpan> {
    let mut out = Vec::new();
    let mut base = 0usize; // 当前行起始的绝对字节偏移
    for line in text.split_inclusive('\n') {
        rr3_root_line(line, base, &mut out);
        base += line.len();
    }
    out
}

/// 单行处理：注释行跳过，其余扫 token（返回是否跳过）。
fn rr3_root_line(line: &str, base: usize, out: &mut Vec<Rr3RootSpan>) -> bool {
    if line.trim_start().starts_with('#') {
        return true;
    }
    rr3_root_scan(line, base, out);
    false
}

/// 单行内的全部 `root=LABEL` token（词元锚定：token 须以 `root=LABEL=` 起头，
/// 与 cmdline 扫描同口径；标签 = token 尾部）。非词元子串（如 `xroot=LABEL=…`）
/// 不命中——子串扫描会把别的参数误当根定位并改写。
fn rr3_root_scan(line: &str, base: usize, out: &mut Vec<Rr3RootSpan>) {
    let mut at = 0usize;
    for tok in line.split_whitespace() {
        let start = line[at..].find(tok).map_or(at, |p| at + p);
        at = start + tok.len();
        if let Some(label) = tok.strip_prefix(RR3_ROOT_TOKEN) {
            let label_start = base + start + RR3_ROOT_TOKEN.len();
            out.push(Rr3RootSpan {
                label: label.to_string(),
                start: label_start,
                end: base + at,
            });
        }
    }
}

/// 根定位 token 恰好一处、标签在册——否则报形状漂移（配置烂了不许猜）
fn rr3_root_span_unique(text: &str) -> Result<Rr3RootSpan, String> {
    let mut spans = rr3_root_spans(text);
    match spans.len() {
        1 => spans
            .pop()
            .ok_or_else(|| "root token 定位自相矛盾：len==1 但取不到".to_string()),
        0 => Err("引导配置没有 root=LABEL=rr_ token（append 行缺失或形状漂移）".into()),
        n => Err(format!(
            "引导配置有 {n} 处 root=LABEL=rr_ token——形状歧义，拒改写"
        )),
    }
}

/// 恰好一处且标签在册（rr_a / rr_b / rr_factory），返回（当前槽，区间）
fn rr3_root_span_get(text: &str) -> Result<(Rr3Slot, Rr3RootSpan), String> {
    let span = rr3_root_span_unique(text)?;
    let slot = Rr3Slot::rr3_slot_from_label(&span.label).ok_or_else(|| {
        format!(
            "引导配置 root=LABEL={} 不在 rr-ota 在册标签（rr_a/rr_b/rr_factory）——形状漂移，拒改写",
            span.label
        )
    })?;
    Ok((slot, span))
}

/// 改写核心：把唯一生效的 root=LABEL 标签换成 target 的标签，其余字节一字不动
/// （含注释——工具不碰解说文字）
fn rr3_bootconf_rewrite(text: &str, target: Rr3Slot) -> Result<(String, Rr3Slot), String> {
    let (current, span) = rr3_root_span_get(text)?;
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..span.start]);
    out.push_str(target.rr3_slot_label());
    out.push_str(&text[span.end..]);
    Ok((out, current))
}

/// 当前槽判定：引导配置里唯一的 root=LABEL=rr_ token 反查槽位
pub fn rr3_bootconf_slot(text: &str) -> Result<Rr3Slot, String> {
    rr3_root_span_get(text).map(|(slot, _)| slot)
}

/// 持久切换：目标只收 rr_a/rr_b。同槽幂等拒（改写请求必须移动到对侧，
/// 不提供"原地重写"这个无意义的副作用）；rr_factory 不走本入口——
/// 恢复出厂是一次性引导语义，走 [`rr3_bootconf_factory`]。
pub fn rr3_bootconf_switch(text: &str, target: Rr3Slot) -> Result<String, String> {
    rr3_switch_chk(target)?;
    let (out, current) = rr3_bootconf_rewrite(text, target)?;
    rr3_switch_same(current, target)?;
    Ok(out)
}

/// 同槽幂等拒：改写请求必须移动到对侧（不提供"原地重写"这个无意义的副作用）。
fn rr3_switch_same(current: Rr3Slot, target: Rr3Slot) -> Result<(), String> {
    if current != target {
        return Ok(());
    }
    Err(format!(
        "已在该槽（root=LABEL={}）——同槽幂等拒，不重写引导配置",
        target.rr3_slot_label()
    ))
}

/// switch 入口的槽位门：rr_factory 不走本入口。
fn rr3_switch_chk(target: Rr3Slot) -> Result<(), String> {
    if target != Rr3Slot::Factory {
        return Ok(());
    }
    Err(
        "switch 不接受 rr_factory——恢复出厂走 factory 子命令（一次性引导，rr_factory 分区本体不写）"
            .into(),
    )
}

/// 一次性出厂引导：把根定位切到 rr_factory。**只改引导配置**，rr_factory
/// 分区本体任何代码路径不得写入（分区布局与OTA槽位.md 只读约束）。
/// "一次性"的兜底链（恢复流程回切 / U-Boot bootcount-altbootcmd）见
/// 分区布局与OTA槽位.md 增补段——属板上核对项，本版本不 claim。
pub fn rr3_bootconf_factory(text: &str) -> Result<String, String> {
    let (out, current) = rr3_bootconf_rewrite(text, Rr3Slot::Factory)?;
    if current == Rr3Slot::Factory {
        return Err("引导配置已是 rr_factory——同槽幂等拒".into());
    }
    Ok(out)
}

/// 唯一临时名：引导配置的写入方可来自多个进程（运维 CLI 与面板 OTA 并发），
/// 固定名会让两个写共用同一中间态——后建者截断前者，前者的 rename 会把后者的
/// 半截文本提成正式引导配置（设备起不来）。pid + 进程内自增保证互不干扰，
/// 跨进程不共享任何状态。崩溃残留（唯一名）不自动清扫：每次最多 1KB，人工可见；
/// 清扫需判定"另一进程是否仍活跃"，属跨进程锁面，收益不足。
fn rr3_bootconf_tmp(path: &Path) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("extlinux.conf");
    dir.join(format!(".{name}.rr3-ota-tmp.{}.{n}", std::process::id()))
}

/// 原子落盘（委托 [`rr_ipc::persist::rr3_store_perm`] 单点：tmp 独占建 → 写全量 →
/// 文件 fsync → rename → 父目录 fsync）。引导配置与其它落盘面同一原子序，不再
/// 自持一份"读改写"实现。注：vfat（boot 分区）rename 原子性弱于 unix 文件系统的
/// 残余风险仍列 分区布局与OTA槽位.md 板上核对项。
///
/// 写后回读（批726）：rename+fsync 只证明目录项换代，vfat 的部分落盘/缓存丢失
/// 仍可能让"已切换"变假绿（与 `rr3_env_verify` 同一理由，批701 先例）。逐字节
/// 比对并把首个差异偏移点名，不一致不报成功。
pub fn rr3_bootconf_store(path: &Path, text: &str) -> Result<(), String> {
    rr_ipc::persist::rr3_store_perm(path, &rr3_bootconf_tmp(path), text.as_bytes(), 0o644)?;
    rr3_bootconf_verify(path, text.as_bytes())
}

/// 回读核对：整文件读回与期望逐字节比对；首个差异偏移进错误串。
fn rr3_bootconf_verify(path: &Path, want: &[u8]) -> Result<(), String> {
    // 批824：回读只需 `want.len()+1` 字节——多读 1 字节即足以判"比期望长"，
    // 读取量由期望文本决定，不由盘上文件体量决定。
    // S49-434：回读走形制门（O_NOFOLLOW|O_NONBLOCK + 同 fd fstat 普通文件）——
    // rename 与回读之间被换链会读穿目标冒充落盘结果，被换成 FIFO 则 open 挂死。
    use std::io::Read;
    let mut got = Vec::new();
    let f = rr_ipc::read::rr3_open_regular(path)
        .map_err(|e| format!("回读 {} 失败: {e}", path.display()))?;
    f.take(want.len() as u64 + 1)
        .read_to_end(&mut got)
        .map_err(|e| format!("回读 {} 失败: {e}", path.display()))?;
    if got == want {
        return Ok(());
    }
    let off = got
        .iter()
        .zip(want.iter())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| got.len().min(want.len()));
    Err(format!(
        "回读不一致：{} 在 +{off}B 处与期望文本不符——引导配置未按预期落盘，不报成功",
        path.display()
    ))
}

/// 从内核 cmdline 文本解析运行槽（板上"当前槽"的权威来源——extlinux.conf
/// 只写进引导配置，真正生效的是启动时的 cmdline）。只认 `root=LABEL=rr_`
/// token 形态；root=/dev/mmcblk… 裸设备形态不覆盖，如实报"板上核对项"。
pub fn rr3_cmdline_slot(text: &str) -> Result<Rr3Slot, String> {
    let found = rr3_cmdline_scan(text)?;
    found.ok_or_else(|| {
        "cmdline 无 root=LABEL=rr_ token（root=/dev/… 裸设备形态不覆盖）——板上核对项".into()
    })
}

/// 扫描全部 token 收集 root=LABEL 槽位：标签不在册点名回错，多处即形状歧义。
fn rr3_cmdline_scan(text: &str) -> Result<Option<Rr3Slot>, String> {
    let mut found: Option<Rr3Slot> = None;
    for tok in text.split_whitespace() {
        let Some(rest) = tok.strip_prefix(RR3_ROOT_TOKEN) else {
            continue;
        };
        let slot = rr3_cmdline_of(rest)?;
        if found.is_some() {
            return Err("cmdline 有多处 root=LABEL=rr_ token——形状歧义，拒判定".into());
        }
        found = Some(slot);
    }
    Ok(found)
}

/// 单个标签反查槽位：不在册即点名回错。
fn rr3_cmdline_of(rest: &str) -> Result<Rr3Slot, String> {
    Rr3Slot::rr3_slot_from_label(rest)
        .ok_or_else(|| format!("cmdline root=LABEL={rest} 不在在册标签——形状漂移，拒判定"))
}

#[cfg(test)]
mod tests;

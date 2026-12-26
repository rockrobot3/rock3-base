// SPDX-License-Identifier: Apache-2.0
//! 装配清单扫描（五件套④）：形状校验 + ops 注入缺点路径游走，坏件点名不 fatal。

use std::path::Path;

use rr_registry::Rr3AssembleFacts;

use crate::read::{rr3_text_read, RR3_TEXT_FILE_MAX};

/// 扫描单个模块目录的装配清单（G4/ADR-0019 修订 1 ③）：`atoms/<件>/` 必有
/// assemble.toml（五件套④），形状校验走 rr-registry 共用真值；ops 非空时对模块
/// config.toml 做注入缺点路径游走。无 atoms/ 目录的模块（夹具树/两件式形态）返回空。
/// 门 c（⑨-c）起同时返回解析成功的 facts（(件名, facts) 升序）供校验⑨ 消费——
/// 形状错误照旧走错误串（该件 Degraded），坏形件的 demands 不进预算加总（可见面 =
/// assemble_broken 点名，不 claim 全覆盖）。
pub(crate) fn rr3_assemble_scan(
    module_dir: &Path,
) -> (Vec<(String, Rr3AssembleFacts)>, Vec<String>) {
    let atoms_dir = module_dir.join("atoms");
    let mut facts_out: Vec<(String, Rr3AssembleFacts)> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for atom in rr3_atom_names(&atoms_dir, &mut out) {
        if let Some(one) = rr3_atom_scan(module_dir, &atoms_dir, &atom, &mut out) {
            facts_out.push(one);
        }
    }
    (facts_out, out)
}

/// 件目录名集（升序）：无 atoms/ 目录（NotFound）回空且安静（夹具树/两件式形态）；
/// 目录不可读或条目读错点名进 out（不冒称"无件"）。坏条目按 `file_name` 非 UTF-8
/// 跳过——目录名不是判据面，缺件由扫描逐件点名。
fn rr3_atom_names(atoms_dir: &Path, out: &mut Vec<String>) -> Vec<String> {
    let rd = std::fs::read_dir(atoms_dir);
    let Ok(rd) = rd else {
        let err = rd.err();
        let why = err.as_ref().map(|e| e.to_string()).unwrap_or_default();
        let missing = err.is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        (!missing).then(|| {
            out.push(format!(
                "读装配件目录 {} 失败（无法枚举 atoms）: {why}",
                atoms_dir.display()
            ))
        });
        return Vec::new();
    };
    let entries = rd.collect::<Result<Vec<_>, _>>();
    let Ok(entries) = entries else {
        let why = entries.err().map(|e| e.to_string()).unwrap_or_default();
        out.push(format!(
            "读装配件目录 {} 条目失败（无法枚举 atoms）: {why}",
            atoms_dir.display()
        ));
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

/// 单件装配清单扫描（五件套④）：缺件/坏形只点名不回，可进预算加总的件原样返回。
fn rr3_atom_scan(
    module_dir: &Path,
    atoms_dir: &Path,
    atom: &str,
    out: &mut Vec<String>,
) -> Option<(String, Rr3AssembleFacts)> {
    let path = atoms_dir.join(atom).join("assemble.toml");
    // 批819：扫描面读清单带上界；缺件与坏档分开点名（坏档不许被说成缺件）。
    let text = match rr3_text_read(&path, RR3_TEXT_FILE_MAX) {
        Ok(t) => t,
        Err(e) => {
            out.push(rr3_atom_unread(atom, &path, &e));
            return None;
        }
    };
    let Ok(facts) =
        rr_registry::rr3_assemble_parse(&text).map_err(|errs| rr3_atom_bad(atom, errs, out))
    else {
        return None;
    };
    if !facts.ops.is_empty() {
        rr3_atom_inject(module_dir, atom, &facts, out);
    }
    Some((atom.to_string(), facts))
}

/// 清单读取失败分流：缺件沿用五件套④文案；超界/非 UTF-8/其余读错点名
/// 路径与拒因（坏档是"不可读"，不是"缺件"）。
fn rr3_atom_unread(atom: &str, path: &Path, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        return format!("件 {atom} 缺 assemble.toml（五件套④，装配段点名）");
    }
    format!("件 {atom} 装配清单不可读（{}）: {e}", path.display())
}

/// 装配清单坏形逐条点名（Err 仅作信号，故返回 ()）。
fn rr3_atom_bad(atom: &str, errs: Vec<String>, out: &mut Vec<String>) {
    for e in errs {
        out.push(format!("件 {atom} 装配清单坏形: {e}"));
    }
}

/// ops 注入缺点路径游走：声明的参数槽必须能从模块 config.toml 按点路径取到。
fn rr3_atom_inject(module_dir: &Path, atom: &str, facts: &Rr3AssembleFacts, out: &mut Vec<String>) {
    // 批819：config 重读带帽；缺档与坏档分开点名。
    match rr3_text_read(&module_dir.join("config.toml"), RR3_TEXT_FILE_MAX) {
        Ok(cfg) => rr3_atom_gaps(atom, facts, &cfg, out),
        Err(e) => out.push(rr3_cfg_unread(atom, &e)),
    }
}

/// 配置读取失败分流：缺档沿用"读不到"，坏档点名"不可用"与拒因。
fn rr3_cfg_unread(atom: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        return format!("件 {atom} 参数槽来源不可证：config.toml 读不到 ({e})");
    }
    format!("件 {atom} 参数槽来源不可证：config.toml 不可用（{e}）")
}

/// 注入缺点路径游走（config 可读的那一半）：逐条缺点路径点名。
fn rr3_atom_gaps(atom: &str, facts: &Rr3AssembleFacts, cfg: &str, out: &mut Vec<String>) {
    for gap in rr_registry::rr3_injection_gaps(facts, cfg) {
        out.push(format!("件 {atom} {gap}"));
    }
}

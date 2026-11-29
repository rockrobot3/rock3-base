// SPDX-License-Identifier: Apache-2.0
//! 装配清单扫描（五件套④）：形状校验 + ops 注入缺点路径游走，坏件点名不 fatal。

use std::path::Path;

use rr_registry::Rr3AssembleFacts;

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
    let Ok(entries) = std::fs::read_dir(&atoms_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    let mut facts_out: Vec<(String, Rr3AssembleFacts)> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for atom in names {
        if let Some(one) = rr3_atom_scan(module_dir, &atoms_dir, &atom, &mut out) {
            facts_out.push(one);
        }
    }
    (facts_out, out)
}

/// 单件装配清单扫描（五件套④）：缺件/坏形只点名不回，可进预算加总的件原样返回。
fn rr3_atom_scan(
    module_dir: &Path,
    atoms_dir: &Path,
    atom: &str,
    out: &mut Vec<String>,
) -> Option<(String, Rr3AssembleFacts)> {
    let path = atoms_dir.join(atom).join("assemble.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        out.push(format!("件 {atom} 缺 assemble.toml（五件套④，装配段点名）"));
        return None;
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

/// 装配清单坏形逐条点名（Err 仅作信号，故返回 ()）。
fn rr3_atom_bad(atom: &str, errs: Vec<String>, out: &mut Vec<String>) {
    for e in errs {
        out.push(format!("件 {atom} 装配清单坏形: {e}"));
    }
}

/// ops 注入缺点路径游走：声明的参数槽必须能从模块 config.toml 按点路径取到。
fn rr3_atom_inject(module_dir: &Path, atom: &str, facts: &Rr3AssembleFacts, out: &mut Vec<String>) {
    match std::fs::read_to_string(module_dir.join("config.toml")) {
        Ok(cfg) => rr3_atom_gaps(atom, facts, &cfg, out),
        Err(e) => out.push(format!(
            "件 {atom} 参数槽来源不可证：config.toml 读不到 ({e})"
        )),
    }
}

/// 注入缺点路径游走（config 可读的那一半）：逐条缺点路径点名。
fn rr3_atom_gaps(atom: &str, facts: &Rr3AssembleFacts, cfg: &str, out: &mut Vec<String>) {
    for gap in rr_registry::rr3_injection_gaps(facts, cfg) {
        out.push(format!("件 {atom} {gap}"));
    }
}

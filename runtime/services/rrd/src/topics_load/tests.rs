// SPDX-License-Identifier: Apache-2.0
//! topics_load 的单测（自同名单测模块原样抽出，判据不变）。

use super::*;
use std::io::Write;

fn contract() -> std::path::PathBuf {
    Path::new(RR3_CONTRACT_TOPICS_PATH).to_path_buf()
}

/// 真·夹具叠加层（随仓库提交的那份）：rrd 的上一级即 rock3-base/runtime/tests/fixtures
fn fixture_overlay() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sim-topics.toml")
}

fn tmp_named(tag: &str, text: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("rr3-topics-{}-{tag}.toml", std::process::id()));
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(text.as_bytes()).unwrap();
    p
}

/// 把一个绝对路径改写成"从 cwd 出发"的相对路径（纯分量运算，不碰文件系统）。
/// 只服务"相对路径也能绝对化"那条实证：不把测试建立在"cargo 把测试 CWD 定在包根"这个实现细节上。
fn relativize(abs: &Path, cwd: &Path) -> Option<PathBuf> {
    let a: Vec<_> = abs.components().collect();
    let c: Vec<_> = cwd.components().collect();
    let mut common = 0;
    while common < a.len() && common < c.len() && a[common] == c[common] {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..c.len() {
        out.push("..");
    }
    for comp in &a[common..] {
        out.push(comp.as_os_str());
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

mod contract;
mod merge;
mod set;

// SPDX-License-Identifier: Apache-2.0
//! 夹具读取与临时根布置：manifest / failopen / shape 三处共用的唯一一份。

use std::path::{Path, PathBuf};

use super::repo_root;

/// 仓内合法 manifest 夹具原文（各用例在其上做定点改写）
pub(super) fn fixture_text() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rr3-sense.toml"),
    )
    .unwrap()
}

/// 把改写后的 fixture 放进带契约副本的临时根，返回 manifest 路径
pub(super) fn staged(tag: &str, text: String) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rr3-mf-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("rock3-modules/rr3-sense")).unwrap();
    std::fs::create_dir_all(dir.join("rock3-contracts/messaging")).unwrap();
    std::fs::copy(
        repo_root().join("rock3-contracts/messaging/topics.toml"),
        dir.join("rock3-contracts/messaging/topics.toml"),
    )
    .unwrap();
    let m = dir.join("rock3-modules/rr3-sense/module.toml");
    std::fs::write(&m, text).unwrap();
    m
}

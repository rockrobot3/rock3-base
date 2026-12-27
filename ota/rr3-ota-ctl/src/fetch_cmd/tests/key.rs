// SPDX-License-Identifier: Apache-2.0
//! 公钥符号链接信任面单测（S49-437）：`--pub` 为符号链接时信任门按解析真身过门，
//! 验签读须走同一解析路径——此前信任门放行、读面 O_NOFOLLOW 拒，同一路径两套口径。

use super::*;

#[test]
fn pub_symlink_resolved() {
    let fx = rr3_fixture("sympub", "0.0.9", false);
    let link = fx.dir.join("active.pub");
    std::os::unix::fs::symlink(&fx.pub_path, &link).unwrap();
    let srv = Rr3Srv::rr3_new(fx.files.clone());
    let out = fx.dir.join("out");
    let args = v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &link.to_string_lossy(),
        "--out-dir",
        &out.to_string_lossy(),
    ]);
    let msg = rr3_cmd_fetch(&args).expect("符号链接公钥应经解析后验签通过");
    assert!(msg.contains("下载并验签通过"), "{msg}");
    let a = rr3_online_args(&v(&[
        "--url",
        &srv.url,
        "--platform",
        "rk3566",
        "--board",
        "radxa-zero3",
        "--version",
        "0.0.9",
        "--pub",
        &link.to_string_lossy(),
    ]))
    .expect("参数面");
    let real = std::fs::canonicalize(&fx.pub_path).unwrap();
    assert_eq!(a.pubkey, Some(real), "解析后真身须回填进验签入参");
}

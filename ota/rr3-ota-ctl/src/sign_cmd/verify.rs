// SPDX-License-Identifier: Apache-2.0
//! 验签判据族（自 `sign_cmd.rs` 抽出，判据不变）：公钥/镜像路径解析、验签策略
//! 视图、verify 与 install 共用的唯一验签链（ADR-0026 裁定 3），以及验签后的
//! 制品视图。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rr_ota::sign;

use crate::args::rr3_fail;

use super::io::{rr3_read_bytes, rr3_read_trimmed};
use super::Rr3VerifyArgs;

/// 公钥路径：显式文件优先，否则按 manifest 的 key_id 在目录中查 `<key_id>.pub`。
fn rr3_pub_path(a: &Rr3VerifyArgs, m: &sign::Rr3OtaManifest<'_>) -> PathBuf {
    a.pubkey.clone().unwrap_or_else(|| {
        a.pub_dir
            .as_ref()
            .map(|d| d.join(format!("{}.pub", sign::rr3_hex_encode(&m.key_id))))
            .unwrap_or_default()
    })
}

/// 验签策略视图（verify / install 共用）。
fn rr3_expect(a: &Rr3VerifyArgs) -> sign::Rr3OtaExpect<'_> {
    sign::Rr3OtaExpect {
        platform: a.platform.as_deref(),
        board: a.board.as_deref(),
        current_version: a.current.as_deref(),
        allow_downgrade: a.allow_downgrade,
    }
}

/// 镜像路径：显式 `--image` 优先，否则按 manifest 同目录解析。
fn rr3_image_path(a: &Rr3VerifyArgs, m: &sign::Rr3OtaManifest<'_>) -> PathBuf {
    a.image.clone().unwrap_or_else(|| {
        a.manifest
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(m.image)
    })
}

/// 验签后的制品视图（所有权字段；manifest 原文留作 install 的复核输入）。
pub(crate) struct Rr3Checked {
    pub(crate) image: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) kind: String,
    pub(crate) platform: String,
    pub(crate) board: String,
    pub(crate) version: String,
    pub(crate) key_id: [u8; 8],
    pub(crate) manifest: Vec<u8>,
}

/// 严格验签与目标/降级校验（verify / install 共用链中段）。
fn rr3_verify_expect<'a>(
    a: &Rr3VerifyArgs,
    bytes: &'a [u8],
    sig: &str,
    pub_hex: &str,
) -> Result<sign::Rr3OtaManifest<'a>, (String, ExitCode)> {
    let m = sign::rr3_verify_signed(bytes, sig, pub_hex)
        .map_err(|e| rr3_fail(format!("验签失败：{e}")))?;
    sign::rr3_manifest_expect(&m, &rr3_expect(a))
        .map_err(|e| rr3_fail(format!("目标/降级校验拒绝：{e}")))?;
    Ok(m)
}

/// verify / install 共用的唯一验签链：解析 → 取公钥 → 严格验签 → 目标/降级 →
/// 镜像摘要。两处子命令都必须走这里，禁止各自再写一份顺序（ADR-0026 裁定 3）。
pub(crate) fn rr3_check_pkg(a: &Rr3VerifyArgs) -> Result<Rr3Checked, (String, ExitCode)> {
    let bytes = rr3_read_bytes(&a.manifest, "manifest")?;
    let sig = rr3_read_trimmed(&a.sig, "签名")?;
    let pre =
        sign::rr3_manifest_parse(&bytes).map_err(|e| rr3_fail(format!("manifest 非法：{e}")))?;
    let pub_path = rr3_pub_path(a, &pre);
    let pub_hex = rr3_read_trimmed(&pub_path, "公钥")?;
    let m = rr3_verify_expect(a, &bytes, &sig, &pub_hex)?;
    let image = rr3_image_path(a, &m);
    sign::rr3_image_check(&image, &m).map_err(|e| rr3_fail(format!("镜像校验失败：{e}")))?;
    Ok(Rr3Checked {
        image,
        bytes: m.bytes,
        kind: m.kind.to_string(),
        platform: m.platform.to_string(),
        board: m.board.to_string(),
        version: m.version.to_string(),
        key_id: m.key_id,
        manifest: bytes,
    })
}

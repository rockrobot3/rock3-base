// SPDX-License-Identifier: Apache-2.0
//! Ed25519 签名/验签与目标期望门（platform/board 身份、版本降级策略）。

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use super::hex::{rr3_hex_decode, rr3_hex_encode};
use super::manifest::rr3_manifest_parse;
use super::version::{rr3_version_parse, Rr3Version};
use super::{Rr3OtaExpect, Rr3OtaManifest};

/// 公钥的 key_id：SHA-256 前 8 字节。
pub fn rr3_key_id(pubkey: &[u8; 32]) -> [u8; 8] {
    let d = Sha256::digest(pubkey);
    let mut id = [0u8; 8];
    id.copy_from_slice(&d[..8]);
    id
}

/// 从 32 字节种子派生 Ed25519 公钥。
pub fn rr3_pubkey(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// 对 manifest 原始字节签名。
pub fn rr3_sign(manifest: &[u8], seed: &[u8; 32]) -> [u8; 64] {
    SigningKey::from_bytes(seed).sign(manifest).to_bytes()
}

/// 对原始字节做分离式 Ed25519 验签并核对期望 key_id。
pub fn rr3_verify_raw(
    data: &[u8],
    sig_hex: &str,
    pubkey_hex: &str,
    want_key: [u8; 8],
) -> Result<(), String> {
    let sig: [u8; 64] = rr3_hex_decode(sig_hex, "signature")?;
    let pubkey: [u8; 32] = rr3_hex_decode(pubkey_hex, "pubkey")?;
    if rr3_key_id(&pubkey) != want_key {
        return Err(format!(
            "key_id 不匹配（声明={}，公钥派生={}）",
            rr3_hex_encode(&want_key),
            rr3_hex_encode(&rr3_key_id(&pubkey))
        ));
    }
    let vk =
        VerifyingKey::from_bytes(&pubkey).map_err(|e| format!("公钥不是合法 Ed25519 点: {e}"))?;
    let sig = Signature::from_bytes(&sig);
    vk.verify_strict(data, &sig)
        .map_err(|e| format!("Ed25519 验签失败: {e}"))
}

/// 验签：先严格解析 manifest，再核对 key_id，最后做 Ed25519 严格验签。
pub fn rr3_verify_signed<'a>(
    manifest: &'a [u8],
    sig_hex: &str,
    pubkey_hex: &str,
) -> Result<Rr3OtaManifest<'a>, String> {
    let m = rr3_manifest_parse(manifest)?;
    rr3_verify_raw(manifest, sig_hex, pubkey_hex, m.key_id)?;
    Ok(m)
}

/// 目标兼容与降级策略。
pub fn rr3_manifest_expect(m: &Rr3OtaManifest<'_>, e: &Rr3OtaExpect<'_>) -> Result<(), String> {
    rr3_expect_identity("platform", m.platform, e.platform)?;
    rr3_expect_identity("board", m.board, e.board)?;
    rr3_expect_version(m, e)?;
    Ok(())
}

/// 身份字段期望：缺席不校验，在场必须相等（文案按字段名逐字对位）。
fn rr3_expect_identity(field: &str, got: &str, want: Option<&str>) -> Result<(), String> {
    if let Some(w) = want {
        if w != got {
            return Err(format!("{field} 不匹配（制品={got}，期望={w}）"));
        }
    }
    Ok(())
}

/// 降级门：在当前版本可解析且未显式允许降级时拒绝 `new <= cur`。
fn rr3_expect_version(m: &Rr3OtaManifest<'_>, e: &Rr3OtaExpect<'_>) -> Result<(), String> {
    let Some(raw) = e.current_version else {
        return Ok(());
    };
    let cur = rr3_version_parse(raw)?;
    let new = rr3_version_parse(m.version)?;
    if new <= cur && !e.allow_downgrade {
        return Err(format!(
            "拒绝降级（制品 {} ≤ 当前 {}；如确需降级须显式 --allow-downgrade）",
            m.version,
            cur_text(cur)
        ));
    }
    Ok(())
}

fn cur_text(v: Rr3Version) -> String {
    format!("{}.{}.{}", v.major, v.minor, v.patch)
}

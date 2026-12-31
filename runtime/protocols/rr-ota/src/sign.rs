// SPDX-License-Identifier: Apache-2.0
//! OTA 制品签名与验签（ADR-0026）。
//!
//! 本模块只做三件事：严格解析/渲染行式 manifest、Ed25519 签名/验签、
//! 镜像摘要核对。文件读写边界在 `rr3-ota-ctl`，这里保持纯逻辑可对拍。
//!
//! manifest 是**签名对象本身**：签名覆盖 manifest 原始字节，image 由
//! `bytes`/`sha256` 两个字段约束。字段顺序固定、ASCII、LF 结尾；任何缺字段、
//! 重复、未知、CRLF、非 ASCII、超长都 fail-closed 拒。
//!
//! 职责分文件：[`manifest`]（解析/渲染/词法）、[`crypto`]（Ed25519 与期望门）、
//! [`image`]（摘要核对）、[`hex`]（十六进制编解码）；本文件只留常量、公开类型
//! 与再导出——调用方路径 `sign::rr3_*` 不变。

mod crypto;
mod hex;
mod image;
mod manifest;
mod version;

pub use crypto::{
    rr3_key_id, rr3_manifest_expect, rr3_pubkey, rr3_sign, rr3_verify_raw, rr3_verify_signed,
};
pub use hex::{
    rr3_digest_parse, rr3_hex_encode, rr3_keyid_parse, rr3_pubkey_parse, rr3_seed_parse,
    rr3_signature_parse,
};
pub use image::{rr3_image_check, rr3_image_digest};
pub(crate) use manifest::{rr3_lf_body, rr3_u64_parse};
pub use manifest::{rr3_manifest_parse, rr3_manifest_render, rr3_token_check};
pub use version::{rr3_version_cmp, rr3_version_parse, Rr3Version};

/// manifest 首行（schema 1）。
pub const RR3_OTA_MANIFEST_HEADER: &str = "rr3-ota-manifest 1";

/// manifest 最大字节数：九个短字段的最坏长度远小于此值。
pub const RR3_OTA_MANIFEST_MAX: usize = 4096;

/// 本版只认整镜像 rootfs。
pub const RR3_OTA_KIND_ROOTFS: &str = "rootfs";

/// 严格解析后的 manifest 视图（字段借用源文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rr3OtaManifest<'a> {
    pub kind: &'a str,
    pub platform: &'a str,
    pub board: &'a str,
    pub version: &'a str,
    pub image: &'a str,
    pub bytes: u64,
    pub sha256: [u8; 32],
    pub key_id: [u8; 8],
}

/// 验签时的期望目标与降级策略。
#[derive(Debug, Clone, Copy, Default)]
pub struct Rr3OtaExpect<'a> {
    pub platform: Option<&'a str>,
    pub board: Option<&'a str>,
    pub current_version: Option<&'a str>,
    pub allow_downgrade: bool,
}

#[cfg(test)]
mod tests;

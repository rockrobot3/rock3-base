// SPDX-License-Identifier: Apache-2.0
//! esp-idf 工程的 build 脚本公用机制（单点）。
//!
//! 背景：esp-idf-sys 的 build 脚本经 `cargo:rustc-link-arg` 发射的
//! `--ldproxy-linker` 与 sysroot 参数只作用于它自己包内的 bins/examples；
//! 它没有 bin，发射全部被丢弃。根 crate 必须经 `links = "esp_idf"` 元数据
//! （DEP_ESP_IDF_EMBUILD_LINK_ARGS）自行取回并转发，否则 ldproxy 因收不到
//! `--ldproxy-linker <gcc>` 而 panic（官方 esp-idf-template 同款做法）。
//!
//! 此前该逻辑在五个 esp-idf 工程里逐字复制（rr3-act / rr3-sense /
//! esp32-periph-base / espidf-sentinel / espidf-std-hello），任一份漏改就是
//! "单平台构建炸、其余全绿"的隐性洞。本 crate 把**机制**收成一处，各工程只
//! 保留自己的**策略**（是否需要额外注入，如控制台波特率）。

/// 在 esp-idf 目标上取回并转发 esp-idf-sys 的链接参数。
///
/// 宿主构建（TARGET 不含 `espidf`）直接返回：此时没有 esp-idf-sys 依赖，
/// 也没有 DEP_ESP_IDF_* 元数据可读。失败即点名并终止构建（与旧 build.rs 的
/// `?` / `exit(1)` 同语义：链接参数缺失时 ldproxy 必 panic，早失败可归因）。
pub fn rr3_espidf_link() {
    let espidf = std::env::var("TARGET")
        .map(|t| t.contains("espidf"))
        .unwrap_or(false);
    if !espidf {
        return;
    }
    if let Err(e) = embuild::build::LinkArgs::output_propagated("ESP_IDF") {
        eprintln!("ESP_IDF 链接参数接力失败: {e:?}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 宿主目标必须静默返回：没有 esp-idf-sys 依赖与 DEP_ESP_IDF_* 元数据，
    /// 构建脚本不得因此失败（宿主编译五个 esp-idf 工程的前提）。
    #[test]
    fn host_target_is_noop() {
        rr3_espidf_link();
    }
}

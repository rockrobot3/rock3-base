// SPDX-License-Identifier: Apache-2.0
//! sim-peer —— 基座测试夹具二进制（spec §6 / R5）。
//!
//! 它是**第二个真进程**：走 rrd 的线上入口完成注册→心跳→发布→退场，用来证明协议层不是
//! "测试自己跟自己说话"。不进 `rock3-modules/`、不进 `rock3-contracts/messaging/topics.toml`。
//!
//! 为什么是 `rrd` 包里的一个 `[[bin]]` 而不是独立 workspace 成员：测试要用
//! `env!("CARGO_BIN_EXE_sim_peer")` 拿到它的绝对路径（manifest 的 entry 门禁要绝对路径，
//! 而构建产物路径随机器变），cargo 只为同一个包的 bin 设置那个变量。
//! 平台无关的部分放在 `rrd` 的 lib 里（`rrd::manifest`），bin 才能直接复用。

fn main() {
    #[cfg(unix)]
    if let Err(e) = peer::rr3_peer_main() {
        println!("sim-peer: 失败: {e}");
        std::process::exit(1);
    }
    #[cfg(not(unix))]
    {
        println!("sim-peer: 本平台不支持 UDS（需 Unix）");
        std::process::exit(2);
    }
}

/// 整个夹具只在 Unix 有意义（要连 UDS）。非 Unix 下这块不参与编译，
/// 所以 Windows 的 `cargo check --all-targets` 绿只证明 cfg 边界没破，不证明它能跑。
#[cfg(unix)]
mod peer;

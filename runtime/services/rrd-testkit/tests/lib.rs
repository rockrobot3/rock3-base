// SPDX-License-Identifier: Apache-2.0
//! 集成测试助手：起**真 rrd 子进程** + 裸 UDS 客户端，断言线级行为。
//!
//! 它还管第二个真进程：`SimPeer`（跑 `rrd` 包的 `sim_peer` 二进制）与 `rr3_fixture_manifest`
//! （读 `rock3-base/runtime/tests/fixtures/<dir>/module.toml`，把 entry 占位符换成构建产物的绝对
//! 路径后落到 pid 唯一的 /tmp，返回 `SimManifest` 守卫）。逐行收集与等待抽成
//! `rr3_spawn_line_reader` / `rr3_wait_line`，rrd 与 sim-peer 共用一份口径。
//! 只在 Unix 编译（crate 根 `#![cfg(unix)]`，批1005 起）；原 `mod support` 形态靠
//! 每个测试文件顶层 `#![cfg(unix)]` 间接实现——独立 crate 后门移到本行，Windows
//! 侧整体不参与编译，故 `cargo check --all-targets` 在 Windows 上是绿的——那不是
//! 证据，是盲区。
//! 顺序约定（F1 之后是真的与顺序无关）：应答由 conn 线程写、广播由该连接的 writer 线程写，
//! 同一 socket 上只保证整帧原子，不保证相对顺序（入队次序 ≠ 上线次序，见 `rrd/src/conn.rs`）。
//! 故夹具按连接维护一条 `VecDeque<Rr3Frame>` 待处理队列：`rr3_read_where` 把谓词不成立的帧
//! 存回队列而非从 socket 丢掉，"先按类型读应答、再按字段读 state"因此与到达次序无关。读不到
//! 帧时给的是"没等到 X；队列里已积压 N 帧"的诊断，不是一句裸 io panic。
//! 没有"读第 N 帧"的助手——想这么写说明测试在赌时序。
//!
//! 注册窗口约定：测试端不喂狗，服务端注册后的读静默上界 = 2 × watchdog
//! （`conn/read.rs`）。需要跨秒等待的被动注册一律走 `rr3_register_passive`
//! （长窗口），只有"窗口本身是被测对象"的用例才写显式短窗口。
//!
//! 独立成 lib crate 的理由（批1005）：此前作为 `mod support` 内嵌在 rrd 里，每个
//! 集成测试二进制是独立 crate，"某个二进制只消费一两组"会被判未用导入/死码，
//! 只能靠文件级 `#![allow(dead_code)]` ＋ 六处 `#[allow(unused_imports)]` 豁免。
//! lib crate 的 `pub` 面即公共 API，cargo 不做按二进制的未用判定——两族豁免
//! 从机制上根除（豁免账 16→9 处 / 5→3 项），而非换一种写法继续豁免。真死码
//! （非 pub 且无人用）依旧会红，红即修。

#![cfg(unix)]

// 四个子模块共用的依赖单点在这里（子模块经 `use super::*` 取用）：拆件前它们同处
// 一个文件，按文件拆分后导入表必须上提到父模块，否则每个子件各抄一份。
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rr_ipc::{
    opcode, rr3_body_encode, rr3_body_split, rr3_frame_read, rr3_frame_write, Rr3Frame,
    Rr3FrameError, Rr3Header, Rr3PayloadType,
};
use serde_json::{json, Value};

mod client;
mod ctl;
mod fixture;
mod frames;
mod inst;
mod kill;

/// 用例套接字路径：pid+tag 唯一名（Global Constraints 8）。九个起法入口共用本函数，
/// 派生规则不再各抄一份。
///
/// 落盘目录由它派生（[`rr3_test_log_dir`]），所以**同名即同取证面**：pid 被复用
/// （2026-12-06 实测 pid 43143 与 12-03 旧轮撞号，旧 `rrd.log` 里的启动摘要把 P6
/// 的"恰一行"判据顶成 2）时，上一轮的文件会混进本批判据。要判文件内容的用例，
/// 必须先用 [`rr3_test_log_dir`] 清残根——append 不 truncate。
pub fn rr3_test_sock(tag: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/rr3-m2-{}-{tag}.sock", std::process::id()))
}

/// `<socket>.log` 派生单点：与 rrd 落盘目录（socket 路径串后接 `.log`）同形。
pub fn rr3_test_log_dir(socket: &Path) -> PathBuf {
    let mut dir = socket.to_path_buf().into_os_string();
    dir.push(".log");
    PathBuf::from(dir)
}

/// `CARGO_BIN_EXE_<name>` 运行期取值。lib crate 化（批1005）后编译期 `env!` 不再可用：
/// cargo 只在**运行**宿主包测试目标时注入该变量，夹具起进程时取值即可；缺值说明
/// 调用方不在 rrd 的测试目标里，点名机制根因而非静默回退。
pub fn rr3_bin_exe(name: &str) -> String {
    std::env::var(format!("CARGO_BIN_EXE_{name}")).unwrap_or_else(|_| {
        panic!("CARGO_BIN_EXE_{name} 未注入：{name} 必须与本测试目标同包（cargo 运行期注入）")
    })
}

// 各组重导出即本 crate 的公共 API 面：lib crate 对 pub 面不做按二进制的未用判定
// （批1005 机制化理由见文件头），无需任何 allow。
pub use client::*;
pub use ctl::*;
pub use fixture::*;
pub use frames::*;
pub use inst::*;
pub use kill::*;

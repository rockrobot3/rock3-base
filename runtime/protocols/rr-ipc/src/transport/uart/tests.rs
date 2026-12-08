// SPDX-License-Identifier: Apache-2.0
//! UART 传输单测入口：用例按职责分册（批651，原 499 行单册拆除）。
//!
//! 分册：`pty` = 伪串口夹具（openpty + 真实 termios 注入面）；`conn` = 连接
//! 读写面（帧往返/拒收/超时/前导/空写/注入构造）；`excl` = 排他开口账本
//! （同进程重入、跨进程 holder 探针）。模块路径随分册下移一层，跨进程探针
//! 的 `--exact` 用例名同步为 `transport::uart::tests::excl::uart_excl_cross_rej`。

mod conn;
mod excl;
mod pty;

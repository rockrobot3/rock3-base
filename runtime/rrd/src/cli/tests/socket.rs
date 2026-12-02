// SPDX-License-Identifier: Apache-2.0
//! socket 路径：不做存在性检查、unix 绝对路径归一。

use super::*;

/// 待创建的套接字路径**不存在**是常态（bind 之前哪来的文件），解析必须照样成功。
/// 这条钉住"为什么是 `std::path::absolute` 而不是 `canonicalize`"：后者会 ENOENT。
#[test]
fn socket_not_existence() {
    let raw = Path::new("rr3-m2-never-created-check.sock");
    assert!(
        !raw.exists(),
        "夹具必须真的不存在：这条测的就是「不存在也能解析」"
    );
    let abs = rr3_socket_abs(raw).expect("待创建路径不该被拒");
    assert!(abs.is_absolute(), "{abs:?} 不是绝对路径");
    assert_eq!(
        abs.file_name(),
        Some(std::ffi::OsStr::new("rr3-m2-never-created-check.sock"))
    );
}

/// 已经是绝对路径时原样返回（幂等）：`main.rs` 只解析一次，重复解析不会改值，
/// 所以横幅、bind、以及模块侧看到的 `RR3_BUS_PATH` 才是同一个字符串。
#[cfg(unix)]
#[test]
fn absolute_socket_unix() {
    let raw = Path::new("/tmp/rr3-m2-absolute-check.sock");
    assert_eq!(rr3_socket_abs(raw).unwrap(), raw);
}

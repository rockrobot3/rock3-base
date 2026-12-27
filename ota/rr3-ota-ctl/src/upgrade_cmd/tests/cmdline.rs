// SPDX-License-Identifier: Apache-2.0
//! cmdline 来源门形制单测（S49-438）：FIFO 路径不得在 open 处阻塞挂死。

use super::super::cmdline::rr3_up_cmdline_src;

#[test]
fn cmdline_fifo_rej() {
    let dir = std::env::temp_dir().join(format!("rr3-ota-fifo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("cmdline.fifo");
    let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let e = rr3_up_cmdline_src(&fifo, true).expect_err("FIFO 须立即拒，不得阻塞");
    assert!(e.0.contains("不是普通文件"), "{:?}", e.0);
    let _ = std::fs::remove_dir_all(&dir);
}

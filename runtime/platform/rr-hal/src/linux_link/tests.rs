// SPDX-License-Identifier: Apache-2.0
//! linux_link 扫描解析/去重/回落/真状态门单测（随 linux_link 模块编译）。

use super::*;
// 非计时用例的夹具超时档（生产 config 同档），见 nmcli_support 常量 doc——
// 逻辑用例不因 spawn 负载抖动而假红；100 ms 档由超时守护用例自带
use crate::nmcli_support::RR3_TEST_NM_TIMEOUT;

/// 唯一 temp 目录名：进程 id + 纳秒后缀。只用 pid 时，并发轮/复用 pid 的
/// runner 上会撞上上一轮遗留目录；纳秒唯一化让每轮各用各的目录互不踩。
fn rr3_test_link_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("rr3-hal-link-{}-{nanos}-{tag}", std::process::id()))
}

/// ETXTBSY 瞬态重试（GitHub Actions run#7 attempt1 实锤：fs::write 假脚本
/// 后立刻 spawn，ubuntu runner 偶发 `Text file busy (os error 26)`——同代码
/// 5 连绿后 1 红；rrd supervisor 对 spawn 瞬态同款处置见其已知边界②）。
/// 最多重试 2 次、间隔 100ms，只对这一瞬态字符串重试，其余错误原样透传。
/// 文本取自 Display（InvalidParam 透传定长文案，与断言面 {err} 同源）。
fn rr3_test_txtbsy_retry<T>(
    mut f: impl FnMut() -> Result<T, Rr3HalError>,
) -> Result<T, Rr3HalError> {
    let mut attempts = 0;
    loop {
        match f() {
            Err(e) if attempts < 2 && e.to_string().contains("Text file busy") => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// terse 反转义：`\:`→`:`、`\\`→`\`、无转义原样、孤立反斜杠吞掉不炸
#[test]
fn nm_roundtrip() {
    assert_eq!(rr3_nm_unescape("My\\:WiFi"), "My:WiFi");
    assert_eq!(rr3_nm_unescape("a\\\\b"), "a\\b");
    assert_eq!(rr3_nm_unescape("plain"), "plain");
    assert_eq!(rr3_nm_unescape("tail\\"), "tail");
}

/// 字段提取：`KEY:value` 前缀行取值；值内转义冒号不拆（整段返回）；
/// 无此键 None
#[test]
fn nm_keeps_escape() {
    let out = "GENERAL.STATE:100 (connected)\nGENERAL.CONNECTION:Home\\:5G\n";
    assert_eq!(rr3_nm_field(out, "GENERAL.STATE"), Some("100 (connected)"));
    assert_eq!(rr3_nm_field(out, "GENERAL.CONNECTION"), Some("Home\\:5G"));
    assert_eq!(rr3_nm_field(out, "GENERAL.TYPE"), None);
}

/// STATE 裁决：100 在链，其余（30/40/50/垃圾）一律不在——不认不编造
#[test]
fn nm_up_connectivity() {
    assert!(rr3_nm_state_up("100 (connected)"));
    assert!(rr3_nm_state_up("100"));
    assert!(!rr3_nm_state_up("30 (disconnected)"));
    assert!(!rr3_nm_state_up("40 (connecting)"));
    assert!(!rr3_nm_state_up("xx"));
    assert!(!rr3_nm_state_up(""));
}

/// SSID 候选裁决：NM 空值 `--` 与空串 → None，其余反转义返回
#[test]
fn nm_rej_nm_marker() {
    assert_eq!(rr3_nm_ssid_opt("--"), None);
    assert_eq!(rr3_nm_ssid_opt(""), None);
    assert_eq!(rr3_nm_ssid_opt(" A "), Some("A".to_string()), "trim 空白");
    assert_eq!(rr3_nm_ssid_opt("a\\:b"), Some("a:b".to_string()));
}

/// wifi 行两端夹逼：IN-USE `*` 才选中，SIGNAL 取行尾数字，SSID 中段
/// 保留转义反转义；`--rescan` 不会让非选中行混入
#[test]
fn nm_row_star_line() {
    assert_eq!(rr3_nm_wifi_row("*:Home:87"), Some(("Home".into(), 87)));
    assert_eq!(
        rr3_nm_wifi_row("*:Home\\:5G:72"),
        Some(("Home:5G".into(), 72))
    );
    assert_eq!(rr3_nm_wifi_row(":Neighbour:40"), None, "非 `*` 行不选");
    assert_eq!(rr3_nm_wifi_row("*:NoSig:0"), Some(("NoSig".into(), 0)));
    assert_eq!(rr3_nm_wifi_row("*:Garbage:x"), None, "SIGNAL 非数字不认");
    assert_eq!(rr3_nm_wifi_row("*:NoSignalField"), None, "缺信号段不认");
}

/// 质量百分比 → dBm：q=0 → None（不报假 −100），经验线性 q/2−100，
/// 域钉在 −100..=−1
#[test]
fn nm_dbm_zero_unknown() {
    assert_eq!(rr3_nm_signal_to_dbm(0), None);
    assert_eq!(rr3_nm_signal_to_dbm(100), Some(-50));
    assert_eq!(rr3_nm_signal_to_dbm(87), Some(-57), "87/2-100=-57（截断）");
    assert_eq!(rr3_nm_signal_to_dbm(1), Some(-100));
    assert_eq!(rr3_nm_signal_to_dbm(255), Some(-1), "u8 上界 clamp 锚");
}

/// 扫描行解析：四段切分、SSID 转义冒号、隐藏网跳过、SECURITY 判加密
#[test]
fn nm_scan_row_parse() {
    let (ap, q) = rr3_nm_scan_row("*:Home\\:5G:87:WPA2").expect("合法行");
    assert_eq!(ap.ssid.rr3_ssid_text_as_str(), "Home:5G");
    assert_eq!(q, 87);
    assert_eq!(ap.rssi_dbm, Some(-57));
    assert!(ap.auth, "WPA2 为加密");

    let (ap, _) = rr3_nm_scan_row(" :OpenNet:60:").expect("空安全段=开放");
    assert!(!ap.auth);
    let (ap, _) = rr3_nm_scan_row(" :Guest:40:--").expect("-- 为开放");
    assert!(!ap.auth);
    assert!(rr3_nm_scan_row(" ::50:WPA2").is_none(), "空 SSID 跳过");
    assert!(
        rr3_nm_scan_row(" :NoSig:x:WPA2").is_none(),
        "信号非数字跳过"
    );
    assert!(rr3_nm_scan_row(" :Broken:50").is_none(), "缺安全段跳过");
}

/// 扫描去重与容量：同 SSID 保留最强信号，条数封顶 16 不越界
#[test]
fn nm_scan_dedupe_cap() {
    let out = " :A:30:WPA2\n :B:80:WPA2\n :A:90:WPA2\n :A:50:WPA2\n";
    let scan = rr3_nm_scan_parse(out);
    let aps = scan.rr3_wifi_scan_aps();
    assert_eq!(aps.len(), 2, "同 SSID 去重");
    assert_eq!(aps[0].ssid.rr3_ssid_text_as_str(), "A");
    assert_eq!(aps[0].rssi_dbm, Some(-55), "保留最强 90→-55");
    assert_eq!(aps[1].ssid.rr3_ssid_text_as_str(), "B");

    let mut many = String::new();
    for i in 0..20 {
        many.push_str(&format!(" :Net{i:02}:{:02}:WPA2\n", 80 - i));
    }
    let scan = rr3_nm_scan_parse(&many);
    assert_eq!(scan.rr3_wifi_scan_len(), RR3_WIFI_SCAN_MAX);
    assert_eq!(scan.rr3_wifi_scan_aps().len(), RR3_WIFI_SCAN_MAX);
}

/// 假 nmcli 真扫描编排：scan() 走 `--rescan yes` 解析出多 AP；`yes` 被拒
/// 时回落 `--rescan no` 仍拿到表；两者都失败显式回错。
#[test]
fn scan_fake_nmcli_fallback() {
    let dir = rr3_test_link_dir("scan");
    std::fs::create_dir_all(&dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("fake-nmcli-scan");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         case \"$*\" in\n\
         *--rescan\\ yes*) printf ' :A:30:WPA2\\n :B:80:WPA2\\n'; exit 0;;\n\
         *) exit 5;;\n\
         esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dev = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    let scan = rr3_test_txtbsy_retry(|| dev.scan()).unwrap();
    assert_eq!(scan.rr3_wifi_scan_len(), 2);
    assert_eq!(scan.rr3_wifi_scan_aps()[1].ssid.rr3_ssid_text_as_str(), "B");
    assert_eq!(scan.rr3_wifi_scan_aps()[1].rssi_dbm, Some(-60));

    // yes 被拒 → 回落 no 仍成功
    let script2 = dir.join("fake-nmcli-scan2");
    std::fs::write(
        &script2,
        "#!/bin/sh\n\
         case \"$*\" in\n\
         *--rescan\\ yes*) exit 3;;\n\
         *) printf ' :Cached:60:--\\n'; exit 0;;\n\
         esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script2, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dev2 = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script2, RR3_TEST_NM_TIMEOUT);
    let scan2 = rr3_test_txtbsy_retry(|| dev2.scan()).unwrap();
    assert_eq!(scan2.rr3_wifi_scan_len(), 1);
    assert_eq!(
        scan2.rr3_wifi_scan_aps()[0].ssid.rr3_ssid_text_as_str(),
        "Cached"
    );

    // 两条路都失败 → 显式回错
    let script3 = dir.join("fake-nmcli-scan3");
    std::fs::write(&script3, "#!/bin/sh\nexit 6\n").unwrap();
    std::fs::set_permissions(&script3, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dev3 = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script3, RR3_TEST_NM_TIMEOUT);
    assert!(rr3_test_txtbsy_retry(|| dev3.scan()).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 假 nmcli 编排（temp 脚本注入，零 PATH 污染）：dev show + wifi list
/// 两次调用读数组装成 Rr3LinkState——SSID 取 IN-USE 行（广播真名），
/// RSSI 换算落位
#[test]
fn state_two_calls() {
    let dir = rr3_test_link_dir("ok");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-nmcli");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         for a in \"$@\"; do\n\
         \x20 if [ \"$a\" = \"show\" ]; then\n\
         \x20   printf 'GENERAL.STATE:100 (connected)\\nGENERAL.CONNECTION:rr3-home\\nGENERAL.TYPE:wifi\\n'; exit 0\n\
         \x20 fi\n\
         done\n\
         printf '*:Home\\:5G:87\\n:Neighbour:40\\n'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dev = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    let st = rr3_test_txtbsy_retry(|| dev.state()).unwrap();
    assert!(st.up);
    assert_eq!(
        st.ssid.as_ref().map(|s| s.rr3_ssid_text_as_str()),
        Some("Home:5G"),
        "SSID 取 IN-USE 行真名"
    );
    assert_eq!(st.rssi_dbm, Some(-57), "SIGNAL 87 经 q/2-100 换算");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非 wifi 在链不上报 ssid（批834）：GENERAL.CONNECTION 是有线也有的连接名，
/// 旧序会把 `Wired connection 1` 当 SSID 上报；TYPE 非 wifi 时 wifi list 不调用
/// （若误调，脚本会给出 `*:Home:80` 让断言失败）。
#[test]
fn wired_no_ssid() {
    let dir = rr3_test_link_dir("wired");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-nmcli-wired");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         for a in \"$@\"; do\n\
         \x20 if [ \"$a\" = \"show\" ]; then\n\
         \x20   printf 'GENERAL.STATE:100 (connected)\\nGENERAL.CONNECTION:Wired connection 1\\nGENERAL.TYPE:ethernet\\n'; exit 0\n\
         \x20 fi\n\
         done\n\
         printf '*:Home:80\\n'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dev = Rr3LinuxNmLink::rr3_linux_link_new("eth0", &script, RR3_TEST_NM_TIMEOUT);
    let st = rr3_test_txtbsy_retry(|| dev.state()).unwrap();
    assert!(st.up, "STATE=100 即在链");
    assert!(st.ssid.is_none(), "有线连接名不得当 SSID: {:?}", st.ssid);
    assert!(st.rssi_dbm.is_none(), "非 wifi 无 RSSI");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 假 nmcli 退出非零：显式回错点名参数，不静默编造状态
#[test]
fn nmcli_fail_loudly() {
    let dir = rr3_test_link_dir("err");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-nmcli-fail");
    std::fs::write(&script, "#!/bin/sh\necho no wifi dev >&2\nexit 4\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dev = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script, RR3_TEST_NM_TIMEOUT);
    let err = rr3_test_txtbsy_retry(|| dev.state()).unwrap_err();
    assert!(
        matches!(err, Rr3HalError::InvalidParam(ref m)
            if m.rr3_err_text_as_str().contains("nmcli")),
        "错误要点名 nmcli: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超时守护（N-2）：假 nmcli 睡 3 s，超时 100 ms——到点被 kill 且显式回错
/// 点名超时值，不许无限等子进程（最坏翻转延迟不再由子进程自由决定）。
/// spawn 包一层 ETXTBSY 瞬态重试（run#7 attempt1 实锤，见
/// [`rr3_test_txtbsy_retry`]；重试最坏 ~200ms 不影响 <2s 判据）。
#[test]
fn nmcli_slow_child() {
    let dir = rr3_test_link_dir("tmo");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-nmcli-slow");
    std::fs::write(&script, "#!/bin/sh\nsleep 3\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dev = Rr3LinuxNmLink::rr3_linux_link_new("wlan0", &script, Duration::from_millis(100));
    let started = std::time::Instant::now();
    let err = rr3_test_txtbsy_retry(|| dev.state()).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "超时必须提前杀掉，不许等满子进程时长"
    );
    assert!(
        matches!(err, Rr3HalError::InvalidParam(ref m)
            if m.rr3_err_text_as_str().contains("超时") && m.rr3_err_text_as_str().contains("100ms")),
        "错误要点名超时: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 管道死锁回归：子进程输出超 64KiB 管道缓冲（此处 128KiB）后退出——旧序
/// "先 try_wait 后读管道"会让子进程卡在 write、父进程卡在 wait，直到超时误报；
/// 并发读线程排空管道后应正常拿到完整输出。
#[test]
fn nmcli_large_output() {
    let dir = rr3_test_link_dir("big");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-nmcli-big");
    std::fs::write(
        &script,
        "#!/bin/sh\ndd if=/dev/zero bs=4096 count=32 2>/dev/null | tr '\\0' 'x'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out = rr3_test_txtbsy_retry(|| {
        crate::nmcli_support::rr3_nm_run(&script, &[], RR3_TEST_NM_TIMEOUT)
    })
    .unwrap();
    assert_eq!(out.len(), 128 * 1024, "超管道缓冲的输出不得死锁/截断");
    let _ = std::fs::remove_dir_all(&dir);
}

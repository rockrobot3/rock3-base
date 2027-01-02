// SPDX-License-Identifier: Apache-2.0
//! UART2 行面 OTA 协议共享层（N-33）：宿主推送（rr3-flash ota-push）与板侧接收
//! （esp32-periph-base S3 full）共用同一套行格式、分片规则与接收状态机，消除
//! 两端各写一份的漂移。
//!
//! 行格式（ASCII，一行一答；行尾 `\n`）：
//! - `OTA BEGIN <total_dec> <crc32_hex>`：开启会话（total ≤ 5MB 槽位上限）；
//! - `OTA DATA <seq_dec> <hex>`：序号从 0 递增，单片 ≤ 256B；重发上一片幂等；
//! - `OTA END`：校验累计长度与 CRC32，通过后才允许切槽；
//! - `OTA ABORT` / `OTA STATUS` / `OTA REBOOT`：中止、状态、延迟复位。
//!
//! CRC 采用 `rr-ipc` 单点 IEEE 802.3 反射算法（增量 update/final 组合律）。

use rr_ipc::{rr3_crc32, rr3_crc32_final, rr3_crc32_init, rr3_crc32_update};

/// 单条 DATA 行最大载荷字节数（256B → 512 hex 字符，行缓冲余量充足）。
pub const RR3_OTA_CHUNK: usize = 256;
/// OTA 槽位上限（S3 `ota_0/ota_1` 各 5MB，见 `fw_plan.env`）。
pub const RR3_OTA_MAX_BYTES: usize = 5 * 1024 * 1024;
pub const RR3_OTA_CMD_END: &str = "OTA END";
pub const RR3_OTA_CMD_ABORT: &str = "OTA ABORT";
pub const RR3_OTA_CMD_STATUS: &str = "OTA STATUS";
pub const RR3_OTA_CMD_REBOOT: &str = "OTA REBOOT";

/// 解析后的 OTA 行命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rr3OtaReq {
    Begin { total: usize, crc32: u32 },
    Data { seq: u32, data: Vec<u8> },
    End,
    Abort,
    Status,
    Reboot,
}

/// 单字节 → 十六进制 nibble（大小写均收）。
fn rr3_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 十六进制串 → 字节（奇数位/非法字符即拒）。
pub fn rr3_hex_decode(s: &str) -> Result<Vec<u8>, String> {
    let raw = s.as_bytes();
    if raw.is_empty() || raw.len() % 2 != 0 {
        return Err("ota hex 载荷长度非法（须非空偶数位）".into());
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        let (Some(hi), Some(lo)) = (rr3_nibble(pair[0]), rr3_nibble(pair[1])) else {
            return Err("ota hex 载荷含非法字符".into());
        };
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// 字节 → 小写十六进制串（DATA 行编码）。
pub fn rr3_hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

fn rr3_parse_dec(s: &str, what: &str) -> Result<usize, String> {
    s.parse::<usize>()
        .map_err(|_| format!("ota {what} 非法十进制: {s}"))
}

fn rr3_parse_crc(s: &str) -> Result<u32, String> {
    let t = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if t.is_empty() || t.len() > 8 {
        return Err(format!("ota crc32 非法（须 ≤8 位十六进制）: {s}"));
    }
    u32::from_str_radix(t, 16).map_err(|_| format!("ota crc32 非法十六进制: {s}"))
}

const RR3_OTA_BARE: [(&str, Rr3OtaReq); 4] = [
    ("END", Rr3OtaReq::End),
    ("ABORT", Rr3OtaReq::Abort),
    ("STATUS", Rr3OtaReq::Status),
    ("REBOOT", Rr3OtaReq::Reboot),
];

fn rr3_parse_sub<'a>(
    sub: &str,
    it: &mut impl Iterator<Item = &'a str>,
) -> Result<Rr3OtaReq, String> {
    if sub == "BEGIN" {
        return rr3_parse_begin(it);
    }
    if sub == "DATA" {
        return rr3_parse_data(it);
    }
    RR3_OTA_BARE
        .iter()
        .find(|(name, _)| *name == sub)
        .map(|(_, req)| rr3_parse_bare(it, req.clone()))
        .unwrap_or_else(|| Err(format!("ota 未知子命令: {sub}")))
}

/// 解析一行 OTA 命令（不依赖 `OTA` 前缀以外的上下文；失败即点名原因）。
pub fn rr3_ota_parse(line: &str) -> Result<Rr3OtaReq, String> {
    let mut it = line.split_whitespace();
    if it.next() != Some("OTA") {
        return Err("ota 命令须以 OTA 开头".into());
    }
    let Some(sub) = it.next() else {
        return Err("ota 缺子命令（BEGIN/DATA/END/ABORT/STATUS/REBOOT）".into());
    };
    rr3_parse_sub(sub, &mut it)
}

fn rr3_parse_begin<'a>(it: &mut impl Iterator<Item = &'a str>) -> Result<Rr3OtaReq, String> {
    let (Some(total_s), Some(crc_s), None) = (it.next(), it.next(), it.next()) else {
        return Err("ota BEGIN 须为 BEGIN <total> <crc32>".into());
    };
    let total = rr3_parse_dec(total_s, "total")?;
    let crc32 = rr3_parse_crc(crc_s)?;
    Ok(Rr3OtaReq::Begin { total, crc32 })
}

fn rr3_parse_data<'a>(it: &mut impl Iterator<Item = &'a str>) -> Result<Rr3OtaReq, String> {
    let (Some(seq_s), Some(hex), None) = (it.next(), it.next(), it.next()) else {
        return Err("ota DATA 须为 DATA <seq> <hex>".into());
    };
    let seq = rr3_parse_seq(seq_s)?;
    let data = rr3_hex_decode(hex)?;
    if data.len() > RR3_OTA_CHUNK {
        return Err(format!("ota 单片超限: {}B > {RR3_OTA_CHUNK}B", data.len()));
    }
    Ok(Rr3OtaReq::Data { seq, data })
}

/// DATA 序号解析：直接按 u32 域收（不经 usize 截断——`4294967296` 截成 0
/// 会被接收状态机当成首片接收，是坏值 fail-open）。
fn rr3_parse_seq(s: &str) -> Result<u32, String> {
    s.parse::<u32>()
        .map_err(|_| format!("ota seq 非法十进制（u32 域）: {s}"))
}

fn rr3_parse_bare<'a>(
    it: &mut impl Iterator<Item = &'a str>,
    req: Rr3OtaReq,
) -> Result<Rr3OtaReq, String> {
    if it.next().is_some() {
        return Err("ota 该子命令不接受多余参数".into());
    }
    Ok(req)
}

/// 组 `OTA BEGIN` 行。
pub fn rr3_ota_line_begin(total: usize, crc32: u32) -> String {
    format!("OTA BEGIN {total} {crc32:08x}")
}

/// 组 `OTA DATA` 行（调用方保证 `data.len() <= RR3_OTA_CHUNK`）。
pub fn rr3_ota_line_data(seq: u32, data: &[u8]) -> String {
    format!("OTA DATA {seq} {}", rr3_hex_encode(data))
}

/// 接收状态机（板侧写 flash 经回调注入；宿主演练复用同一状态机）。
#[derive(Debug, Clone)]
pub struct Rr3OtaRx {
    total: usize,
    expect_crc: u32,
    crc: u32,
    recv: usize,
    next_seq: u32,
    done: bool,
}

fn rr3_chunk_ok(data: &[u8]) -> bool {
    !data.is_empty() && data.len() <= RR3_OTA_CHUNK
}

impl Rr3OtaRx {
    fn rr3_is_dup(&self, seq: u32) -> bool {
        self.next_seq > 0 && seq == self.next_seq - 1
    }

    /// 开启接收会话（长度 0 或超槽位上限即拒）。
    pub fn rr3_begin(total: usize, crc32: u32) -> Result<Self, String> {
        if total == 0 {
            return Err("ota 镜像长度不能为 0".into());
        }
        if total > RR3_OTA_MAX_BYTES {
            return Err(format!(
                "ota 镜像超槽位上限: {total}B > {RR3_OTA_MAX_BYTES}B"
            ));
        }
        Ok(Self {
            total,
            expect_crc: crc32,
            crc: rr3_crc32_init(),
            recv: 0,
            next_seq: 0,
            done: false,
        })
    }

    /// 写入一片：序号必须连续（重发上一片幂等 ACK）；校验通过后才回调落盘。
    pub fn rr3_data<F: FnMut(&[u8]) -> Result<(), String>>(
        &mut self,
        seq: u32,
        data: &[u8],
        mut write: F,
    ) -> Result<usize, String> {
        if self.done {
            return Err("ota 会话已结束（拒收后续 DATA）".into());
        }
        if !rr3_chunk_ok(data) {
            return Err(format!("ota 单片长度非法: {}B", data.len()));
        }
        if self.rr3_is_dup(seq) {
            return Ok(self.recv);
        }
        if seq != self.next_seq {
            return Err(format!("ota seq 不符: 期望 {} 收到 {seq}", self.next_seq));
        }
        if self.recv + data.len() > self.total {
            return Err(format!(
                "ota 载荷超出声明长度: {} + {} > {}",
                self.recv,
                data.len(),
                self.total
            ));
        }
        write(data)?;
        self.crc = rr3_crc32_update(self.crc, data);
        self.recv += data.len();
        self.next_seq += 1;
        Ok(self.recv)
    }

    /// 收尾：长度与 CRC32 双判据全过才置完成（否则保持未完成由调用方 abort）。
    pub fn rr3_end(&mut self) -> Result<usize, String> {
        if self.recv != self.total {
            return Err(format!(
                "ota 长度不符: 实收 {}B / 声明 {}B",
                self.recv, self.total
            ));
        }
        let got = rr3_crc32_final(self.crc);
        if got != self.expect_crc {
            return Err(format!(
                "ota CRC32 不符: 实算 {got:08x} / 期望 {:08x}",
                self.expect_crc
            ));
        }
        self.done = true;
        Ok(self.total)
    }

    pub fn rr3_progress(&self) -> (usize, usize) {
        (self.recv, self.total)
    }

    pub fn rr3_seq(&self) -> u32 {
        self.next_seq
    }

    pub fn rr3_done(&self) -> bool {
        self.done
    }

    pub fn rr3_expect_crc(&self) -> u32 {
        self.expect_crc
    }
}

/// 便捷：按镜像字节算整包 CRC32（宿主 BEGIN 行与自检共用）。
pub fn rr3_ota_crc(bytes: &[u8]) -> u32 {
    rr3_crc32(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_all_lines() {
        assert_eq!(
            rr3_ota_parse("OTA BEGIN 1024 0x1a2B3c4d").unwrap(),
            Rr3OtaReq::Begin {
                total: 1024,
                crc32: 0x1a2b3c4d
            }
        );
        let d = rr3_ota_parse("OTA DATA 7 00ff10").unwrap();
        assert_eq!(
            d,
            Rr3OtaReq::Data {
                seq: 7,
                data: vec![0x00, 0xff, 0x10]
            }
        );
        assert_eq!(rr3_ota_parse("OTA END").unwrap(), Rr3OtaReq::End);
        assert_eq!(rr3_ota_parse("OTA ABORT").unwrap(), Rr3OtaReq::Abort);
        assert_eq!(rr3_ota_parse("OTA STATUS").unwrap(), Rr3OtaReq::Status);
        assert_eq!(rr3_ota_parse("OTA REBOOT").unwrap(), Rr3OtaReq::Reboot);
    }

    #[test]
    fn parse_rejects_bad() {
        for bad in [
            "OTA",
            "OTA NOPE",
            "OTA BEGIN 10",
            "OTA BEGIN 0 00000000 x",
            "OTA BEGIN -1 00000000",
            "OTA DATA 1 abc",
            "OTA DATA 1 zz",
            "OTA DATA x 00",
            "OTA DATA 4294967296 00",
            "OTA END extra",
        ] {
            assert!(rr3_ota_parse(bad).is_err(), "应拒: {bad}");
        }
        let big = format!("OTA DATA 0 {}", "00".repeat(RR3_OTA_CHUNK + 1));
        assert!(rr3_ota_parse(&big).is_err(), "超限单片应拒");
    }

    #[test]
    fn rx_roundtrip_and_idempotent() {
        let img: Vec<u8> = (0..600u32).map(|i| (i * 37 % 251) as u8).collect();
        let crc = rr3_ota_crc(&img);
        let mut rx = Rr3OtaRx::rr3_begin(img.len(), crc).unwrap();
        let mut got = Vec::new();
        let mut seq = 0u32;
        for chunk in img.chunks(RR3_OTA_CHUNK) {
            let mut w = |b: &[u8]| {
                got.extend_from_slice(b);
                Ok(())
            };
            rx.rr3_data(seq, chunk, &mut w).unwrap();
            seq += 1;
            // 模拟 ACK 丢失：重发上一片必须幂等且不重复写入。
            if seq == 2 {
                let mut dup = |b: &[u8]| {
                    got.extend_from_slice(b);
                    Ok(())
                };
                let n = rx.rr3_data(seq - 1, chunk, &mut dup).unwrap();
                assert_eq!(n, got.len());
            }
        }
        assert_eq!(rx.rr3_end().unwrap(), img.len());
        assert_eq!(got, img);
        assert!(rx.rr3_done());
        assert_eq!(rx.rr3_seq(), 3);
        assert_eq!(rx.rr3_progress(), (img.len(), img.len()));
    }

    #[test]
    fn rx_rejects_bad_sequences_and_crc() {
        let img = vec![7u8; 300];
        let mut rx = Rr3OtaRx::rr3_begin(img.len(), rr3_ota_crc(&img)).unwrap();
        let mut noop = |_: &[u8]| Ok(());
        assert!(rx.rr3_data(1, &img[..10], &mut noop).is_err());
        assert!(rx.rr3_data(0, &img[..257], &mut noop).is_err());
        rx.rr3_data(0, &img[..256], &mut noop).unwrap();
        assert!(rx.rr3_data(1, &img[..256], &mut noop).is_err());
        rx.rr3_data(1, &img[256..], &mut noop).unwrap();
        let mut bad = Rr3OtaRx::rr3_begin(img.len(), 0).unwrap();
        bad.rr3_data(0, &img[..256], &mut noop).unwrap();
        bad.rr3_data(1, &img[256..], &mut noop).unwrap();
        assert!(bad.rr3_end().is_err(), "CRC 不符必须拒");
        assert!(Rr3OtaRx::rr3_begin(0, 0).is_err());
        assert!(Rr3OtaRx::rr3_begin(RR3_OTA_MAX_BYTES + 1, 0).is_err());
        assert!(rr3_ota_crc(&[]) == 0);
    }

    #[test]
    fn line_roundtrip() {
        let data = vec![0xde, 0xad, 0xbe, 0xef];
        let line = rr3_ota_line_data(3, &data);
        assert_eq!(
            rr3_ota_parse(&line).unwrap(),
            Rr3OtaReq::Data { seq: 3, data }
        );
        let b = rr3_ota_line_begin(4096, 0x00c0ffee);
        assert_eq!(
            rr3_ota_parse(&b).unwrap(),
            Rr3OtaReq::Begin {
                total: 4096,
                crc32: 0x00c0ffee
            }
        );
    }
}

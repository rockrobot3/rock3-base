// SPDX-License-Identifier: Apache-2.0
//! WebSocket 握手 HTTP 面：accept 摘要、客户端升级请求构造与 101 应答校验。

use core::fmt::{self, Write};

use super::rr3_b64;
use super::Rr3Sha1;
use super::Rr3WsErr;

const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub fn rr3_ws_accept(key: &str, out: &mut [u8]) -> Result<usize, Rr3WsErr> {
    let mut h = Rr3Sha1::rr3_new();
    h.rr3_push(key.as_bytes());
    h.rr3_push(WS_GUID);
    rr3_b64(&h.rr3_final(), out)
}

pub fn rr3_ws_req(
    host: &str,
    port: u16,
    path: &str,
    key: &str,
    out: &mut [u8],
) -> Result<usize, Rr3WsErr> {
    let mut w = Rr3Wr { out, n: 0 };
    write!(
        w,
        "GET {path} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        Rr3Host { host, port }
    )
    .map_err(|_| Rr3WsErr::OutSmall)?;
    Ok(w.n)
}

struct Rr3Host<'a> {
    host: &'a str,
    port: u16,
}

impl fmt::Display for Rr3Host<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') & !self.host.starts_with('[') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

struct Rr3Wr<'a> {
    out: &'a mut [u8],
    n: usize,
}

impl Rr3Wr<'_> {
    fn rr3_put(&mut self, s: &[u8]) -> Result<(), Rr3WsErr> {
        let end = self.n.checked_add(s.len()).ok_or(Rr3WsErr::OutSmall)?;
        let slot = self.out.get_mut(self.n..end).ok_or(Rr3WsErr::OutSmall)?;
        slot.copy_from_slice(s);
        self.n = end;
        Ok(())
    }
}

impl Write for Rr3Wr<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.rr3_put(s.as_bytes()).map_err(|_| fmt::Error)
    }
}

pub fn rr3_ws_ok(resp: &[u8], key: &str) -> bool {
    let mut exp = [0u8; super::RR3_WS_ACCEPT_LEN];
    let n = rr3_ws_accept(key, &mut exp).unwrap_or(0);
    let got = rr3_hdr(resp, b"sec-websocket-accept").unwrap_or(b"");
    resp.starts_with(b"HTTP/1.1 101") & (got == &exp[..n])
}

fn rr3_hdr<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    head.split(|&b| b == b'\n').skip(1).find_map(|line| {
        let line = rr3_trim(line);
        let pos = line.iter().position(|&b| b == b':')?;
        let k = rr3_trim(&line[..pos]);
        let v = rr3_trim(&line[pos + 1..]);
        k.eq_ignore_ascii_case(name).then_some(v)
    })
}

fn rr3_trim(s: &[u8]) -> &[u8] {
    let start = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &s[start..end]
}

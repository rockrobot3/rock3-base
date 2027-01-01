// SPDX-License-Identifier: Apache-2.0
//! WebSocket 握手 HTTP 面：accept 摘要、客户端升级请求构造与 101 应答校验。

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
    rr3_req_line(&mut w, host, port, path)?;
    rr3_req_key(&mut w, key)?;
    Ok(w.n)
}

fn rr3_req_line(w: &mut Rr3Wr<'_>, host: &str, port: u16, path: &str) -> Result<(), Rr3WsErr> {
    w.rr3_put(b"GET ")?;
    w.rr3_put(path.as_bytes())?;
    w.rr3_put(b" HTTP/1.1\r\nHost: ")?;
    w.rr3_put(host.as_bytes())?;
    w.rr3_byte(b':')?;
    w.rr3_port(port)
}

fn rr3_req_key(w: &mut Rr3Wr<'_>, key: &str) -> Result<(), Rr3WsErr> {
    w.rr3_put(b"\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ")?;
    w.rr3_put(key.as_bytes())?;
    w.rr3_put(b"\r\nSec-WebSocket-Version: 13\r\n\r\n")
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

    fn rr3_byte(&mut self, b: u8) -> Result<(), Rr3WsErr> {
        self.rr3_put(&[b])
    }

    fn rr3_port(&mut self, mut p: u16) -> Result<(), Rr3WsErr> {
        let mut d = [0u8; 5];
        let mut i = d.len();
        loop {
            i -= 1;
            d[i] = b'0' + (p % 10) as u8;
            p /= 10;
            if p == 0 {
                break;
            }
        }
        self.rr3_put(&d[i..])
    }
}

pub fn rr3_ws_ok(resp: &[u8], key: &str) -> bool {
    if !resp.starts_with(b"HTTP/1.1 101") {
        return false;
    }
    let Some(got) = rr3_hdr(resp, b"sec-websocket-accept") else {
        return false;
    };
    let mut exp = [0u8; super::RR3_WS_ACCEPT_LEN];
    let Ok(n) = rr3_ws_accept(key, &mut exp) else {
        return false;
    };
    got == &exp[..n]
}

fn rr3_hdr<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    for line in head.split(|&b| b == b'\n').skip(1) {
        let line = rr3_trim(line);
        let Some(pos) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let k = rr3_trim(&line[..pos]);
        let v = rr3_trim(&line[pos + 1..]);
        if k.eq_ignore_ascii_case(name) {
            return Some(v);
        }
    }
    None
}

fn rr3_trim(mut s: &[u8]) -> &[u8] {
    while let Some((&f, rest)) = s.split_first() {
        if !f.is_ascii_whitespace() {
            break;
        }
        s = rest;
    }
    while let Some((&l, rest)) = s.split_last() {
        if !l.is_ascii_whitespace() {
            break;
        }
        s = rest;
    }
    s
}

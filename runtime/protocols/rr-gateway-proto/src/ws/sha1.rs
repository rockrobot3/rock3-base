// SPDX-License-Identifier: Apache-2.0
//! SHA-1 流式摘要：RFC 6455 握手 accept 计算的最小实现（无堆分配）。

pub struct Rr3Sha1 {
    h: [u32; 5],
    buf: [u8; 64],
    n: usize,
    total: u64,
}

impl Rr3Sha1 {
    pub fn rr3_new() -> Self {
        Self {
            h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0],
            buf: [0u8; 64],
            n: 0,
            total: 0,
        }
    }

    pub fn rr3_push(&mut self, data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        for &b in data {
            self.rr3_byte(b);
        }
    }

    fn rr3_byte(&mut self, b: u8) {
        self.buf[self.n] = b;
        self.n += 1;
        if self.n == 64 {
            rr3_blk(&mut self.h, &self.buf);
            self.n = 0;
        }
    }

    pub fn rr3_final(mut self) -> [u8; 20] {
        let bits = self.total.wrapping_mul(8);
        self.rr3_byte(0x80);
        while self.n != 56 {
            self.rr3_byte(0);
        }
        for b in bits.to_be_bytes() {
            self.rr3_byte(b);
        }
        let mut out = [0u8; 20];
        for (i, w) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

pub fn rr3_sha1(data: &[u8]) -> [u8; 20] {
    let mut h = Rr3Sha1::rr3_new();
    h.rr3_push(data);
    h.rr3_final()
}

fn rr3_blk(h: &mut [u32; 5], block: &[u8]) {
    let mut w = [0u32; 80];
    rr3_w_init(&mut w, block);
    rr3_w_ext(&mut w);
    rr3_round(h, &w);
}

fn rr3_w_init(w: &mut [u32; 80], block: &[u8]) {
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
}

fn rr3_w_ext(w: &mut [u32; 80]) {
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
}

const RR3_SHA_F: [fn(u32, u32, u32) -> u32; 4] = [
    |b, c, d| (b & c) | ((!b) & d),
    |b, c, d| b ^ c ^ d,
    |b, c, d| (b & c) | (b & d) | (c & d),
    |b, c, d| b ^ c ^ d,
];
const RR3_SHA_K: [u32; 4] = [0x5A827999, 0x6ED9EBA1, 0x8F1BBCDC, 0xCA62C1D6];

fn rr3_round(h: &mut [u32; 5], w: &[u32; 80]) {
    let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
    for (i, wi) in w.iter().enumerate() {
        let q = (i / 20).min(3);
        let t = a
            .rotate_left(5)
            .wrapping_add(RR3_SHA_F[q](b, c, d))
            .wrapping_add(e)
            .wrapping_add(RR3_SHA_K[q])
            .wrapping_add(*wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
}

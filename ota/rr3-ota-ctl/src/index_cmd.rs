// SPDX-License-Identifier: Apache-2.0
//! `index-gen`：生成并签名系统更新索引 v1（U1）。
//!
//! 机制全在 `rr-ota::update_index`：本文件只做参数形制、目标行文件读取、
//! 经解析器规范化后渲染、分离式签名与原子落盘。目标行文件只允许
//! `target/mirror/pause/withdraw` 四类行，元数据头与 `key_id` 由工具单点生成。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rr_ota::sign;
use rr_ota::update_index::{
    rr3_index_parse, rr3_index_render, rr3_index_sign, RR3_INDEX_HEADER, RR3_INDEX_HOSTS,
    RR3_INDEX_MAX,
};

use crate::args::{rr3_fail, rr3_req_arg, rr3_use};
use crate::sign_cmd::io;

const GEN_FLAGS: [&str; 8] = [
    "--channel",
    "--serial",
    "--generated-unix",
    "--min-supported",
    "--key-file",
    "--body",
    "--out",
    "--sig-out",
];

struct Rr3GenArgs {
    channel: String,
    serial: u64,
    generated_unix: u64,
    min_supported: String,
    key: PathBuf,
    body: PathBuf,
    out: PathBuf,
    sig_out: PathBuf,
}

fn rr3_pairs_ok(args: &[String]) -> Result<(), (String, ExitCode)> {
    if args.len() % 2 != 0 {
        return Err(rr3_use("index-gen 参数必须为 --键 值 成对".into()));
    }
    for pair in args.chunks(2) {
        let bad = !GEN_FLAGS.contains(&pair[0].as_str()) || pair[1].starts_with("--");
        if bad {
            return Err(rr3_use(format!("index-gen 非法参数：{:?}", pair)));
        }
    }
    Ok(())
}

fn rr3_num_arg(args: &[String], flag: &str) -> Result<u64, (String, ExitCode)> {
    let raw = rr3_req_arg(
        args,
        flag,
        &format!("index-gen 必须显式传 {flag} <非负整数>"),
    )?;
    raw.parse::<u64>()
        .map_err(|_| rr3_use(format!("{flag} 必须是非负十进制整数：{raw:?}")))
}

const GEN_PATH: [(&str, &str); 2] = [
    ("--out", "index-gen 必须显式传 --out <索引路径>"),
    ("--sig-out", "index-gen 必须显式传 --sig-out <签名路径>"),
];

const GEN_TEXT: [(&str, &str); 4] = [
    ("--channel", "index-gen 必须显式传 --channel"),
    ("--min-supported", "index-gen 必须显式传 --min-supported"),
    ("--key-file", "index-gen 必须显式传 --key-file"),
    ("--body", "index-gen 必须显式传 --body <目标行文件>"),
];

fn rr3_gen_path(args: &[String]) -> Result<(PathBuf, PathBuf), (String, ExitCode)> {
    let out = PathBuf::from(rr3_req_arg(args, GEN_PATH[0].0, GEN_PATH[0].1)?);
    let sig = PathBuf::from(rr3_req_arg(args, GEN_PATH[1].0, GEN_PATH[1].1)?);
    if out == sig {
        return Err(rr3_use("--out 与 --sig-out 不得相同".into()));
    }
    Ok((out, sig))
}

fn rr3_gen_nums(args: &[String]) -> Result<(u64, u64), (String, ExitCode)> {
    let serial = rr3_num_arg(args, "--serial")?;
    let generated = rr3_num_arg(args, "--generated-unix")?;
    Ok((serial, generated))
}

fn rr3_gen_text(args: &[String]) -> Result<[String; 4], (String, ExitCode)> {
    let mut out: [String; 4] = std::array::from_fn(|_| String::new());
    for (i, (flag, why)) in GEN_TEXT.iter().enumerate() {
        out[i] = rr3_req_arg(args, flag, why)?;
    }
    Ok(out)
}

fn rr3_gen_args(args: &[String]) -> Result<Rr3GenArgs, (String, ExitCode)> {
    rr3_pairs_ok(args)?;
    let (out, sig_out) = rr3_gen_path(args)?;
    let (serial, generated_unix) = rr3_gen_nums(args)?;
    let [channel, min_supported, key, body] = rr3_gen_text(args)?;
    Ok(Rr3GenArgs {
        channel,
        serial,
        generated_unix,
        min_supported,
        key: PathBuf::from(key),
        body: PathBuf::from(body),
        out,
        sig_out,
    })
}

fn rr3_body_lines(path: &Path) -> Result<String, (String, ExitCode)> {
    let raw = io::rr3_read_capped(path, "目标行文件", RR3_INDEX_MAX as u64)?;
    let text =
        String::from_utf8(raw).map_err(|e| rr3_fail(format!("目标行文件不是 UTF-8：{e}")))?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

fn rr3_head(a: &Rr3GenArgs, key_id: &str) -> String {
    format!(
        "{RR3_INDEX_HEADER}\nchannel {}\nserial {}\ngenerated_unix {}\n\
min_supported {}\nkey_id {key_id}\n",
        a.channel, a.serial, a.generated_unix, a.min_supported
    )
}

fn rr3_render(a: &Rr3GenArgs, key_id: &str) -> Result<String, (String, ExitCode)> {
    let lines = rr3_body_lines(&a.body)?;
    let head = rr3_head(a, key_id);
    let full = if lines.is_empty() {
        head
    } else {
        format!("{head}{lines}\n")
    };
    let idx = rr3_index_parse(full.as_bytes(), &a.channel, &RR3_INDEX_HOSTS).map_err(rr3_fail)?;
    Ok(rr3_index_render(&idx))
}

/// index-gen：目标行文件 → 校验规范化 → 签名 → 签名与索引原子落盘。
pub(crate) fn rr3_cmd_index_gen(args: &[String]) -> Result<String, (String, ExitCode)> {
    let a = rr3_gen_args(args)?;
    let seed = io::rr3_read_seed(&a.key)?;
    let key_id = sign::rr3_hex_encode(&sign::rr3_key_id(&sign::rr3_pubkey(&seed)));
    let text = rr3_render(&a, &key_id)?;
    let sig = rr3_index_sign(text.as_bytes(), &seed);
    io::rr3_write_atomic(
        &a.sig_out,
        format!("{}\n", sign::rr3_hex_encode(&sig)).as_bytes(),
    )?;
    io::rr3_write_atomic(&a.out, text.as_bytes())?;
    let lines = text.lines().count();
    Ok(format!(
        "索引已写出：{}（channel={} serial={} key_id={key_id} 字节={} 行={lines}）\n签名已写出：{}",
        a.out.display(),
        a.channel,
        a.serial,
        text.len(),
        a.sig_out.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SEED: [u8; 32] = [9u8; 32];

    fn fixture(tag: &str, body: &str) -> (PathBuf, Vec<String>, PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rr3-index-gen-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("ota.key");
        std::fs::write(&key, format!("{}\n", sign::rr3_hex_encode(&SEED))).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let body_path = dir.join("body.txt");
        std::fs::write(&body_path, body).unwrap();
        let out = dir.join("index.txt");
        let sig = dir.join("index.sig");
        let args = vec![
            "--channel".into(),
            "stable".into(),
            "--serial".into(),
            "7".into(),
            "--generated-unix".into(),
            "1798600000".into(),
            "--min-supported".into(),
            "0.0.1".into(),
            "--key-file".into(),
            key.to_string_lossy().into_owned(),
            "--body".into(),
            body_path.to_string_lossy().into_owned(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--sig-out".into(),
            sig.to_string_lossy().into_owned(),
        ];
        (dir, args, out, sig, body_path)
    }

    #[test]
    fn gen_signs_and_roundtrips() {
        let body = "target rk3566 radxa-zero3 0.0.8 https://rockrobot3.spharx.cn/updates/rk3566/\n\
mirror rk3566 radxa-zero3 https://github.com/spharx/rock3-releases/releases/download/v0.0.8/\n\
pause host-distro host-distro manual\n\
withdraw pi4b pi4b-board 0.0.7";
        let (_dir, args, out, sig, _) = fixture("ok", body);
        rr3_cmd_index_gen(&args).expect("index-gen");
        let bytes = std::fs::read(&out).unwrap();
        let sig_text = std::fs::read_to_string(&sig).unwrap();
        let pubkey = sign::rr3_hex_encode(&sign::rr3_pubkey(&SEED));
        let idx = rr_ota::update_index::rr3_index_verify(
            &bytes,
            sig_text.trim(),
            &pubkey,
            "stable",
            &RR3_INDEX_HOSTS,
        )
        .expect("verify");
        assert_eq!(idx.serial, 7);
        assert_eq!(idx.targets.len(), 1);
        assert_eq!(idx.mirrors.len(), 1);
        assert_eq!(idx.pauses.len(), 1);
        assert_eq!(idx.withdraws.len(), 1);
    }

    #[test]
    fn gen_rejects_untrusted_host() {
        let body = "target rk3566 radxa-zero3 0.0.8 https://evil.example/updates/\n";
        let (_dir, args, out, sig, _) = fixture("badhost", body);
        let err = rr3_cmd_index_gen(&args).unwrap_err();
        assert!(
            err.0.contains("主机") || err.0.contains("https"),
            "{}",
            err.0
        );
        assert!(!out.exists() && !sig.exists());
    }

    #[test]
    fn gen_rejects_bad_flag() {
        let (_dir, mut args, _, _, _) = fixture("badflag", "");
        args.push("--unknown".into());
        args.push("x".into());
        let err = rr3_cmd_index_gen(&args).unwrap_err();
        assert_eq!(err.1, ExitCode::from(2));
    }
}

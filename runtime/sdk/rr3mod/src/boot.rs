// SPDX-License-Identifier: Apache-2.0
//! bootstrap 收敛序列 + config 路径解析单点（0.0.8 方案 §2.4）。
//!
//! 收敛序列（ADR-0017 裁定 1 序列的前四段）：读 RR3_MANIFEST →
//! [`Rr3BusClient::rr3_connect`]（连接/注册/起心跳，rr-bus 既有，含喂狗失败退出
//! 语义）→ [`load_config_text`] → parse_config。返回 `(BusHandle, C, config 路径)`
//! ——config 形状交还装配段（各模块 schema 不同），总线句柄是唯一公共产物，
//! config 路径供装配段"config 就绪"横幅点名实际读的文件（批802）。打印
//! "总线就绪: name=… task=…"一行（现行文案逐字保留）。
//!
//! HAL 选择 + 探活不进 bootstrap（归各模块 boot.rs，方案 §2.4 原文）；
//! SURFACE 启动自述也不进（裁定 3：自述留 main）。

use std::io::Read;

use rr_bus_api::Rr3BusClient;

use crate::{BusHandle, Rr3ModConfig, RR3_BOOT_FILE_MAX, RR3_MANIFEST_ENV};

/// 收敛序列（方案 §2.4）：装配段构造 [`Rr3ModConfig`] 调入；HAL 探活与
/// SURFACE 自述留在模块装配段（见模块头注）。第三元 = 实际读取的 config 路径
/// （env 覆盖或 manifest 同目录），路径解析仍只在 [`rr3_config_path`] 一处。
pub fn bootstrap<C>(cfg: Rr3ModConfig<C>) -> Result<(BusHandle, C, String), String> {
    let (manifest_path, manifest_text) = rr3_manifest_load()?;
    // 接入失败点名 manifest（批798）：身份/entry/注册拒因只含规则文案，
    // 而"哪份 manifest"只有这里知道——spawn 注入路径错或换档时先看这一行。
    let client = Rr3BusClient::rr3_connect(&manifest_text)
        .map_err(|e| format!("总线接入失败（manifest {manifest_path}）: {e}"))?;
    eprintln!(
        "总线就绪: name={} task={}",
        client.rr3_name(),
        client.rr3_task()
    );
    let (parsed, cfg_path) = rr3_cfg_parse(&cfg, &manifest_path)?;
    Ok((BusHandle { client }, parsed, cfg_path))
}

/// manifest 路径 env 裁决（单一读点）：未设 → 现行缺键文案；非 UTF-8 → 点名拒
/// （不误报缺键：坏值当未设会把排查引向「rrd 没注入」）。
fn rr3_manifest_env_of(raw: Option<std::ffi::OsString>) -> Result<String, String> {
    let Some(os) = raw else {
        return Err(format!(
            "缺环境变量 {RR3_MANIFEST_ENV}（rrd spawn 注入；直跑请指向 module.toml）"
        ));
    };
    os.into_string()
        .map_err(|_| format!("环境变量 {RR3_MANIFEST_ENV} 已设置但非 UTF-8（拒绝当未设）"))
}

/// 读 `RR3_MANIFEST` 指向的 manifest：缺键/读失败按现行文案点名。
fn rr3_manifest_load() -> Result<(String, String), String> {
    let manifest_path = rr3_manifest_env_of(std::env::var_os(RR3_MANIFEST_ENV))?;
    let manifest_text = rr3_read_boot_text(&manifest_path, "manifest")?;
    Ok((manifest_path, manifest_text))
}

/// 启动期文本带帽读尽（批812）：manifest 与 config 共用同一上界
/// [`RR3_BOOT_FILE_MAX`]——`RR3_*_CONFIG`/manifest 指错文件（日志/镜像）时在
/// 整读前按坏档拒，错路径不升级成内存峰值；读失败文案保持现行"读 <件> <path> 失败"。
fn rr3_read_boot_text(path: &str, what: &str) -> Result<String, String> {
    let f = rr_ipc::read::rr3_open_regular(std::path::Path::new(path))
        .map_err(|e| format!("读 {what} {path} 失败: {e}"))?;
    let mut bytes = Vec::new();
    f.take(RR3_BOOT_FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读 {what} {path} 失败: {e}"))?;
    if bytes.len() as u64 > RR3_BOOT_FILE_MAX {
        return Err(format!(
            "{what} {path} 过大（> 上限 {RR3_BOOT_FILE_MAX} 字节，按坏档拒读）"
        ));
    }
    String::from_utf8(bytes).map_err(|e| format!("{what} {path} 非 UTF-8: {e}"))
}

/// 配置装载与解析：路径投影 → 读文本 → 调用方解析器；路径随解析结果交回
/// （批802：装配段横幅点名实际读的文件）。
///
/// 解析拒绝也点名实际读的文件（批797）：值域拒因只含段/键名，而"哪个文件"
/// 只有这里知道——`RR3_*_CONFIG` 覆盖时，运维看退出行即可定位，不必再猜
/// manifest 同目录还是 env 指向的那份。
fn rr3_cfg_parse<C>(cfg: &Rr3ModConfig<C>, manifest_path: &str) -> Result<(C, String), String> {
    let path = rr3_config_path(cfg.config_env, manifest_path)?;
    let text = load_config_text(cfg.config_env, manifest_path)?;
    let parsed = (cfg.parse_config)(&text).map_err(|e| format!("config {path} 拒绝: {e}"))?;
    Ok((parsed, path))
}

/// config 路径解析单点（方案 §2.4）：`config_env` 设了读 env 路径；未设读
/// manifest 同目录 config.toml。读失败 Err（文案沿用现行形状：
/// "读 config {path} 失败: {e}"）。rr3-act / rr3-connect / rr3-power 三处逐字
/// 重复的路径解析随批0 单点化（模块侧随批1–批5 改调本函数）。
pub fn load_config_text(
    config_env: Option<&'static str>,
    manifest_path: &str,
) -> Result<String, String> {
    let path = rr3_config_path(config_env, manifest_path)?;
    rr3_read_boot_text(&path, "config")
}

/// config 路径投影（批N28 批3 扩展，与 [`load_config_text`] 同一解析单点）：
/// 返回解析出的 config 路径本身。sense 装配段「config 就绪: 来源={path}」回显
/// 消费——`parse_config` 是 fn 指针拿不到 path，投影是唯一不重复解析、不改
/// 逐字文案的通路（新增不改旧签名，power/connect 已落地面零返工）。
pub fn rr3_config_path(
    config_env: Option<&'static str>,
    manifest_path: &str,
) -> Result<String, String> {
    let Some(env) = config_env else {
        return Ok(rr3_cfg_default_path(manifest_path));
    };
    let Some(os) = std::env::var_os(env) else {
        return Ok(rr3_cfg_default_path(manifest_path));
    };
    os.into_string()
        .map_err(|_| format!("环境变量 {env} 已设置但非 UTF-8（拒绝当未设）"))
}

/// 缺省路径：manifest 同目录 config.toml（现行三模块逐字形状，
/// rr3-act composite `rr3_config_load` 同款）。
fn rr3_cfg_default_path(manifest_path: &str) -> String {
    std::path::Path::new(manifest_path)
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join("config.toml")
        .to_string_lossy()
        .into_owned()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{env_lock, rr3_tmp_dir};

    /// 方案 §2.8-1 用例一：env 覆盖优先（config_env 设了且 env 在，读 env 路径，
    /// 不碰 manifest 同目录）。
    #[test]
    fn load_cfg_env_mft_dir() {
        let _g = env_lock().lock().unwrap();
        let dir = rr3_tmp_dir("cfg-env");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("config.toml"), "from = \"dir\"\n").unwrap();
        let alt = dir.join("override.toml");
        std::fs::write(&alt, "from = \"env\"\n").unwrap();
        std::env::set_var("RR3MOD_TEST_CFG_ENV_A", &alt);
        let text =
            load_config_text(Some("RR3MOD_TEST_CFG_ENV_A"), manifest.to_str().unwrap()).unwrap();
        assert_eq!(text, "from = \"env\"\n", "env 路径覆盖 manifest 同目录");
        std::env::remove_var("RR3MOD_TEST_CFG_ENV_A");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 方案 §2.8-1 用例二：未设 env（None）走 manifest 同目录 config.toml。
    #[test]
    fn load_cfg_mft_dir() {
        let dir = rr3_tmp_dir("cfg-fallback");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("config.toml"), "from = \"dir\"\n").unwrap();
        let text = load_config_text(None, manifest.to_str().unwrap()).unwrap();
        assert_eq!(text, "from = \"dir\"\n", "缺省读 manifest 同目录");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 方案 §2.8-1 用例三：读失败文案点名路径（现行形状"读 config {path} 失败"；
    /// io error 尾巴是动态文案，按 repo 口径 contains 断言）。
    #[test]
    fn load_cfg_miss_names() {
        let err = load_config_text(None, "/nonexistent-rr3mod/manifest.toml").unwrap_err();
        assert!(err.starts_with("读 config "), "{err}");
        assert!(
            err.contains("/nonexistent-rr3mod/config.toml"),
            "文案须点名解析出的路径: {err}"
        );
    }

    /// 批812：启动期文本体量上界——误指大文件在读取处拒（不整读）；manifest 同帽。
    #[test]
    fn boot_file_cap() {
        let _g = env_lock().lock().unwrap();
        let dir = rr3_tmp_dir("cfg-cap");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"x\"\n").unwrap();
        let big = dir.join("big.toml");
        std::fs::write(&big, vec![b'a'; (crate::RR3_BOOT_FILE_MAX + 1) as usize]).unwrap();
        std::env::set_var("RR3MOD_TEST_CFG_CAP_ENV", &big);
        let e = load_config_text(Some("RR3MOD_TEST_CFG_CAP_ENV"), manifest.to_str().unwrap())
            .unwrap_err();
        assert!(e.contains("过大") && e.contains("big.toml"), "{e}");
        std::env::remove_var("RR3MOD_TEST_CFG_CAP_ENV");
        let e = rr3_read_boot_text(big.to_str().unwrap(), "manifest").unwrap_err();
        assert!(e.contains("过大") && e.contains("manifest"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// FIFO 当启动文本（manifest/config）：立即拒，不得在 open 阻塞启动线程。
    #[cfg(unix)]
    #[test]
    fn boot_fifo_rej() {
        let dir = rr3_tmp_dir("cfg-fifo");
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("config.toml");
        let ok = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            let p = fifo.to_string_lossy().into_owned();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(rr3_read_boot_text(&p, "config"));
            });
            let got = rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("FIFO 启动文本不得阻塞");
            let e = got.expect_err("FIFO 启动文本必须拒");
            assert!(e.contains("不是普通文件"), "{e}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 符号链接（指向普通文件）当启动文本：按形制拒，不得读穿到目标。
    #[cfg(unix)]
    #[test]
    fn boot_link_rej() {
        let dir = rr3_tmp_dir("cfg-link");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("real.toml");
        std::fs::write(&target, "a = 1\n").unwrap();
        let link = dir.join("link.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let e = rr3_read_boot_text(link.to_str().unwrap(), "config").unwrap_err();
        assert!(e.contains("不是普通文件"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 模块面 env 裁决（S49-218）：manifest/config 坏值点名 Err，不静默落缺省。
    #[test]
    fn boot_env_bad_named() {
        assert_eq!(
            rr3_config_path(None, "/m/module.toml").unwrap(),
            "/m/config.toml"
        );
        assert!(rr3_manifest_env_of(None)
            .unwrap_err()
            .contains("缺环境变量"));
        assert_eq!(
            rr3_manifest_env_of(Some("/m/module.toml".into())).unwrap(),
            "/m/module.toml"
        );
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let bad = OsString::from_vec(vec![0xff]);
            let e = rr3_manifest_env_of(Some(bad)).unwrap_err();
            assert!(
                e.contains(RR3_MANIFEST_ENV) && e.contains("非 UTF-8"),
                "{e}"
            );
            let _g = env_lock().lock().unwrap();
            std::env::set_var("RR3MOD_TEST_BAD_ENV", OsString::from_vec(vec![0xff]));
            let e = rr3_config_path(Some("RR3MOD_TEST_BAD_ENV"), "/m/module.toml").unwrap_err();
            std::env::remove_var("RR3MOD_TEST_BAD_ENV");
            assert!(
                e.contains("RR3MOD_TEST_BAD_ENV") && e.contains("非 UTF-8"),
                "{e}"
            );
        }
    }

    /// 批N28 批3：`rr3_config_path` 投影与 `load_config_text` 实读路径一致
    /// （缺省/env 覆盖两例）——投影单点漂移当场红。
    #[test]
    fn cfg_load_cfg_text() {
        let _g = env_lock().lock().unwrap();
        let dir = rr3_tmp_dir("cfg-proj");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("config.toml"), "from = \"dir\"\n").unwrap();
        // 缺省：投影 = manifest 同目录 config.toml（实读同路径）
        let p = rr3_config_path(None, manifest.to_str().unwrap()).unwrap();
        assert_eq!(p, dir.join("config.toml").to_string_lossy());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "from = \"dir\"\n");
        // env 覆盖：投影 = env 路径（实读同路径）
        let alt = dir.join("override.toml");
        std::fs::write(&alt, "from = \"env\"\n").unwrap();
        std::env::set_var("RR3MOD_TEST_CFG_ENV_P", &alt);
        let p = rr3_config_path(Some("RR3MOD_TEST_CFG_ENV_P"), manifest.to_str().unwrap()).unwrap();
        assert_eq!(p, alt.to_string_lossy());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "from = \"env\"\n");
        std::env::remove_var("RR3MOD_TEST_CFG_ENV_P");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 解析拒绝点名实际读的 config 文件（批797）：键级拒因在解析器里，文件
    /// 归属由 bootstrap 补——env 覆盖时尤其需要（否则只看到 "[rr3-x.y]"）。
    #[test]
    fn cfg_parse_err_names_path() {
        let dir = rr3_tmp_dir("cfg-rej");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("config.toml"), "bad = 1\n").unwrap();
        let cfg: Rr3ModConfig<()> = Rr3ModConfig {
            config_env: None,
            parse_config: |_| Err("坏值".to_string()),
        };
        let err = rr3_cfg_parse(&cfg, manifest.to_str().unwrap()).unwrap_err();
        assert!(err.starts_with("config "), "文案须以文件开头: {err}");
        assert!(
            err.contains("config.toml") && err.contains("坏值"),
            "须同时点名文件与拒因: {err}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 接入失败点名 manifest（批798）：身份/entry/注册拒因由总线层给出，
    /// 文件归属由 bootstrap 补；坏 manifest 在连 socket 前就失败，不触网。
    #[test]
    fn bootstrap_err_names_manifest() {
        let _g = env_lock().lock().unwrap();
        let dir = rr3_tmp_dir("mft-rej");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.toml");
        std::fs::write(&manifest, "[manifest]\nname = \"\"\n").unwrap();
        std::env::set_var(crate::RR3_MANIFEST_ENV, manifest.to_str().unwrap());
        let err = match bootstrap::<()>(Rr3ModConfig {
            config_env: None,
            parse_config: |_| Ok(()),
        }) {
            Err(e) => e,
            Ok(_) => panic!("坏 manifest 应失败"),
        };
        assert!(
            err.starts_with("总线接入失败（manifest ") && err.contains("manifest.toml"),
            "须点名 manifest 路径: {err}"
        );
        std::env::remove_var(crate::RR3_MANIFEST_ENV);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 方案 §2.8-3：缺 RR3_MANIFEST 错误文案逐字断言（现行形状）。
    #[test]
    fn bootstrap_errors_env() {
        let _g = env_lock().lock().unwrap();
        std::env::remove_var(crate::RR3_MANIFEST_ENV);
        // BusHandle 无 Debug（Rr3BusClient 不 derive），unwrap_err 用不了——match 取 Err
        let err = match bootstrap::<()>(Rr3ModConfig {
            config_env: None,
            parse_config: |_| Ok(()),
        }) {
            Err(e) => e,
            Ok(_) => panic!("缺 RR3_MANIFEST 应失败"),
        };
        assert_eq!(
            err, "缺环境变量 RR3_MANIFEST（rrd spawn 注入；直跑请指向 module.toml）",
            "缺 manifest 文案逐字（方案 §2.8-3）"
        );
    }
}

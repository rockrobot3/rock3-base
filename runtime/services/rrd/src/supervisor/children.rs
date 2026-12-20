// SPDX-License-Identifier: Apache-2.0
//! 监督器子进程表只读快照（S03-2）：boot 起的模块名 → 当前存活 pid 与启动装载的
//! manifest 内容哈希。supervisor 线程写（declare/spawned/gone），conn 握手线程读
//! （同名抢注 pid 核对 + 磁盘/线上 manifest 哈希对账）。表是进程级单例：一个 rrd
//! 进程只有一条 supervisor 生命。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// 一条 boot 模块的子进程快照：pid = None 表示监督器持有该名但当前没有存活子进程
/// （spawn 前/收尸后/起进程失败），此时任何同名注册都必须拒（防抢注窗口）。
#[derive(Debug, Clone)]
pub struct Rr3SupChild {
    pub pid: Option<u32>,
    pub manifest_path: PathBuf,
    pub manifest_sha256: String,
}

fn rr3_sup_children() -> &'static Mutex<BTreeMap<String, Rr3SupChild>> {
    static TABLE: OnceLock<Mutex<BTreeMap<String, Rr3SupChild>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// 登记 boot 计划持有该名（spawn 前调用）：记下启动装载时磁盘 manifest 的哈希，
/// pid 先置空——子进程起来前不允许任何同名注册。
pub(crate) fn rr3_sup_declare(name: &str, manifest_path: &Path, manifest_sha256: &str) {
    let mut g = crate::rr3_lock(rr3_sup_children());
    g.insert(
        name.to_string(),
        Rr3SupChild {
            pid: None,
            manifest_path: manifest_path.to_path_buf(),
            manifest_sha256: manifest_sha256.to_string(),
        },
    );
}

/// spawn 期间持子进程表锁：子进程可能瞬间连上并注册，pid 必须在锁内写入，
/// 否则注册线程会看到 pid=None 把真子进程误判为抢注。
pub(crate) fn rr3_sup_lock() -> MutexGuard<'static, BTreeMap<String, Rr3SupChild>> {
    crate::rr3_lock(rr3_sup_children())
}

/// 持 [`rr3_sup_lock`] 时写入 spawn 成功的 pid（此后只有这个 pid 能以该名注册）。
pub(crate) fn rr3_sup_pid_put(g: &mut BTreeMap<String, Rr3SupChild>, name: &str, pid: u32) {
    if let Some(meta) = g.get_mut(name) {
        meta.pid = Some(pid);
    }
}

/// 子进程离场（收尸/杀旧/起进程失败）：清 pid 但保留名字所有权，重起窗口也不放行
/// 外来同名注册。
pub(crate) fn rr3_sup_child_gone(name: &str) {
    let mut g = crate::rr3_lock(rr3_sup_children());
    if let Some(meta) = g.get_mut(name) {
        meta.pid = None;
    }
}

/// 查一条 boot 模块快照（名字不在表内 = 非 boot 模块，返回 None）。
pub fn rr3_sup_child_lookup(name: &str) -> Option<Rr3SupChild> {
    crate::rr3_lock(rr3_sup_children()).get(name).cloned()
}

/// 注册身份核对（S03-2）：boot 模块必须由监督器当前记录的子进程 pid 注册，且线上
/// manifest 文本哈希必须等于启动装载时从磁盘读到的哈希。名字不在表内（外来模块）
/// 放行——rrd 不 spawn 它，同名抢注只可能针对 boot 模块。
pub fn rr3_sup_child_verify(name: &str, peer_pid: u32, wire_text: &str) -> Result<(), String> {
    let Some(meta) = rr3_sup_child_lookup(name) else {
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    rr3_sup_verify_pid(name, &meta, peer_pid)?;
    #[cfg(not(target_os = "linux"))]
    let _ = peer_pid;
    let wire_sha = super::job::rr3_manifest_sha(wire_text)
        .ok_or_else(|| format!("拒绝注册 {name}：线上 manifest 无法解析，不能做内容哈希对账"))?;
    if meta.manifest_sha256.is_empty() || wire_sha != meta.manifest_sha256 {
        return Err(format!(
            "拒绝注册 {name}：线上 manifest 内容哈希 {wire_sha} 与磁盘 manifest {} 的启动装载哈希 {} 不一致",
            meta.manifest_path.display(),
            meta.manifest_sha256
        ));
    }
    Ok(())
}

/// pid 核对（Linux SO_PEERCRED 给出对端 pid）：未存活或与监督器子进程不符即拒。
#[cfg(target_os = "linux")]
fn rr3_sup_verify_pid(name: &str, meta: &Rr3SupChild, peer_pid: u32) -> Result<(), String> {
    let Some(pid) = meta.pid else {
        return Err(format!(
            "拒绝注册 {name}：监督器当前无存活子进程（对端 pid={peer_pid}），禁止同名抢注"
        ));
    };
    if pid != peer_pid {
        return Err(format!(
            "拒绝注册 {name}：对端 pid={peer_pid} 与监督器子进程 pid={pid} 不符，禁止同名抢注"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declare_verify_and_gone() {
        let tag = format!("rr3-child-test-{}", std::process::id());
        let path = std::env::temp_dir().join(format!("{tag}.toml"));
        let text = "[manifest]\nname = \"x\"\n";
        std::fs::write(&path, text).expect("写测试 manifest");
        let sha = crate::supervisor::job::rr3_manifest_sha(text).expect("规范化哈希");
        rr3_sup_declare(&tag, &path, &sha);
        assert!(rr3_sup_child_lookup(&tag).is_some());
        // spawn 前 pid 为空 → 拒
        let e = rr3_sup_child_verify(&tag, 1, text).expect_err("未存活必须拒");
        assert!(e.contains("无存活子进程"), "{e}");
        rr3_sup_pid_put(&mut rr3_sup_lock(), &tag, 4242);
        // 非子进程 pid → 拒
        let e = rr3_sup_child_verify(&tag, 1, text).expect_err("pid 不符必须拒");
        assert!(e.contains("pid") && e.contains("抢注"), "{e}");
        // 子进程 pid + 原文 → 放行
        assert!(rr3_sup_child_verify(&tag, 4242, text).is_ok());
        // 排版/注释变化不算篡改（规范化后同哈希）
        assert!(rr3_sup_child_verify(&tag, 4242, &format!("# c\n{text}")).is_ok());
        // 语义字段被改 → 拒
        let e = rr3_sup_child_verify(&tag, 4242, "[manifest]\nname = \"y\"\n")
            .expect_err("哈希不符必须拒");
        assert!(e.contains("哈希"), "{e}");
        // 收尸后 pid 清空 → 再拒
        rr3_sup_child_gone(&tag);
        assert!(rr3_sup_child_verify(&tag, 4242, text).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn foreign_name_passes() {
        let name = format!("rr3-foreign-{}", std::process::id());
        assert!(
            rr3_sup_child_verify(&name, 0, "any text").is_ok(),
            "非 boot 模块不做子进程表核对"
        );
    }
}

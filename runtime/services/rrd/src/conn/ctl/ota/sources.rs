// SPDX-License-Identifier: Apache-2.0
//! 分发源契约（U4′ / §0.23.2 预埋）：`deploy/sources.toml` 解析与启动前校验。
//! 0.0.8 只做配置解析与占位（未配置即不用、不发请求、不做部署）；`kind=server`
//! 为 0.0.9 预留（`status=reserved`，不进可用集，声明为可用即点名拒）。

use std::collections::BTreeSet;
use std::path::Path;

use super::{rr3_ota_err, Rr3OtaRes};

const RR3_SOURCES_FILE: &str = "deploy/sources.toml";
const RR3_SOURCES_MAX: u64 = 32 * 1024;
const RR3_SOURCE_KINDS: [&str; 3] = ["github_pages", "release", "server"];
const RR3_SOURCE_CHANNELS: [&str; 2] = ["stable", "edge"];

/// 可用源（0.0.8 可消费面：github_pages/release，declared）；server 预留不进表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rr3Source {
    pub id: String,
    pub kind: String,
    pub host: String,
    pub base_url: String,
}

/// 官方域占位（0.0.9 实装面；0.0.8 只校验占位形制）。
struct Rr3Server {
    domain: String,
    base_path: String,
}

/// `ctl.ota_check` 前校验：契约缺文件即跳过（未配置即不用）；在册则 fail-closed 校验。
pub(super) fn rr3_sources_guard(dir: Option<&Path>) -> Rr3OtaRes<()> {
    let Some(dir) = dir else {
        return Err(rr3_ota_err("契约目录不可得，无法校验 sources.toml"));
    };
    let path = dir.join(RR3_SOURCES_FILE);
    if !path.exists() {
        return Ok(());
    }
    let text = rr_ipc::read::rr3_text_read(&path, RR3_SOURCES_MAX)
        .map_err(|e| rr3_ota_err(format!("读 {} 失败：{e}", path.display())))?;
    rr3_sources_parse(&text).map(|_| ()).map_err(rr3_ota_err)
}

/// 解析并校验 `sources.toml`，返回 0.0.8 可用源（kind=server 预留不进表）。
pub(super) fn rr3_sources_parse(text: &str) -> Result<Vec<Rr3Source>, String> {
    let root: toml::Value =
        toml::from_str(text).map_err(|e| format!("sources.toml 解析失败：{e}"))?;
    rr3_sources_head(&root)?;
    let server = rr3_sources_server(&root)?;
    let rows = root
        .get("source")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "sources.toml 缺 [[source]]".to_string())?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut kinds = BTreeSet::new();
    for row in rows {
        let id = rr3_source_id(row)?;
        if !seen.insert(id.clone()) {
            return Err(format!("sources.toml source id 重复：{id}"));
        }
        if let Some(src) = rr3_source_row(row, &server)? {
            kinds.insert(src.kind.clone());
            out.push(src);
        }
    }
    rr3_sources_layers(&kinds)?;
    Ok(out)
}

/// 头部形制：schema_version=1 / schema="sources" / kinds 恰为封闭三值。
fn rr3_sources_head(root: &toml::Value) -> Result<(), String> {
    let shape = (
        root.get("schema_version").and_then(toml::Value::as_integer),
        root.get("schema").and_then(toml::Value::as_str),
    ) == (Some(1), Some("sources"));
    if !shape {
        return Err("sources.toml schema_version/schema 不符".to_string());
    }
    let kinds = root
        .get("kinds")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "sources.toml 缺 kinds".to_string())?;
    let got: BTreeSet<&str> = kinds.iter().filter_map(toml::Value::as_str).collect();
    let want: BTreeSet<&str> = RR3_SOURCE_KINDS.iter().copied().collect();
    if got != want || kinds.len() != RR3_SOURCE_KINDS.len() {
        return Err(format!("sources.toml kinds 须为封闭三值: {kinds:?}"));
    }
    Ok(())
}

/// `[server]` 占位形制：domain/base_path/status=reserved/proxy_redirect=off/tls/alerts。
fn rr3_sources_server(root: &toml::Value) -> Result<Rr3Server, String> {
    let srv = root
        .get("server")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| "sources.toml 缺 [server] 占位".to_string())?;
    let domain = srv
        .get("domain")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "sources.toml [server].domain 须非空字符串".to_string())?;
    let base_path = srv
        .get("base_path")
        .and_then(toml::Value::as_str)
        .filter(|s| s.starts_with('/') && s.ends_with('/'))
        .ok_or_else(|| "sources.toml [server].base_path 须以 / 起止".to_string())?;
    let status = srv.get("status").and_then(toml::Value::as_str);
    let redirect = srv.get("proxy_redirect").and_then(toml::Value::as_str);
    if status != Some("reserved") || redirect != Some("off") {
        return Err(
            "sources.toml [server] 须 status=reserved 且 proxy_redirect=off（0.0.9 预留）"
                .to_string(),
        );
    }
    for key in ["tls", "alerts"] {
        let arr = srv.get(key).and_then(toml::Value::as_array);
        let ok = arr.is_some_and(|a| {
            !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        });
        if !ok {
            return Err(format!("sources.toml [server].{key} 须非空字符串数组"));
        }
    }
    Ok(Rr3Server {
        domain: domain.to_string(),
        base_path: base_path.to_string(),
    })
}

/// 源 id：小写词干 `[a-z0-9][a-z0-9._-]{0,31}`。
fn rr3_source_id(row: &toml::Value) -> Result<String, String> {
    let id = row.get("id").and_then(toml::Value::as_str).unwrap_or("");
    let ok = !id.is_empty()
        && id.len() <= 32
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c));
    if ok {
        return Ok(id.to_string());
    }
    Err(format!("sources.toml source id 非法：{id:?}"))
}

/// 单源行：kind/host/base_url/channels/status 形制裁决；server 预留回 None。
fn rr3_source_row(row: &toml::Value, server: &Rr3Server) -> Result<Option<Rr3Source>, String> {
    let id = rr3_source_id(row)?;
    let kind = row.get("kind").and_then(toml::Value::as_str).unwrap_or("");
    if !RR3_SOURCE_KINDS.contains(&kind) {
        return Err(format!("sources.toml source {id} kind 非法：{kind:?}"));
    }
    let host = row.get("host").and_then(toml::Value::as_str).unwrap_or("");
    let base = row
        .get("base_url")
        .and_then(toml::Value::as_str)
        .unwrap_or("");
    if host.is_empty() || !base.starts_with(&format!("https://{host}/")) {
        return Err(format!("sources.toml source {id} host/base_url 不匹配"));
    }
    rr3_source_channels(row, &id)?;
    if kind == "server" {
        return rr3_source_reserved(row, server, &id, host, base);
    }
    if row.get("status").and_then(toml::Value::as_str) != Some("declared") {
        return Err(format!("sources.toml source {id} status 须 declared"));
    }
    Ok(Some(Rr3Source {
        id,
        kind: kind.to_string(),
        host: host.to_string(),
        base_url: base.to_string(),
    }))
}

/// channels：非空数组且成员全在通道词表（stable/edge）。
fn rr3_source_channels(row: &toml::Value, id: &str) -> Result<(), String> {
    let arr = row
        .get("channels")
        .and_then(toml::Value::as_array)
        .filter(|a| !a.is_empty());
    let ok = arr.is_some_and(|a| {
        a.iter()
            .all(|v| v.as_str().is_some_and(|s| RR3_SOURCE_CHANNELS.contains(&s)))
    });
    if ok {
        return Ok(());
    }
    Err(format!("sources.toml source {id} channels 须非空且在册"))
}

/// server 源行：必须 reserved 且对齐 `[server]` 占位（0.0.8 不实装/不发请求）。
fn rr3_source_reserved(
    row: &toml::Value,
    server: &Rr3Server,
    id: &str,
    host: &str,
    base: &str,
) -> Result<Option<Rr3Source>, String> {
    let prefix = format!("https://{}{}", server.domain, server.base_path);
    let ok = row.get("status").and_then(toml::Value::as_str) == Some("reserved")
        && host == server.domain
        && base.starts_with(&prefix);
    if !ok {
        return Err(format!(
            "sources.toml source {id} kind=server 为 0.0.9 预留（须 status=reserved 且对齐 [server] 占位）"
        ));
    }
    Ok(None)
}

/// 分层硬规则：可用源须同时具备 github_pages（主制品面）与 release（回退面）。
fn rr3_sources_layers(kinds: &BTreeSet<String>) -> Result<(), String> {
    let ok = kinds.contains("github_pages") && kinds.contains("release");
    if ok {
        return Ok(());
    }
    Err(format!(
        "sources.toml 可用源缺 github_pages/release 任一面：{kinds:?}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = include_str!("../../../../../../../../rock3-contracts/deploy/sources.toml");

    /// 仓内真契约可解析：可用源三件，server 预留不进可用集。
    #[test]
    fn real_contract_parses() {
        let rows = rr3_sources_parse(REAL).unwrap();
        let ids: Vec<&str> = rows.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["github-pages", "github-release", "atomgit-release"]);
        assert!(
            rows.iter().all(|s| s.kind != "server"),
            "server 不得进可用集"
        );
        assert_eq!(rows[0].kind, "github_pages");
        assert_eq!(rows[0].host, "rockrobot3.github.io");
    }

    /// server 预留面：声明为可用即点名拒（0.0.8 不实装/不发请求）。
    #[test]
    fn server_declared_rejected() {
        let bad = REAL.replace(
            "kind = \"server\"\nhost = \"rockrobot3.spharx.cn\"\nbase_url = \"https://rockrobot3.spharx.cn/git/releases/\"\nchannels = [\"stable\", \"edge\"]\nstatus = \"reserved\"",
            "kind = \"server\"\nhost = \"rockrobot3.spharx.cn\"\nbase_url = \"https://rockrobot3.spharx.cn/git/releases/\"\nchannels = [\"stable\", \"edge\"]\nstatus = \"declared\"",
        );
        assert!(bad != REAL, "夹具替换应命中");
        let e = rr3_sources_parse(&bad).unwrap_err();
        assert!(e.contains("0.0.9 预留"), "{e}");
    }

    /// 头部/通道/重复 id 负例逐条点名。
    #[test]
    fn grammar_rejects() {
        let e = rr3_sources_parse("schema_version = 2\nschema = \"sources\"\n").unwrap_err();
        assert!(e.contains("schema_version"), "{e}");
        let bad = REAL.replace("channels = [\"stable\", \"edge\"]", "channels = [\"beta\"]");
        assert!(rr3_sources_parse(&bad).is_err());
        let dup = REAL.replace("id = \"atomgit-release\"", "id = \"github-release\"");
        assert!(rr3_sources_parse(&dup).unwrap_err().contains("重复"));
        let host = REAL.replace("host = \"github.com\"", "host = \"github.com.evil\"");
        assert!(rr3_sources_parse(&host).is_err());
    }

    /// 契约缺文件即跳过（未配置即不用）；坏文件 fail-closed；真契约通过。
    #[test]
    fn guard_absent_and_bad() {
        assert!(rr3_sources_guard(None).is_err(), "契约目录不可得应拒");
        let dir = std::env::temp_dir().join(format!("rr3-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("deploy")).unwrap();
        assert!(rr3_sources_guard(Some(&dir)).is_ok(), "缺文件即跳过");
        std::fs::write(dir.join(RR3_SOURCES_FILE), "schema = \"bad\"\n").unwrap();
        assert!(rr3_sources_guard(Some(&dir)).is_err(), "坏契约 fail-closed");
        std::fs::write(dir.join(RR3_SOURCES_FILE), REAL).unwrap();
        assert!(rr3_sources_guard(Some(&dir)).is_ok(), "真契约通过");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

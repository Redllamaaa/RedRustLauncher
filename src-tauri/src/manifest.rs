//! The published server manifest: parsing, validation, conditional fetch.
//!
//! The manifest is untrusted input (it comes over the network), so every path
//! and URL in it is validated before anything touches the disk.

use std::path::{Component, Path};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub minecraft: String,
    pub fabric_loader: String,
    pub server: String,
    #[serde(default)]
    pub mods: Vec<ModEntry>,
    #[serde(default)]
    pub configs: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModEntry {
    pub id: String,
    pub file: String,
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEntry {
    pub path: String,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("manifest is not valid JSON: {0}")]
    Parse(String),
    #[error("unsupported manifest schema {0} (this launcher understands {SCHEMA})")]
    Schema(u32),
    #[error("manifest field `{0}` is empty")]
    Empty(&'static str),
    #[error("unsafe mod file name {0:?}")]
    BadFileName(String),
    #[error("unsafe config path {0:?} (must be a relative path under config/)")]
    BadConfigPath(String),
    #[error("URL for {0} must be https")]
    NotHttps(String),
    #[error("bad sha256 for {0} (need 64 lowercase hex characters)")]
    BadHash(String),
    #[error("duplicate entry {0:?}")]
    Duplicate(String),
    #[error("manifest request failed: HTTP {0}")]
    Http(u16),
    #[error("network error fetching manifest: {0}")]
    Network(String),
}

impl Manifest {
    /// Parse and validate in one step; nothing unvalidated escapes this module.
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        let m: Manifest =
            serde_json::from_str(json).map_err(|e| ManifestError::Parse(e.to_string()))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema != SCHEMA {
            return Err(ManifestError::Schema(self.schema));
        }
        for (name, v) in [
            ("minecraft", &self.minecraft),
            ("fabric_loader", &self.fabric_loader),
            ("server", &self.server),
        ] {
            if v.trim().is_empty() {
                return Err(ManifestError::Empty(name));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for m in &self.mods {
            if !safe_mod_file(&m.file) {
                return Err(ManifestError::BadFileName(m.file.clone()));
            }
            check_remote(&m.file, &m.url, &m.sha256)?;
            if !seen.insert(format!("mod:{}", m.file)) {
                return Err(ManifestError::Duplicate(m.file.clone()));
            }
            if !seen.insert(format!("id:{}", m.id)) {
                return Err(ManifestError::Duplicate(m.id.clone()));
            }
        }
        for c in &self.configs {
            if !safe_config_path(&c.path) {
                return Err(ManifestError::BadConfigPath(c.path.clone()));
            }
            check_remote(&c.path, &c.url, &c.sha256)?;
            if !seen.insert(format!("cfg:{}", c.path)) {
                return Err(ManifestError::Duplicate(c.path.clone()));
            }
        }
        Ok(())
    }
}

fn check_remote(what: &str, url: &str, sha256: &str) -> Result<(), ManifestError> {
    if !url.starts_with("https://") {
        return Err(ManifestError::NotHttps(what.to_owned()));
    }
    let ok = sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !ok {
        return Err(ManifestError::BadHash(what.to_owned()));
    }
    Ok(())
}

/// A bare `.jar` file name: no separators, no `..`, no drive letters, no NUL.
pub fn safe_mod_file(name: &str) -> bool {
    name.ends_with(".jar")
        && !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

/// A relative path under `config/` made only of normal components.
pub fn safe_config_path(path: &str) -> bool {
    if path.contains(['\\', ':']) || path.chars().any(char::is_control) {
        return false;
    }
    let p = Path::new(path);
    let mut comps = p.components();
    comps.next() == Some(Component::Normal("config".as_ref()))
        && comps.clone().next().is_some()
        && comps.all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Fresh {
        manifest: Manifest,
        etag: Option<String>,
    },
}

/// Pure half of the fetch: turn a response into a result.
pub fn interpret_response(
    status: u16,
    etag: Option<String>,
    body: &str,
) -> Result<Fetched, ManifestError> {
    match status {
        304 => Ok(Fetched::NotModified),
        200 => Ok(Fetched::Fresh {
            manifest: Manifest::parse(body)?,
            etag,
        }),
        other => Err(ManifestError::Http(other)),
    }
}

/// Fetch the manifest, sending `If-None-Match` when we have a previous ETag.
pub async fn fetch(
    client: &Client,
    url: &str,
    prev_etag: Option<&str>,
) -> Result<Fetched, ManifestError> {
    let net = |e: reqwest::Error| ManifestError::Network(e.without_url().to_string());
    let mut req = client.get(url);
    if let Some(e) = prev_etag {
        req = req.header(reqwest::header::IF_NONE_MATCH, e);
    }
    let resp = req.send().await.map_err(net)?;
    let status = resp.status().as_u16();
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = resp.text().await.map_err(net)?;
    interpret_response(status, etag, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn with_mod(file: &str, url: &str, sha: &str) -> String {
        // json! escapes backslashes and control characters for us.
        serde_json::json!({
            "schema": 1, "minecraft": "26.3", "fabric_loader": "0.20.1", "server": "s:25565",
            "mods": [{ "id": "a", "file": file, "url": url, "sha256": sha }],
        })
        .to_string()
    }

    fn with_config(path: &str) -> String {
        serde_json::json!({
            "schema": 1, "minecraft": "26.3", "fabric_loader": "0.20.1", "server": "s:25565",
            "configs": [{ "path": path, "url": "https://x/y", "sha256": H }],
        })
        .to_string()
    }

    #[test]
    fn valid_manifest_parses_with_defaults() {
        let m = Manifest::parse(&with_mod("a.jar", "https://x/a.jar", H)).unwrap();
        assert_eq!(m.mods.len(), 1);
        assert!(m.configs.is_empty());
        let c = Manifest::parse(&with_config("config/a/b.toml")).unwrap();
        assert!(!c.configs[0].overwrite);
    }

    #[test]
    fn traversal_and_odd_file_names_are_rejected() {
        for bad in [
            "../a.jar",
            "a/b.jar",
            "a\\b.jar",
            "..",
            "",
            "C:evil.jar",
            "a\u{8}.jar",
            "a\n.jar",
            "a\0.jar",
            "a.txt",
        ] {
            let r = Manifest::parse(&with_mod(bad, "https://x/a.jar", H));
            assert!(
                matches!(r, Err(ManifestError::BadFileName(_))),
                "{bad:?} -> {r:?}"
            );
        }
    }

    #[test]
    fn config_paths_must_stay_under_config() {
        for bad in [
            "../x",
            "config/../../x",
            "/etc/passwd",
            "mods/a.toml",
            "config",
            "config/",
            "config\\a",
            "other/config/a",
            "config/a\nb",
            "config/a\u{8}b",
        ] {
            let r = Manifest::parse(&with_config(bad));
            assert!(
                matches!(r, Err(ManifestError::BadConfigPath(_))),
                "{bad:?} -> {r:?}"
            );
        }
    }

    #[test]
    fn urls_and_hashes_are_checked() {
        assert!(matches!(
            Manifest::parse(&with_mod("a.jar", "http://x/a.jar", H)),
            Err(ManifestError::NotHttps(_))
        ));
        for bad in ["", "abc", &H.to_uppercase(), &H[..63]] {
            assert!(matches!(
                Manifest::parse(&with_mod("a.jar", "https://x/a.jar", bad)),
                Err(ManifestError::BadHash(_))
            ));
        }
    }

    #[test]
    fn schema_empty_fields_and_duplicates() {
        let base = r#"{"schema":2,"minecraft":"26.3","fabric_loader":"1","server":"s"}"#;
        assert_eq!(Manifest::parse(base), Err(ManifestError::Schema(2)));
        let empty = r#"{"schema":1,"minecraft":"","fabric_loader":"1","server":"s"}"#;
        assert_eq!(
            Manifest::parse(empty),
            Err(ManifestError::Empty("minecraft"))
        );
        let dup = format!(
            r#"{{"schema":1,"minecraft":"26.3","fabric_loader":"1","server":"s","mods":[
            {{"id":"a","file":"a.jar","url":"https://x/a","sha256":"{H}"}},
            {{"id":"b","file":"a.jar","url":"https://x/a","sha256":"{H}"}}]}}"#
        );
        assert!(matches!(
            Manifest::parse(&dup),
            Err(ManifestError::Duplicate(_))
        ));
        assert!(matches!(
            Manifest::parse("nope"),
            Err(ManifestError::Parse(_))
        ));
    }

    #[test]
    fn response_interpretation() {
        let body = with_mod("a.jar", "https://x/a.jar", H);
        assert_eq!(interpret_response(304, None, ""), Ok(Fetched::NotModified));
        match interpret_response(200, Some("\"v1\"".into()), &body) {
            Ok(Fetched::Fresh { etag, .. }) => assert_eq!(etag.as_deref(), Some("\"v1\"")),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            interpret_response(404, None, ""),
            Err(ManifestError::Http(404))
        );
        assert!(matches!(
            interpret_response(200, None, "{}"),
            Err(ManifestError::Parse(_))
        ));
    }
}

//! Fabric loader profile: fetch it from Fabric meta, merge it onto the vanilla
//! version JSON, and install its libraries through the download engine.
//!
//! The merged `VersionJson` keeps vanilla's id, so the client jar, `--version`
//! and assets still key off vanilla, while the main class becomes Knot.
//!
//! Fabric libraries are Maven coordinates plus a base URL. Most carry hashes;
//! `fabric-loader` itself carries none, so its `.sha1` is fetched from Maven
//! once and written into the cached profile (warm launches then need no network).

use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::download::{download_all, DownloadError, Hash, Job, Progress, DEFAULT_CONCURRENCY};
use crate::paths::Paths;
use crate::state::State;
use crate::version::{Arg, Arguments, Artifact, Library, VersionJson};

pub const META_BASE: &str = "https://meta.fabricmc.net/v2/versions/loader";

#[derive(Debug, Error)]
pub enum FabricError {
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("Fabric loader {loader} doesn't exist for Minecraft {mc} (Fabric meta says {status})")]
    NotPublished {
        mc: String,
        loader: String,
        status: u16,
    },
    #[error("unsafe or malformed Maven coordinate: {0:?}")]
    BadCoordinate(String),
    #[error("bad data from Fabric: {0}")]
    Parse(String),
    #[error("library {0} has no checksum")]
    MissingHash(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("{path}: {msg}")]
    Io { path: String, msg: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FabricLib {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

impl FabricLib {
    fn hash(&self) -> Option<Hash> {
        match (&self.sha256, &self.sha1) {
            (Some(h), _) => Some(Hash::Sha256(h.to_ascii_lowercase())),
            (None, Some(h)) => Some(Hash::Sha1(h.to_ascii_lowercase())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FabricProfile {
    pub id: String,
    pub inherits_from: String,
    pub main_class: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    pub libraries: Vec<FabricLib>,
}

pub fn profile_url(mc: &str, loader: &str) -> String {
    format!("{META_BASE}/{mc}/{loader}/profile/json")
}

pub fn parse_profile(json: &str) -> Result<FabricProfile, FabricError> {
    serde_json::from_str(json).map_err(|e| FabricError::Parse(e.to_string()))
}

/// `group:artifact:version[:classifier]` to the repository-relative jar path.
/// Every part must be plain, so a hostile profile can't escape the libraries dir.
pub fn maven_path(coord: &str) -> Result<String, FabricError> {
    let bad = || FabricError::BadCoordinate(coord.to_owned());
    let plain = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.contains("..")
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    };
    let parts: Vec<&str> = coord.split(':').collect();
    if !(3..=4).contains(&parts.len()) || !parts.iter().all(|p| plain(p)) {
        return Err(bad());
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = parts.get(3).map(|c| format!("-{c}")).unwrap_or_default();
    Ok(format!(
        "{}/{artifact}/{version}/{artifact}-{version}{classifier}.jar",
        group.replace('.', "/")
    ))
}

fn lib_url(l: &FabricLib) -> Result<String, FabricError> {
    if !l.url.starts_with("https://") {
        return Err(FabricError::Parse(format!(
            "non-https repository {}",
            l.url
        )));
    }
    let base = l.url.trim_end_matches('/');
    Ok(format!("{base}/{}", maven_path(&l.name)?))
}

/// `group:artifact[:classifier]`, the identity used to let a child library
/// replace a parent one.
fn ga(name: &str) -> String {
    let mut p = name.split(':');
    let (g, a) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
    let classifier = p.nth(1).map(|c| format!(":{c}")).unwrap_or_default();
    format!("{g}:{a}{classifier}")
}

/// Fabric libraries first, then vanilla's that Fabric doesn't replace; main
/// class from Fabric; arguments appended after vanilla's.
pub fn merge(vanilla: &VersionJson, fab: &FabricProfile) -> Result<VersionJson, FabricError> {
    if fab.inherits_from != vanilla.id {
        return Err(FabricError::Parse(format!(
            "profile is for Minecraft {}, not {}",
            fab.inherits_from, vanilla.id
        )));
    }
    let mut libraries = Vec::new();
    for l in &fab.libraries {
        let path = maven_path(&l.name)?;
        libraries.push(Library {
            name: l.name.clone(),
            downloads: crate::version::LibraryDownloads {
                artifact: Artifact {
                    path,
                    sha1: l.sha1.clone().unwrap_or_default(),
                    size: l.size.unwrap_or(0),
                    url: lib_url(l)?,
                },
            },
            rules: Vec::new(),
        });
    }
    let replaced: std::collections::HashSet<String> =
        libraries.iter().map(|l| ga(&l.name)).collect();
    libraries.extend(
        vanilla
            .libraries
            .iter()
            .filter(|l| !replaced.contains(&ga(&l.name)))
            .cloned(),
    );

    let extra: Arguments = if fab.arguments.is_null() {
        serde_json::from_value(serde_json::json!({}))
    } else {
        serde_json::from_value(fab.arguments.clone())
    }
    .map_err(|e| FabricError::Parse(e.to_string()))?;
    let cat = |a: &[Arg], b: &[Arg]| a.iter().chain(b).cloned().collect::<Vec<_>>();

    let mut m = vanilla.clone();
    m.main_class = fab.main_class.clone();
    m.libraries = libraries;
    m.arguments.jvm = cat(&vanilla.arguments.jvm, &extra.jvm);
    m.arguments.game = cat(&vanilla.arguments.game, &extra.game);
    Ok(m)
}

/// Download jobs for the profile's libraries. Fails if any lacks a checksum.
pub fn jobs_for(fab: &FabricProfile, paths: &Paths) -> Result<Vec<Job>, FabricError> {
    fab.libraries
        .iter()
        .map(|l| {
            let rel = maven_path(&l.name)?;
            Ok(Job {
                key: format!("lib/{rel}"),
                url: lib_url(l)?,
                dest: paths.libraries().join(&rel),
                hash: l
                    .hash()
                    .ok_or_else(|| FabricError::MissingHash(l.name.clone()))?,
            })
        })
        .collect()
}

pub fn profile_path(paths: &Paths, mc: &str, loader: &str) -> PathBuf {
    let id = format!("fabric-loader-{loader}-{mc}");
    paths.versions().join(&id).join(format!("{id}.json"))
}

fn io_err(path: &Path, e: impl std::fmt::Display) -> FabricError {
    FabricError::Io {
        path: path.display().to_string(),
        msg: e.to_string(),
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), FabricError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    }
    let tmp = path.with_extension("json.part");
    std::fs::write(&tmp, text).map_err(|e| io_err(&tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| io_err(path, e))
}

async fn get_text(client: &Client, url: &str) -> Result<(u16, String), FabricError> {
    let net = |e: reqwest::Error| FabricError::Network(e.without_url().to_string());
    let r = client.get(url).send().await.map_err(net)?;
    let status = r.status().as_u16();
    Ok((status, r.text().await.map_err(net)?))
}

/// Install Fabric `loader` for the already-installed `vanilla` and return the
/// merged version JSON to launch. Warm launches read the cached profile and
/// touch no network. `refresh` re-fetches the profile.
pub async fn install_fabric(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    vanilla: &VersionJson,
    loader: &str,
    refresh: bool,
    progress: Option<&Progress>,
) -> Result<VersionJson, FabricError> {
    let cache = profile_path(paths, &vanilla.id, loader);
    let mut profile = match std::fs::read_to_string(&cache) {
        Ok(text) if !refresh => parse_profile(&text)?,
        _ => {
            let (status, body) = get_text(client, &profile_url(&vanilla.id, loader)).await?;
            if status != 200 {
                return Err(FabricError::NotPublished {
                    mc: vanilla.id.clone(),
                    loader: loader.to_owned(),
                    status,
                });
            }
            let p = parse_profile(&body)?;
            write_atomic(&cache, &body)?;
            p
        }
    };

    // fabric-loader ships without a hash; Maven publishes `<jar>.sha1` next to it.
    // ponytail: trusts Maven over TLS for that one hash; pin it in the manifest if that matters
    let mut resolved = false;
    for l in profile
        .libraries
        .iter_mut()
        .filter(|l| l.sha1.is_none() && l.sha256.is_none())
    {
        let (status, body) = get_text(client, &format!("{}.sha1", lib_url(l)?)).await?;
        let sha = body.split_whitespace().next().unwrap_or("");
        if status != 200 || sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(FabricError::MissingHash(l.name.clone()));
        }
        l.sha1 = Some(sha.to_ascii_lowercase());
        resolved = true;
    }
    if resolved {
        let text = serde_json::to_string_pretty(&profile)
            .map_err(|e| FabricError::Parse(e.to_string()))?;
        write_atomic(&cache, &text)?;
    }

    download_all(
        client,
        jobs_for(&profile, paths)?,
        state,
        DEFAULT_CONCURRENCY,
        progress,
    )
    .await?;
    merge(vanilla, &profile)
}

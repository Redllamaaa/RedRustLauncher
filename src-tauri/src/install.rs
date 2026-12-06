//! Vanilla install: version JSON, client jar, libraries, logging config and
//! assets, all through the download engine.
//!
//! Warm launches trust the cached version JSON and asset index (no network);
//! pass `refresh = true` when the published manifest changed or the user asks
//! to verify files, and both are re-fetched and re-checked.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use reqwest::Client;
use thiserror::Error;

use crate::download::{
    download_all, DownloadError, Hash, Job, Progress, Report, DEFAULT_CONCURRENCY,
};
use crate::paths::Paths;
use crate::rules::{self, Env};
use crate::state::State;
use crate::version::{AssetIndex, VersionJson, VersionManifest};

pub const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const ASSET_BASE_URL: &str = "https://resources.download.minecraft.net";

#[derive(Debug, Error)]
pub enum InstallError {
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("Minecraft version {0} doesn't exist (not in Mojang's version list)")]
    UnknownVersion(String),
    #[error("unsafe path in Mojang data: {0:?}")]
    UnsafePath(String),
    #[error("bad data from {what}: {msg}")]
    Parse { what: String, msg: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("{path}: {msg}")]
    Io { path: String, msg: String },
}

#[derive(Debug)]
pub struct Installed {
    pub version: VersionJson,
    pub asset_index: AssetIndex,
    pub report: Report,
}

/// A relative path made only of normal components, so it can't escape its root.
fn safe_rel(p: &str) -> Result<&Path, InstallError> {
    let path = Path::new(p);
    if p.is_empty()
        || p.contains('\\')
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(InstallError::UnsafePath(p.to_owned()));
    }
    Ok(path)
}

/// Every file a vanilla client needs, minus the JSONs themselves. Pure, so
/// it is tested against the real 26.3 data.
pub fn jobs_for(
    v: &VersionJson,
    assets: &AssetIndex,
    paths: &Paths,
    env: &Env,
) -> Result<Vec<Job>, InstallError> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |job: Job| {
        if seen.insert(job.dest.clone()) {
            jobs.push(job);
        }
    };

    push(Job {
        key: format!("client/{}", v.id),
        url: v.downloads.client.url.clone(),
        dest: client_jar(paths, &v.id),
        hash: Hash::Sha1(v.downloads.client.sha1.clone()),
    });

    for lib in v.libraries.iter().filter(|l| rules::allowed(&l.rules, env)) {
        let a = &lib.downloads.artifact;
        let rel = safe_rel(&a.path)?;
        push(Job {
            key: format!("lib/{}", a.path),
            url: a.url.clone(),
            dest: paths.libraries().join(rel),
            hash: Hash::Sha1(a.sha1.clone()),
        });
    }

    if let Some(log) = &v.logging {
        let f = &log.client.file;
        push(Job {
            key: format!("log/{}", f.id),
            url: f.url.clone(),
            dest: paths.assets().join("log_configs").join(safe_rel(&f.id)?),
            hash: Hash::Sha1(f.sha1.clone()),
        });
    }

    for obj in assets.objects.values() {
        let h = &obj.hash;
        if h.len() != 40 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(InstallError::UnsafePath(h.clone()));
        }
        let h = h.to_ascii_lowercase();
        push(Job {
            key: format!("asset/{h}"),
            url: format!("{ASSET_BASE_URL}/{}/{h}", &h[..2]),
            dest: paths.assets().join("objects").join(&h[..2]).join(&h),
            hash: Hash::Sha1(h),
        });
    }
    Ok(jobs)
}

pub fn client_jar(paths: &Paths, id: &str) -> PathBuf {
    paths.versions().join(id).join(format!("{id}.jar"))
}

pub fn version_json_path(paths: &Paths, id: &str) -> PathBuf {
    paths.versions().join(id).join(format!("{id}.json"))
}

pub fn asset_index_path(paths: &Paths, id: &str) -> PathBuf {
    paths.assets().join("indexes").join(format!("{id}.json"))
}

fn parse<T: serde::de::DeserializeOwned>(what: &str, path: &Path) -> Result<T, InstallError> {
    let text = std::fs::read_to_string(path).map_err(|e| InstallError::Io {
        path: path.display().to_string(),
        msg: e.to_string(),
    })?;
    serde_json::from_str(&text).map_err(|e| InstallError::Parse {
        what: what.to_owned(),
        msg: e.to_string(),
    })
}

/// Fetch one hash-verified JSON file through the engine.
async fn ensure_file(
    client: &Client,
    state: &mut State,
    job: Job,
    refresh: bool,
) -> Result<(), InstallError> {
    if refresh {
        state.forget(&job.key);
    }
    download_all(client, vec![job], state, 1, None).await?;
    Ok(())
}

async fn find_version(
    client: &Client,
    id: &str,
) -> Result<crate::version::VersionEntry, InstallError> {
    let net = |e: reqwest::Error| InstallError::Network(e.without_url().to_string());
    let body = client
        .get(VERSION_MANIFEST_URL)
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?
        .text()
        .await
        .map_err(net)?;
    let vm: VersionManifest = serde_json::from_str(&body).map_err(|e| InstallError::Parse {
        what: "Mojang version manifest".into(),
        msg: e.to_string(),
    })?;
    vm.versions
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(|| InstallError::UnknownVersion(id.to_owned()))
}

/// The vanilla version JSON for `version_id`, fetched and hash-verified unless cached.
/// An id Mojang doesn't list is `InstallError::UnknownVersion`.
pub async fn ensure_version_json(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    version_id: &str,
    refresh: bool,
) -> Result<VersionJson, InstallError> {
    let vjson = version_json_path(paths, version_id);
    let vkey = format!("version-json/{version_id}");
    if refresh || !state.is_current(&vkey, &vjson) {
        let entry = find_version(client, version_id).await?;
        let job = Job {
            key: vkey,
            url: entry.url,
            dest: vjson.clone(),
            hash: Hash::Sha1(entry.sha1),
        };
        ensure_file(client, state, job, refresh).await?;
    }
    parse("Mojang version JSON", &vjson)
}

/// Install (or verify) vanilla Minecraft `version_id`. Updates `state`; the
/// caller saves it.
pub async fn install_vanilla(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    version_id: &str,
    env: &Env,
    refresh: bool,
    progress: Option<&Progress>,
) -> Result<Installed, InstallError> {
    let version = ensure_version_json(client, paths, state, version_id, refresh).await?;

    // 2. Asset index.
    let aidx = asset_index_path(paths, &version.asset_index.id);
    let job = Job {
        key: format!("asset-index/{}", version.asset_index.id),
        url: version.asset_index.url.clone(),
        dest: aidx.clone(),
        hash: Hash::Sha1(version.asset_index.sha1.clone()),
    };
    ensure_file(client, state, job, refresh).await?;
    let asset_index: AssetIndex = parse("Mojang asset index", &aidx)?;

    // 3. Everything else, concurrently.
    let jobs = jobs_for(&version, &asset_index, paths, env)?;
    let report = download_all(client, jobs, state, DEFAULT_CONCURRENCY, progress).await?;
    Ok(Installed {
        version,
        asset_index,
        report,
    })
}

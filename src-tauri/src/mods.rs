//! Mod and config-seed sync: make `mods/` match the manifest, seed the listed
//! config files, and touch nothing else in the instance.
//!
//! Order matters: every path is checked first, then all downloads run, and
//! only after they succeed are unlisted jars deleted, so a failed or offline
//! sync never strips mods it couldn't replace.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use reqwest::Client;
use thiserror::Error;

use crate::download::{download_all, DownloadError, Hash, Job, Progress, DEFAULT_CONCURRENCY};
use crate::manifest::{self, Fetched, Manifest, ManifestError};
use crate::paths::Paths;
use crate::state::State;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("unsafe path in manifest: {0:?}")]
    BadPath(String),
    #[error("{path}: {msg}")]
    Io { path: String, msg: String },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub downloaded: usize,
    /// Mods/configs already correct on disk (cache hit or re-verified).
    pub unchanged: usize,
    /// Unlisted jars that were deleted from `mods/`.
    pub removed: Vec<String>,
    pub configs_written: Vec<String>,
    pub configs_kept: Vec<String>,
}

#[derive(Debug)]
pub enum Outcome {
    Synced(SyncReport),
    /// Manifest ETag matched; nothing was checked.
    Unchanged,
    /// Couldn't reach the manifest; using the last good copy.
    Offline,
}

fn io(path: &Path, e: impl std::fmt::Display) -> SyncError {
    SyncError::Io {
        path: path.display().to_string(),
        msg: e.to_string(),
    }
}

/// Jars in `mods/` that the manifest doesn't list. Only regular `.jar`
/// files (and links named `.jar`) qualify; directories and other files stay.
fn stale_mods(dir: &Path, m: &Manifest) -> Result<Vec<PathBuf>, SyncError> {
    let listed: HashSet<&str> = m.mods.iter().map(|x| x.file.as_str()).collect();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(dir, e)),
    };
    let mut stale = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(true);
        if !is_dir && name.to_ascii_lowercase().ends_with(".jar") && !listed.contains(name.as_str())
        {
            stale.push(entry.path());
        }
    }
    stale.sort();
    Ok(stale)
}

/// Write a seed when it is absent; replace one only when `overwrite` is set
/// and this exact version hasn't already been applied (so a friend's tweak
/// after that survives until the owner publishes a new version).
fn config_jobs(m: &Manifest, paths: &Paths, state: &mut State) -> (Vec<Job>, Vec<String>) {
    let (mut jobs, mut kept) = (Vec::new(), Vec::new());
    for c in &m.configs {
        let dest = paths.instance().join(&c.path);
        let key = format!("config/{}", c.path);
        let sha = c.sha256.to_ascii_lowercase();
        let applied = state.files.get(&key).is_some_and(|r| r.sha == sha);
        if !dest.exists() || (c.overwrite && !applied) {
            state.forget(&key);
            jobs.push(Job {
                key,
                url: c.url.clone(),
                dest,
                hash: Hash::Sha256(sha),
            });
        } else {
            kept.push(c.path.clone());
        }
    }
    (jobs, kept)
}

pub async fn sync(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    m: &Manifest,
    progress: Option<&Progress>,
) -> Result<SyncReport, SyncError> {
    let bad_mod = m
        .mods
        .iter()
        .map(|x| &x.file)
        .find(|f| !manifest::safe_mod_file(f));
    let bad_cfg = m
        .configs
        .iter()
        .map(|c| &c.path)
        .find(|p| !manifest::safe_config_path(p));
    if let Some(p) = bad_mod.or(bad_cfg) {
        return Err(SyncError::BadPath(p.clone()));
    }

    let mut jobs: Vec<Job> = m
        .mods
        .iter()
        .map(|x| Job {
            key: format!("mod/{}", x.file),
            url: x.url.clone(),
            dest: paths.mods().join(&x.file),
            hash: Hash::Sha256(x.sha256.to_ascii_lowercase()),
        })
        .collect();
    let (cfg, configs_kept) = config_jobs(m, paths, state);
    let configs_written: Vec<String> = m
        .configs
        .iter()
        .filter(|c| !configs_kept.contains(&c.path))
        .map(|c| c.path.clone())
        .collect();
    jobs.extend(cfg);

    let report = download_all(client, jobs, state, DEFAULT_CONCURRENCY, progress).await?;

    let mut removed = Vec::new();
    for p in stale_mods(&paths.mods(), m)? {
        std::fs::remove_file(&p).map_err(|e| io(&p, e))?;
        if let Some(name) = p.file_name() {
            let name = name.to_string_lossy().into_owned();
            state.forget(&format!("mod/{name}"));
            removed.push(name);
        }
    }
    Ok(SyncReport {
        downloaded: report.downloaded,
        unchanged: report.cached + report.verified,
        removed,
        configs_written,
        configs_kept,
    })
}

/// The last manifest we synced successfully.
pub fn manifest_cache(paths: &Paths) -> PathBuf {
    paths.root.join("manifest.json")
}

fn load_cached(paths: &Paths) -> Option<Manifest> {
    std::fs::read_to_string(manifest_cache(paths))
        .ok()
        .and_then(|s| Manifest::parse(&s).ok())
}

/// Fetch the manifest (conditional on its ETag) and sync it. A matching ETag
/// skips the sync; an unreachable host falls back to the last good manifest.
/// The ETag and cached copy are stored only after a sync succeeds.
pub async fn sync_from_url(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    url: &str,
    progress: Option<&Progress>,
) -> Result<(Manifest, Outcome), SyncError> {
    let cached = load_cached(paths);
    // Only send the ETag if we still hold the manifest it refers to.
    let etag = cached.as_ref().and(state.manifest_etag.as_deref());
    match manifest::fetch(client, url, etag).await {
        Ok(Fetched::NotModified) => match cached {
            Some(m) => Ok((m, Outcome::Unchanged)),
            // We only send If-None-Match with a cached manifest, so a 304 without one is bogus.
            None => Err(SyncError::Manifest(ManifestError::Http(304))),
        },
        Ok(Fetched::Fresh { manifest, etag }) => {
            let report = sync(client, paths, state, &manifest, progress).await?;
            let text = serde_json::to_string_pretty(&manifest)
                .map_err(|e| io(&manifest_cache(paths), e))?;
            std::fs::create_dir_all(&paths.root).map_err(|e| io(&paths.root, e))?;
            std::fs::write(manifest_cache(paths), text)
                .map_err(|e| io(&manifest_cache(paths), e))?;
            state.manifest_etag = etag;
            Ok((manifest, Outcome::Synced(report)))
        }
        Err(ManifestError::Network(_) | ManifestError::Http(_)) if cached.is_some() => {
            Ok((cached.expect("checked above"), Outcome::Offline))
        }
        Err(e) => Err(e.into()),
    }
}

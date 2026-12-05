//! The one download engine: assets, libraries, JRE, mods and configs all go
//! through here.
//!
//! Guarantees: every file is verified against a known hash; bytes go to a
//! `.part` file that is renamed into place only after the hash matches, so a
//! partial or corrupt file never appears at the final path; files whose size
//! and mtime match the state cache are skipped without being read.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;

use crate::state::State;

pub const DEFAULT_CONCURRENCY: usize = 16;
const ATTEMPTS: u32 = 3;

/// Expected content hash, as lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hash {
    Sha1(String),
    Sha256(String),
}

impl Hash {
    pub fn hex(&self) -> &str {
        match self {
            Self::Sha1(h) | Self::Sha256(h) => h,
        }
    }
    fn hasher(&self) -> Hasher {
        match self {
            Self::Sha1(_) => Hasher::Sha1(Sha1::new()),
            Self::Sha256(_) => Hasher::Sha256(Sha256::new()),
        }
    }
}

enum Hasher {
    Sha1(Sha1),
    Sha256(Sha256),
}

impl Hasher {
    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha1(h) => h.update(data),
            Self::Sha256(h) => h.update(data),
        }
    }
    fn finish_hex(self) -> String {
        let bytes = match self {
            Self::Sha1(h) => h.finalize().to_vec(),
            Self::Sha256(h) => h.finalize().to_vec(),
        };
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    /// Stable key in the state cache (e.g. `mods/a.jar`).
    pub key: String,
    pub url: String,
    pub dest: PathBuf,
    pub hash: Hash,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DownloadError {
    #[error("{url}: HTTP {status}")]
    Http { url: String, status: u16 },
    #[error("{url}: {msg}")]
    Network { url: String, msg: String },
    #[error("{url}: hash mismatch (expected {expected}, got {got})")]
    Mismatch {
        url: String,
        expected: String,
        got: String,
    },
    #[error("{path}: {msg}")]
    Io { path: String, msg: String },
}

impl DownloadError {
    fn io(path: &Path, e: impl std::fmt::Display) -> Self {
        Self::Io {
            path: path.display().to_string(),
            msg: e.to_string(),
        }
    }
    /// Worth retrying: transient network trouble or a server error.
    fn transient(&self) -> bool {
        match self {
            Self::Network { .. } => true,
            Self::Http { status, .. } => *status >= 500 || *status == 429,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Already installed and unchanged; nothing was read or fetched.
    Cached(String),
    /// On disk with the right hash but not in the cache; now recorded.
    Verified(String),
    Downloaded {
        key: String,
        bytes: u64,
    },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub cached: usize,
    pub verified: usize,
    pub downloaded: usize,
}

pub type Progress = mpsc::UnboundedSender<Event>;

/// Removes the `.part` file unless disarmed, including when the task is aborted.
struct PartGuard(Option<PathBuf>);

impl PartGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Hash a file on the blocking pool. None if it can't be read.
pub async fn hash_file(path: &Path, like: &Hash) -> Option<String> {
    let path = path.to_owned();
    let mut hasher = like.hasher();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut f = std::fs::File::open(path).ok()?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                return Some(hasher.finish_hex());
            }
            hasher.update(&buf[..n]);
        }
    })
    .await
    .ok()
    .flatten()
}

async fn fetch_once(client: &Client, job: &Job) -> Result<u64, DownloadError> {
    let net = |e: reqwest::Error| DownloadError::Network {
        url: job.url.clone(),
        msg: e.without_url().to_string(),
    };
    let mut resp = client.get(&job.url).send().await.map_err(net)?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(DownloadError::Http {
            url: job.url.clone(),
            status,
        });
    }
    if let Some(dir) = job.dest.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| DownloadError::io(dir, e))?;
    }
    let part = part_path(&job.dest);
    let mut guard = PartGuard(Some(part.clone()));
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| DownloadError::io(&part, e))?;
    let mut hasher = job.hash.hasher();
    let mut bytes = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(net)? {
        hasher.update(&chunk);
        bytes += chunk.len() as u64;
        file.write_all(&chunk)
            .await
            .map_err(|e| DownloadError::io(&part, e))?;
    }
    file.flush()
        .await
        .map_err(|e| DownloadError::io(&part, e))?;
    drop(file);
    let got = hasher.finish_hex();
    if got != job.hash.hex() {
        return Err(DownloadError::Mismatch {
            url: job.url.clone(),
            expected: job.hash.hex().to_owned(),
            got,
        });
    }
    tokio::fs::rename(&part, &job.dest)
        .await
        .map_err(|e| DownloadError::io(&job.dest, e))?;
    guard.disarm();
    Ok(bytes)
}

async fn fetch_with_retry(client: &Client, job: &Job) -> Result<u64, DownloadError> {
    let mut attempt = 1;
    loop {
        match fetch_once(client, job).await {
            Err(e) if e.transient() && attempt < ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
                attempt += 1;
            }
            other => return other,
        }
    }
}

enum Outcome {
    Verified,
    Downloaded(u64),
}

async fn run_job(client: Client, job: Job) -> Result<(Job, Outcome), DownloadError> {
    if tokio::fs::try_exists(&job.dest).await.unwrap_or(false)
        && hash_file(&job.dest, &job.hash).await.as_deref() == Some(job.hash.hex())
    {
        return Ok((job, Outcome::Verified));
    }
    let bytes = fetch_with_retry(&client, &job).await?;
    Ok((job, Outcome::Downloaded(bytes)))
}

/// Make every job's `dest` hold content matching its hash.
///
/// `state` is updated as files complete, so on error the caller can still
/// save the progress made. The first error aborts the remaining downloads.
pub async fn download_all(
    client: &Client,
    jobs: Vec<Job>,
    state: &mut State,
    concurrency: usize,
    progress: Option<&Progress>,
) -> Result<Report, DownloadError> {
    let emit = |e: Event| {
        if let Some(p) = progress {
            let _ = p.send(e);
        }
    };
    let mut report = Report::default();
    let sem = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut set = JoinSet::new();

    for job in jobs {
        let current = state.is_current(&job.key, &job.dest)
            && state.files.get(&job.key).map(|r| r.sha.as_str()) == Some(job.hash.hex());
        if current {
            report.cached += 1;
            emit(Event::Cached(job.key));
            continue;
        }
        let (client, sem) = (client.clone(), sem.clone());
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore never closed");
            run_job(client, job).await
        });
    }

    while let Some(joined) = set.join_next().await {
        let (job, outcome) = joined.map_err(|e| DownloadError::Io {
            path: "download task".into(),
            msg: e.to_string(),
        })??;
        state.record(&job.key, &job.dest, job.hash.hex());
        match outcome {
            Outcome::Verified => {
                report.verified += 1;
                emit(Event::Verified(job.key));
            }
            Outcome::Downloaded(bytes) => {
                report.downloaded += 1;
                emit(Event::Downloaded {
                    key: job.key,
                    bytes,
                });
            }
        }
    }
    Ok(report)
}

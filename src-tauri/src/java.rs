//! Private Java runtime: a Temurin JRE from Adoptium, one directory per major
//! version under `runtime/`. The system Java is never touched.
//!
//! Warm launches only check for the `.ok` marker (no network). A different
//! required major is simply a different directory, so it is fetched on demand.

use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::Deserialize;
use thiserror::Error;

use crate::download::{download_all, DownloadError, Hash, Job, Progress};
use crate::paths::Paths;
use crate::rules::Os;
use crate::state::State;

pub const ADOPTIUM_API: &str = "https://api.adoptium.net/v3/assets/latest";

#[derive(Debug, Error)]
pub enum JavaError {
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("no Java {major} runtime is published for {os}/{arch}")]
    Unsupported {
        major: u32,
        os: &'static str,
        arch: String,
    },
    #[error("network error: {0}")]
    Network(String),
    #[error("bad data from Adoptium: {0}")]
    Parse(String),
    #[error("couldn't unpack the Java runtime: {0}")]
    Extract(String),
}

#[derive(Debug, Deserialize)]
struct Asset {
    binary: Binary,
}
#[derive(Debug, Deserialize)]
struct Binary {
    package: Package,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Package {
    pub name: String,
    pub link: String,
    pub checksum: String, // sha256
    pub size: u64,
}

fn os_name(os: Os) -> &'static str {
    match os {
        Os::Linux => "linux",
        Os::Windows => "windows",
        Os::Osx => "mac",
    }
}

/// Adoptium architecture name for a Rust `ARCH`.
fn arch_name(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("x64"),
        "aarch64" => Some("aarch64"),
        _ => None,
    }
}

pub fn api_url(major: u32, os: Os, arch: &str) -> Result<String, JavaError> {
    let a = arch_name(arch).ok_or_else(|| JavaError::Unsupported {
        major,
        os: os_name(os),
        arch: arch.to_owned(),
    })?;
    Ok(format!(
        "{ADOPTIUM_API}/{major}/hotspot?architecture={a}&image_type=jre&os={}&vendor=eclipse",
        os_name(os)
    ))
}

/// Pick the archive we can unpack (Windows also lists an .msi).
pub fn pick(json: &str, os: Os) -> Result<Package, JavaError> {
    let want = if os == Os::Windows { ".zip" } else { ".tar.gz" };
    let assets: Vec<Asset> =
        serde_json::from_str(json).map_err(|e| JavaError::Parse(e.to_string()))?;
    assets
        .into_iter()
        .map(|a| a.binary.package)
        .find(|p| p.name.ends_with(want))
        .ok_or_else(|| JavaError::Parse(format!("no {want} package in the response")))
}

pub fn runtime_dir(paths: &Paths, major: u32) -> PathBuf {
    paths.runtime().join(major.to_string())
}

pub fn java_bin(paths: &Paths, major: u32, os: Os) -> PathBuf {
    let exe = if os == Os::Windows {
        "java.exe"
    } else {
        "java"
    };
    runtime_dir(paths, major).join("bin").join(exe)
}

fn marker(dir: &Path) -> PathBuf {
    dir.join(".ok")
}

/// Make sure a Java `major` runtime exists and return its `java` binary.
pub async fn ensure_java(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    major: u32,
    os: Os,
    arch: &str,
    progress: Option<&Progress>,
) -> Result<PathBuf, JavaError> {
    let dir = runtime_dir(paths, major);
    let bin = java_bin(paths, major, os);
    // ponytail: no patch-level update check; delete runtime/<major> to force a newer JRE
    if marker(&dir).exists() && bin.exists() {
        return Ok(bin);
    }

    let net = |e: reqwest::Error| JavaError::Network(e.without_url().to_string());
    let body = client
        .get(api_url(major, os, arch)?)
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?
        .text()
        .await
        .map_err(net)?;
    let pkg = pick(&body, os)?;
    if !pkg.link.starts_with("https://") {
        return Err(JavaError::Parse(format!("non-https link {}", pkg.link)));
    }

    let archive = paths.runtime().join(&pkg.name);
    let job = Job {
        key: format!("java/{}", pkg.name),
        url: pkg.link.clone(),
        dest: archive.clone(),
        hash: Hash::Sha256(pkg.checksum.to_ascii_lowercase()),
    };
    download_all(client, vec![job], state, 1, progress).await?;

    let (a, d) = (archive.clone(), dir.clone());
    tokio::task::spawn_blocking(move || extract(&a, &d))
        .await
        .map_err(|e| JavaError::Extract(e.to_string()))??;
    // The archive is only a transient; drop it and its cache entry.
    let _ = std::fs::remove_file(&archive);
    state.forget(&format!("java/{}", pkg.name));
    Ok(bin)
}

/// Unpack `.tar.gz` or `.zip` into a fresh sibling dir, then rename it into
/// place, so a crash never leaves a half-extracted runtime that looks ready.
pub fn extract(archive: &Path, dest: &Path) -> Result<(), JavaError> {
    let err = |e: &dyn std::fmt::Display| JavaError::Extract(e.to_string());
    let tmp = dest.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| err(&e))?;

    let file = std::fs::File::open(archive).map_err(|e| err(&e))?;
    if archive.extension().is_some_and(|e| e == "zip") {
        // `extract` rejects entries that would escape the target dir.
        zip::ZipArchive::new(file)
            .and_then(|mut z| z.extract(&tmp))
            .map_err(|e| err(&e))?;
    } else {
        let mut t = tar::Archive::new(flate2::read::GzDecoder::new(file));
        t.set_preserve_permissions(true); // keep the exec bit on bin/java
        t.unpack(&tmp).map_err(|e| err(&e))?; // rejects `..` and absolute paths
    }

    // Archives hold one top-level dir (e.g. `jdk-25.0.5+2-jre`); that is the runtime.
    let mut tops = std::fs::read_dir(&tmp)
        .map_err(|e| err(&e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| err(&e))?;
    let root = if tops.len() == 1 && tops[0].path().is_dir() {
        tops.remove(0).path()
    } else {
        tmp.clone()
    };
    std::fs::write(marker(&root), b"").map_err(|e| err(&e))?;
    let _ = std::fs::remove_dir_all(dest);
    std::fs::rename(&root, dest).map_err(|e| err(&e))?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

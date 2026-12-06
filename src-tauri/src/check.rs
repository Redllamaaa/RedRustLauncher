//! Manifest check: download what a manifest lists into a scratch directory and
//! run the preflight on it. Used by `redlauncher-check` (CLI and CI).

use anyhow::{Context as _, Result};
use reqwest::Client;

use crate::fabric::{self, FabricError};
use crate::install::{ensure_version_json, InstallError};
use crate::manifest::Manifest;
use crate::mods;
use crate::paths::Paths;
use crate::preflight::checks::{self, Issue};
use crate::preflight::meta;
use crate::state::State;

/// Sync `m` into `work` (a scratch data dir) and return the preflight issues.
/// Download, hash and network failures are errors, not issues.
pub async fn run(client: &Client, m: &Manifest, work: &Paths) -> Result<Vec<Issue>> {
    let mut state = State::default();
    mods::sync(client, work, &mut state, m, None)
        .await
        .context("downloading mods")?;

    let mut ctx = checks::Context {
        minecraft: m.minecraft.clone(),
        loader: m.fabric_loader.clone(),
        java_major: 0,
        required_java_major: None,
        minecraft_exists: Some(true),
        loader_exists: None,
        classpath_mods: Vec::new(),
    };

    // Only Fabric's own libraries are fetched; vanilla's jars aren't needed to check mods.
    match ensure_version_json(client, work, &mut state, &m.minecraft, false).await {
        Err(InstallError::UnknownVersion(_)) => ctx.minecraft_exists = Some(false),
        Err(e) => return Err(e).context("fetching the Minecraft version"),
        Ok(vanilla) => {
            match fabric::install_fabric(
                client,
                work,
                &mut state,
                &vanilla,
                &m.fabric_loader,
                false,
                None,
            )
            .await
            {
                Ok(merged) => {
                    ctx.loader_exists = Some(true);
                    ctx.java_major = merged.java_version.major_version;
                    ctx.required_java_major = Some(ctx.java_major);
                    ctx.classpath_mods = merged
                        .libraries
                        .iter()
                        .filter_map(|l| {
                            meta::read_jar(&work.libraries().join(&l.downloads.artifact.path)).ok()
                        })
                        .collect();
                }
                Err(FabricError::NotPublished { .. }) => ctx.loader_exists = Some(false),
                Err(e) => return Err(e).context("installing the Fabric loader"),
            }
        }
    }

    // Without a real Minecraft or loader, every mod "fails" against a guess: report just that.
    let jars = if ctx.minecraft_exists == Some(false) || ctx.loader_exists == Some(false) {
        Vec::new()
    } else {
        checks::load_dir(&work.mods())?
    };
    Ok(checks::check(&ctx, &jars))
}

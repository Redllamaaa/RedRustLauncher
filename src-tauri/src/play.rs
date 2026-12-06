//! Everything between "Play" and the game window, shared by the app and the
//! dev CLI: sync mods, install Minecraft/Fabric/Java, preflight, launch.
//! Progress goes out as [`UiEvent`]s so a view only has to render them.

use std::sync::Arc;

use anyhow::{bail, Result};
use reqwest::Client;
use serde::Serialize;

use crate::auth::Session;
use crate::download::{Event, Progress};
use crate::manifest::Manifest;
use crate::paths::Paths;
use crate::preflight::checks::{self, Severity};
use crate::rules::Env;
use crate::state::State;
use crate::{crash, fabric, install, java, launch, logfmt, mods, preflight};

/// Where the manifest is published. Override at build time to move hosting.
pub const MANIFEST_URL: &str = match option_env!("REDLAUNCHER_MANIFEST_URL") {
    Some(u) => u,
    None => {
        "https://raw.githubusercontent.com/Redllamaaa/RedRustLauncher/master/server/manifest.json"
    }
};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "camelCase")]
pub enum UiEvent {
    /// What the launcher is doing now ("Installing Fabric").
    Stage(String),
    /// Files handled so far (the total isn't known up front).
    Files(usize),
    Notice(String),
    DeviceCode {
        uri: String,
        code: String,
    },
    Issue {
        error: bool,
        message: String,
    },
    Log {
        err: bool,
        text: String,
    },
    Crash {
        summary: String,
        path: String,
    },
}

pub type Emit = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// A download-progress sender plus the task that turns its events into `Files`.
/// Drop the sender, then await the task, to flush the final count.
fn tracker(emit: &Emit) -> (Progress, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let emit = emit.clone();
    let task = tokio::spawn(async move {
        let mut n = 0;
        while rx.recv().await.is_some() {
            n += 1;
            if n % 25 == 0 {
                emit(UiEvent::Files(n));
            }
        }
        emit(UiEvent::Files(n));
    });
    (tx, task)
}

/// Fetch the manifest and sync mods. Unreachable host with an installed copy
/// is a notice, not an error.
pub async fn sync_manifest(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    emit: &Emit,
) -> Result<Manifest> {
    emit(UiEvent::Stage("Checking for updates".into()));
    let (tx, task) = tracker(emit);
    let res = mods::sync_from_url(client, paths, state, MANIFEST_URL, Some(&tx)).await;
    drop(tx);
    let _ = task.await;
    let (manifest, outcome) = res?;
    if matches!(outcome, mods::Outcome::Offline) {
        emit(UiEvent::Notice(
            "Couldn't check for updates; using the last installed setup.".into(),
        ));
    }
    Ok(manifest)
}

/// Install everything `manifest` needs and run the preflight. With `launch`
/// the game then starts and this returns when it exits; without, it stops
/// after the files are verified.
pub async fn start(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    manifest: &Manifest,
    session: &Session,
    launch: bool,
    emit: &Emit,
) -> Result<()> {
    let env = Env::current();
    let (tx, task) = tracker(emit);
    let prepared = prepare(client, paths, state, manifest, &env, &tx, emit).await;
    drop(tx);
    let _ = task.await;
    let (merged, java_bin) = prepared?;
    if !launch {
        emit(UiEvent::Stage("All files verified".into()));
        return Ok(());
    }

    if session.is_offline() {
        emit(UiEvent::Notice(format!(
            "Offline: starting as {} from the saved profile. You can't join the server until you're back online.",
            session.name
        )));
    }
    let plan = launch::build_plan(&merged, paths, &env, &java_bin, session, &manifest.server)?;
    emit(UiEvent::Stage(format!("Playing on {}", manifest.server)));
    let started = std::time::SystemTime::now();
    let (log_tx, mut log_rx) = tokio::sync::mpsc::unbounded_channel::<launch::LogLine>();
    let log_emit = emit.clone();
    let logs = tokio::spawn(async move {
        let (mut out, mut err) = (logfmt::Log4j::default(), logfmt::Log4j::default());
        while let Some(l) = log_rx.recv().await {
            let parser = if l.is_err { &mut err } else { &mut out };
            if let Some(text) = parser.push(&l.text) {
                log_emit(UiEvent::Log {
                    err: l.is_err,
                    text,
                });
            }
        }
    });
    let status = launch::run(&plan, &log_tx).await;
    drop(log_tx);
    let _ = logs.await;
    let status = status?;
    if !status.success() {
        match crash::newest_since(&paths.instance(), started) {
            Some(c) => emit(UiEvent::Crash {
                summary: c.summary,
                path: c.path.display().to_string(),
            }),
            None => emit(UiEvent::Notice(format!(
                "The game exited abnormally ({status})."
            ))),
        }
    }
    Ok(())
}

async fn prepare(
    client: &Client,
    paths: &Paths,
    state: &mut State,
    manifest: &Manifest,
    env: &Env,
    tx: &Progress,
    emit: &Emit,
) -> Result<(crate::version::VersionJson, std::path::PathBuf)> {
    emit(UiEvent::Stage(format!(
        "Installing Minecraft {}",
        manifest.minecraft
    )));
    let done = install::install_vanilla(
        client,
        paths,
        state,
        &manifest.minecraft,
        env,
        false,
        Some(tx),
    )
    .await?;
    emit(UiEvent::Stage("Installing Fabric".into()));
    let merged = fabric::install_fabric(
        client,
        paths,
        state,
        &done.version,
        &manifest.fabric_loader,
        false,
        Some(tx),
    )
    .await?;
    let major = merged.java_version.major_version;
    emit(UiEvent::Stage(format!("Preparing Java {major}")));
    let java_bin =
        java::ensure_java(client, paths, state, major, env.os, &env.arch, Some(tx)).await?;

    emit(UiEvent::Stage("Checking mods".into()));
    let ctx = checks::Context {
        minecraft: manifest.minecraft.clone(),
        loader: manifest.fabric_loader.clone(),
        java_major: major,
        required_java_major: Some(major),
        minecraft_exists: None,
        loader_exists: None,
        classpath_mods: merged
            .libraries
            .iter()
            .filter_map(|l| {
                preflight::meta::read_jar(&paths.libraries().join(&l.downloads.artifact.path)).ok()
            })
            .collect(),
    };
    let issues = checks::check(&ctx, &checks::load_dir(&paths.mods())?);
    for i in &issues {
        emit(UiEvent::Issue {
            error: i.severity == Severity::Error,
            message: i.message.clone(),
        });
    }
    if issues.iter().any(|i| i.severity == Severity::Error) {
        bail!("the mods have problems that would stop the game; it was not started");
    }
    Ok((merged, java_bin))
}

//! `redlauncher-check <manifest.json>`: download the manifest's mods, run the
//! preflight, print the issues. Exits non-zero on any preflight error or failure to check.

use std::process::ExitCode;

use anyhow::Context;
use redlauncher_lib::{check, manifest::Manifest, paths::Paths, preflight::checks::Severity};

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    let file = std::env::args()
        .nth(1)
        .context("usage: redlauncher-check <manifest.json>")?;
    let manifest = Manifest::parse(&std::fs::read_to_string(&file)?)?;
    let work = std::env::temp_dir().join(format!("redlauncher-check-{}", std::process::id()));
    let client = reqwest::Client::builder()
        .user_agent("redlauncher-check")
        .build()?;
    let result = check::run(&client, &manifest, &Paths::new(&work)).await;
    let _ = std::fs::remove_dir_all(&work);
    let issues = result?;

    for i in &issues {
        let tag = if i.severity == Severity::Error {
            "error"
        } else {
            "warning"
        };
        println!("{tag}: {}", i.message);
    }
    let errors = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count();
    println!(
        "{} mods, Minecraft {}, Fabric {}: {errors} error(s), {} warning(s)",
        manifest.mods.len(),
        manifest.minecraft,
        manifest.fabric_loader,
        issues.len() - errors
    );
    Ok(if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

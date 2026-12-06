//! `redlauncher-check`: the cases that need no network.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

fn run(manifest: &str) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!(
        "rl-check-cli-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("manifest.json");
    std::fs::write(&file, manifest).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_redlauncher-check"))
        .arg(&file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn unreadable_manifest_fails() {
    let (ok, err) = run("{ not json");
    assert!(!ok);
    assert!(err.contains("not valid JSON"), "{err}");
}

#[test]
fn http_url_in_manifest_fails_before_any_download() {
    let (ok, err) = run(
        r#"{"schema":1,"minecraft":"26.3","fabric_loader":"0.20.1","server":"x.example",
        "mods":[{"id":"a","file":"a.jar","url":"http://example.com/a.jar",
        "sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
    );
    assert!(!ok);
    assert!(err.contains("https"), "{err}");
}

#[test]
fn missing_argument_fails() {
    let out = Command::new(env!("CARGO_BIN_EXE_redlauncher-check"))
        .output()
        .unwrap();
    assert!(!out.status.success());
}

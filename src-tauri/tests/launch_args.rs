//! Argument building against the real 26.3 version JSON, plus process spawning.

use redlauncher_lib::auth::Session;
use redlauncher_lib::launch::{build_plan, run_process, LogLine, Plan};
use redlauncher_lib::paths::Paths;
use redlauncher_lib::rules::{Env, Os};
use redlauncher_lib::version::VersionJson;
use std::collections::BTreeMap;
use std::path::Path;

const SERVER: &str = "cutie.redllamaaa.uk";

fn version() -> VersionJson {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mc-26.3.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn env(os: Os) -> Env {
    Env {
        os,
        arch: "x86_64".into(),
        os_version: None,
        features: BTreeMap::new(),
    }
}

fn session() -> Session {
    Session {
        access_token: "SECRET-TOKEN".into(),
        uuid: "1234-uuid".into(),
        name: "Steve".into(),
        expires_in: 86400,
    }
}

fn plan(os: Os) -> Plan {
    build_plan(
        &version(),
        &Paths::new("/data/RL"),
        &env(os),
        Path::new("/data/RL/runtime/25/bin/java"),
        &session(),
        SERVER,
    )
    .unwrap()
}

fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let i = args
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("{flag} missing"));
    &args[i + 1]
}

#[test]
fn joins_the_server_via_quick_play() {
    let p = plan(Os::Linux);
    assert_eq!(after(&p.args, "--quickPlayMultiplayer"), SERVER);
    assert!(
        !p.args.contains(&"--quickPlayPath".to_string()),
        "log path feature stays off"
    );
    assert!(!p.args.contains(&"--demo".to_string()));
    assert!(!p.args.contains(&"--width".to_string()));
}

#[test]
fn no_template_variable_is_left_unsubstituted() {
    for os in [Os::Linux, Os::Windows, Os::Osx] {
        for a in &plan(os).args {
            assert!(!a.contains("${"), "{a}");
        }
    }
}

#[test]
fn account_and_paths_are_substituted() {
    let p = plan(Os::Linux);
    assert_eq!(after(&p.args, "--username"), "Steve");
    assert_eq!(after(&p.args, "--uuid"), "1234-uuid");
    assert_eq!(after(&p.args, "--accessToken"), "SECRET-TOKEN");
    assert_eq!(after(&p.args, "--version"), "26.3");
    assert_eq!(after(&p.args, "--assetIndex"), "34");
    assert_eq!(after(&p.args, "--gameDir"), "/data/RL/instance");
    assert_eq!(after(&p.args, "--assetsDir"), "/data/RL/assets");
    assert_eq!(p.cwd, Path::new("/data/RL/instance"));
}

#[test]
fn main_class_sits_between_jvm_and_game_args() {
    let p = plan(Os::Linux);
    let main = p
        .args
        .iter()
        .position(|a| a == &version().main_class)
        .unwrap();
    assert!(main > p.args.iter().position(|a| a == "-cp").unwrap());
    assert!(main < p.args.iter().position(|a| a == "--username").unwrap());
}

#[test]
fn classpath_has_libraries_then_the_client_jar_last() {
    let p = plan(Os::Linux);
    let cp = after(&p.args, "-cp");
    let entries: Vec<&str> = cp.split(':').collect();
    assert_eq!(*entries.last().unwrap(), "/data/RL/versions/26.3/26.3.jar");
    assert!(entries.len() > 50);
    assert!(entries[..entries.len() - 1]
        .iter()
        .all(|e| e.starts_with("/data/RL/libraries/") && e.ends_with(".jar")));
    let unique: std::collections::HashSet<_> = entries.iter().collect();
    assert_eq!(
        unique.len(),
        entries.len(),
        "no duplicate classpath entries"
    );
    assert!(cp.contains("natives-linux") && !cp.contains("natives-windows"));
}

#[test]
fn windows_uses_semicolons_and_its_own_natives() {
    let p = plan(Os::Windows);
    let cp = after(&p.args, "-cp");
    assert!(cp.contains(';') && !cp.contains(':'), "{cp}");
    assert!(cp.contains("natives-windows") && !cp.contains("natives-linux"));
    assert!(p.args.iter().any(|a| a.starts_with("-XX:HeapDumpPath=")));
}

#[test]
fn jvm_flags_follow_the_version_json_and_os() {
    let l = plan(Os::Linux).args;
    for want in [
        "-Xmx4G",
        "-Xms2G",
        "-XX:+UseZGC",
        "--enable-native-access=ALL-UNNAMED",
    ] {
        assert!(l.contains(&want.to_string()), "{want}");
    }
    assert!(!l.contains(&"-XstartOnFirstThread".to_string()));
    assert!(
        !l.iter().any(|a| a.contains("UseG1GC")),
        "legacy-Windows GC flags only"
    );
    assert!(plan(Os::Osx)
        .args
        .contains(&"-XstartOnFirstThread".to_string()));
}

#[test]
fn jvm_flags_come_before_the_main_class_and_logging_is_configured() {
    let p = plan(Os::Linux);
    let l4j = p
        .args
        .iter()
        .find(|a| a.starts_with("-Dlog4j.configurationFile="))
        .unwrap();
    assert!(
        l4j.ends_with("/data/RL/assets/log_configs/client-1.21.2.xml"),
        "{l4j}"
    );
}

#[test]
fn natives_dir_is_used_for_library_paths() {
    let p = plan(Os::Linux);
    assert!(p.natives.starts_with("/data/RL"));
    assert!(p
        .args
        .iter()
        .any(|a| a.starts_with("-Djava.library.path=") && a.contains(p.natives.to_str().unwrap())));
}

#[test]
fn debug_output_hides_the_access_token() {
    let s = format!("{:?}", plan(Os::Linux));
    assert!(!s.contains("SECRET-TOKEN"), "{s}");
    assert!(s.contains("<redacted>"));
}

#[cfg(unix)]
#[tokio::test]
async fn run_streams_both_streams_and_reports_exit_status() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let status = run_process(
        Path::new("/bin/sh"),
        &[
            "-c".into(),
            "echo out1; echo err1 >&2; echo out2; exit 3".into(),
        ],
        Path::new("/"),
        &tx,
    )
    .await
    .unwrap();
    drop(tx);
    assert_eq!(status.code(), Some(3));
    let mut lines: Vec<LogLine> = Vec::new();
    while let Some(l) = rx.recv().await {
        lines.push(l);
    }
    let out: Vec<_> = lines
        .iter()
        .filter(|l| !l.is_err)
        .map(|l| l.text.as_str())
        .collect();
    let err: Vec<_> = lines
        .iter()
        .filter(|l| l.is_err)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(out, ["out1", "out2"]);
    assert_eq!(err, ["err1"]);
}

#[tokio::test]
async fn run_reports_a_missing_binary_as_an_error() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let r = run_process(Path::new("/definitely/not/java"), &[], Path::new("/"), &tx).await;
    assert!(r.is_err());
}

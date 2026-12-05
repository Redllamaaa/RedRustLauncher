//! Job planning and rule evaluation against the real 26.3 data.

use redlauncher_lib::install::jobs_for;
use redlauncher_lib::paths::Paths;
use redlauncher_lib::rules::{Env, Os};
use redlauncher_lib::version::{AssetIndex, VersionJson};
use std::collections::BTreeMap;

fn load<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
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

fn plan(os: Os) -> Vec<String> {
    let v: VersionJson = load("mc-26.3.json");
    let a: AssetIndex = load("assets-index-34.trimmed.json");
    let paths = Paths::new("/data/RL");
    jobs_for(&v, &a, &paths, &env(os))
        .unwrap()
        .into_iter()
        .map(|j| j.key)
        .collect()
}

fn has(keys: &[String], needle: &str) -> bool {
    keys.iter().any(|k| k.contains(needle))
}

#[test]
fn linux_gets_linux_natives_only() {
    let k = plan(Os::Linux);
    assert!(has(&k, "lwjgl/3.4.3/lwjgl-3.4.3-natives-linux.jar") || has(&k, "natives-linux"));
    assert!(!has(&k, "natives-windows"));
    assert!(!has(&k, "natives-macos"));
    assert!(!has(&k, "java-objc-bridge"), "osx-only library");
}

#[test]
fn windows_gets_windows_natives_only() {
    let k = plan(Os::Windows);
    assert!(has(&k, "natives-windows"));
    assert!(!has(&k, "natives-linux"));
    assert!(!has(&k, "natives-macos"));
}

#[test]
fn osx_gets_the_objc_bridge() {
    assert!(has(&plan(Os::Osx), "java-objc-bridge"));
}

#[test]
fn plan_has_client_logging_libraries_and_assets() {
    let k = plan(Os::Linux);
    assert_eq!(k.iter().filter(|x| x.starts_with("client/")).count(), 1);
    assert_eq!(k.iter().filter(|x| x.starts_with("log/")).count(), 1);
    assert_eq!(k.iter().filter(|x| x.starts_with("asset/")).count(), 12);
    assert!(k.iter().filter(|x| x.starts_with("lib/")).count() > 50);
    let unique: std::collections::HashSet<_> = k.iter().collect();
    assert_eq!(unique.len(), k.len(), "no duplicate jobs");
}

#[test]
fn destinations_stay_under_the_data_dir_and_urls_are_https() {
    let v: VersionJson = load("mc-26.3.json");
    let a: AssetIndex = load("assets-index-34.trimmed.json");
    let paths = Paths::new("/data/RL");
    for j in jobs_for(&v, &a, &paths, &env(Os::Linux)).unwrap() {
        assert!(j.dest.starts_with("/data/RL"), "{:?}", j.dest);
        assert!(j.url.starts_with("https://"), "{}", j.url);
    }
}

#[test]
fn hostile_library_path_is_rejected() {
    let mut v: VersionJson = load("mc-26.3.json");
    let a: AssetIndex = load("assets-index-34.trimmed.json");
    v.libraries[0].downloads.artifact.path = "../../etc/passwd".into();
    v.libraries[0].rules.clear();
    let r = jobs_for(&v, &a, &Paths::new("/data/RL"), &env(Os::Linux));
    assert!(r.is_err());
}

#[test]
fn asset_objects_land_in_hash_prefix_dirs() {
    let v: VersionJson = load("mc-26.3.json");
    let a: AssetIndex = load("assets-index-34.trimmed.json");
    let jobs = jobs_for(&v, &a, &Paths::new("/data/RL"), &env(Os::Linux)).unwrap();
    let j = jobs.iter().find(|j| j.key.starts_with("asset/")).unwrap();
    let h = j.hash.hex();
    assert!(j.dest.ends_with(format!("objects/{}/{h}", &h[..2])));
    assert!(j.url.ends_with(&format!("/{}/{h}", &h[..2])));
}

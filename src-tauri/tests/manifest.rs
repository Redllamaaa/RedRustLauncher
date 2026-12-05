//! Parse the real 26.3 fixtures and the checked-in server manifest.

use redlauncher_lib::manifest::Manifest;
use redlauncher_lib::version::{Arg, AssetIndex, VersionJson};

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn real_26_3_version_json_parses() {
    let v: VersionJson = serde_json::from_str(&fixture("mc-26.3.json")).unwrap();
    assert_eq!(v.id, "26.3");
    assert_eq!(v.main_class, "net.minecraft.client.main.Main");
    // The Java major must come from the JSON; 26.3 asks for 25.
    assert_eq!(v.java_version.major_version, 25);
    assert_eq!(v.asset_index.id, "34");
    assert!(v.libraries.len() > 100);
    assert!(!v.arguments.default_user_jvm.is_empty());
    assert!(v.logging.is_some());
}

#[test]
fn natives_are_plain_libraries_with_os_rules() {
    let v: VersionJson = serde_json::from_str(&fixture("mc-26.3.json")).unwrap();
    let linux_native = v
        .libraries
        .iter()
        .find(|l| l.name.ends_with(":natives-linux") && l.name.contains("lwjgl"))
        .expect("an lwjgl linux natives library");
    let os = linux_native.rules[0].os.as_ref().unwrap();
    assert_eq!(os.name.as_deref(), Some("linux"));
    assert!(linux_native.downloads.artifact.url.starts_with("https://"));
}

#[test]
fn quick_play_multiplayer_argument_exists() {
    let v: VersionJson = serde_json::from_str(&fixture("mc-26.3.json")).unwrap();
    let found = v.arguments.game.iter().any(|a| match a {
        Arg::Conditional { rules, value } => {
            rules
                .iter()
                .any(|r| r.features.get("is_quick_play_multiplayer") == Some(&true))
                && value.as_slice().first().map(String::as_str) == Some("--quickPlayMultiplayer")
        }
        Arg::Plain(_) => false,
    });
    assert!(
        found,
        "--quickPlayMultiplayer must be gated on is_quick_play_multiplayer"
    );
}

#[test]
fn asset_index_fixture_parses() {
    let a: AssetIndex = serde_json::from_str(&fixture("assets-index-34.trimmed.json")).unwrap();
    assert_eq!(a.objects.len(), 12);
    assert!(a.objects.values().all(|o| o.hash.len() == 40));
}

#[test]
fn checked_in_server_manifest_is_valid() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../server/manifest.json");
    let m = Manifest::parse(&std::fs::read_to_string(p).unwrap()).unwrap();
    assert_eq!(m.minecraft, "26.3");
}

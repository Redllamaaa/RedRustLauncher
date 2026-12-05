//! Fabric profile parsing and merge onto the real 26.3 vanilla JSON.

use redlauncher_lib::auth::Session;
use redlauncher_lib::fabric::{jobs_for, maven_path, merge, parse_profile, profile_url};
use redlauncher_lib::launch::build_plan;
use redlauncher_lib::paths::Paths;
use redlauncher_lib::rules::{Env, Os};
use redlauncher_lib::version::VersionJson;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(p).unwrap()
}
fn vanilla() -> VersionJson {
    serde_json::from_str(&fixture("mc-26.3.json")).unwrap()
}
fn profile() -> redlauncher_lib::fabric::FabricProfile {
    parse_profile(&fixture("fabric-26.3-0.20.1.json")).unwrap()
}
fn env() -> Env {
    Env {
        os: Os::Linux,
        arch: "x86_64".into(),
        os_version: None,
        features: BTreeMap::new(),
    }
}

#[test]
fn profile_url_targets_fabric_meta() {
    assert_eq!(
        profile_url("26.3", "0.20.1"),
        "https://meta.fabricmc.net/v2/versions/loader/26.3/0.20.1/profile/json"
    );
}

#[test]
fn maven_coordinates_become_repository_paths() {
    assert_eq!(
        maven_path("net.fabricmc:fabric-loader:0.20.1").unwrap(),
        "net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar"
    );
    assert_eq!(
        maven_path("a.b:c:1.0:natives").unwrap(),
        "a/b/c/1.0/c-1.0-natives.jar"
    );
    assert_eq!(
        maven_path("net.fabricmc:sponge-mixin:0.17.5+mixin.0.8.7").unwrap(),
        "net/fabricmc/sponge-mixin/0.17.5+mixin.0.8.7/sponge-mixin-0.17.5+mixin.0.8.7.jar"
    );
}

#[test]
fn hostile_or_malformed_coordinates_are_rejected() {
    for bad in [
        "a:b",
        "",
        "../x:y:1",
        "a:..:1",
        "a/b:c:1",
        "a:b:1\\2",
        "a:b:",
        ":b:1",
        "a:b:1:c:d:e",
    ] {
        assert!(maven_path(bad).is_err(), "{bad:?} should be rejected");
    }
}

#[test]
fn fixture_profile_parses() {
    let p = profile();
    assert_eq!(p.inherits_from, "26.3");
    assert_eq!(
        p.main_class,
        "net.fabricmc.loader.impl.launch.knot.KnotClient"
    );
    assert_eq!(p.libraries.len(), 7);
    let unhashed: Vec<_> = p
        .libraries
        .iter()
        .filter(|l| l.sha1.is_none() && l.sha256.is_none())
        .collect();
    assert_eq!(unhashed.len(), 1, "only the loader itself lacks a hash");
    assert_eq!(unhashed[0].name, "net.fabricmc:fabric-loader:0.20.1");
}

#[test]
fn merge_takes_fabrics_main_class_but_keeps_vanilla_identity() {
    let m = merge(&vanilla(), &profile()).unwrap();
    assert_eq!(
        m.main_class,
        "net.fabricmc.loader.impl.launch.knot.KnotClient"
    );
    assert_eq!(
        m.id, "26.3",
        "client jar, --version and assets still key off vanilla"
    );
    assert_eq!(m.asset_index.id, "34");
    assert_eq!(m.java_version.major_version, 25);
}

#[test]
fn merge_is_the_union_of_libraries_with_fabric_first_and_no_duplicates() {
    let v = vanilla();
    let m = merge(&v, &profile()).unwrap();
    // Identity is group:artifact[:classifier]; vanilla has one natives jar per OS.
    let ga = |n: &str| {
        let p: Vec<&str> = n.split(':').collect();
        [p[0], p[1], p.get(3).copied().unwrap_or("")].join(":")
    };
    let keys: Vec<String> = m.libraries.iter().map(|l| ga(&l.name)).collect();
    let unique: HashSet<_> = keys.iter().collect();
    assert_eq!(
        unique.len(),
        keys.len(),
        "one entry per group:artifact:classifier"
    );
    assert_eq!(keys[0], "org.ow2.asm:asm:", "child libraries come first");
    assert!(keys.contains(&"net.fabricmc:fabric-loader:".to_string()));
    let parent: HashSet<_> = v.libraries.iter().map(|l| ga(&l.name)).collect();
    let child: HashSet<_> = profile().libraries.iter().map(|l| ga(&l.name)).collect();
    assert_eq!(unique.len(), parent.union(&child).count());
}

#[test]
fn merge_concatenates_jvm_and_game_arguments() {
    let v = vanilla();
    let m = merge(&v, &profile()).unwrap();
    assert_eq!(m.arguments.game.len(), v.arguments.game.len());
    assert_eq!(m.arguments.jvm.len(), v.arguments.jvm.len() + 3);
    assert_eq!(
        m.arguments.default_user_jvm.len(),
        v.arguments.default_user_jvm.len()
    );
}

#[test]
fn merge_rejects_a_profile_for_another_minecraft_version() {
    let mut p = profile();
    p.inherits_from = "26.2".into();
    assert!(merge(&vanilla(), &p).is_err());
}

#[test]
fn download_jobs_refuse_an_unhashed_library_until_it_is_resolved() {
    let paths = Paths::new("/data/RL");
    let mut p = profile();
    assert!(jobs_for(&p, &paths).is_err());
    let loader = p
        .libraries
        .iter_mut()
        .find(|l| l.name.contains("fabric-loader"))
        .unwrap();
    loader.sha1 = Some("0".repeat(40));
    let jobs = jobs_for(&p, &paths).unwrap();
    assert_eq!(jobs.len(), 7);
    for j in &jobs {
        assert!(
            j.url.starts_with("https://maven.fabricmc.net/"),
            "{}",
            j.url
        );
        assert!(j.dest.starts_with("/data/RL/libraries/"));
        assert!(j.key.starts_with("lib/"));
    }
}

#[test]
fn a_merged_profile_launches_through_knot_with_the_loader_on_the_classpath() {
    let m = merge(&vanilla(), &profile()).unwrap();
    let s = Session {
        access_token: "t".into(),
        uuid: "u".into(),
        name: "n".into(),
        expires_in: 1,
    };
    let plan = build_plan(
        &m,
        &Paths::new("/data/RL"),
        &env(),
        Path::new("/j/java"),
        &s,
        "x.example",
    )
    .unwrap();
    assert!(plan
        .args
        .contains(&"net.fabricmc.loader.impl.launch.knot.KnotClient".to_string()));
    assert!(!plan
        .args
        .contains(&"net.minecraft.client.main.Main".to_string()));
    let cp = &plan.args[plan.args.iter().position(|a| a == "-cp").unwrap() + 1];
    assert!(cp.contains("/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar"));
    assert!(cp.ends_with("/versions/26.3/26.3.jar"));
    assert!(plan.args.contains(&"-XX:-UseBASE64Intrinsics".to_string()));
}

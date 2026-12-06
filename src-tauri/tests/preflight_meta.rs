//! Task 10: `fabric.mod.json` reading and Fabric version predicates.
//! Predicates and versions below are copied from the mods in `server/manifest.json`.

use std::io::{Cursor, Write};

use redlauncher_lib::preflight::meta::{self, Environment, MetaError};
use redlauncher_lib::preflight::version::{check_ranges, Check, Predicate, Version};

fn v(s: &str) -> Version {
    Version::parse(s)
}

fn matches(pred: &str, version: &str) -> bool {
    Predicate::parse(pred)
        .unwrap_or_else(|e| panic!("{pred:?} should parse: {e}"))
        .matches(&v(version))
}

// ---- versions -------------------------------------------------------------

#[test]
fn comparison_table() {
    // (predicate, version, expected)
    let table = [
        // comparators
        (">=0.20.1", "0.20.1", true),
        (">=0.20.1", "0.20.0", false),
        (">0.20.1", "0.20.1", false),
        ("<=0.20.1", "0.20.1", true),
        ("<0.20.1", "0.20.1", false),
        ("=0.9.2", "0.9.2", true),
        ("=0.9.2", "0.9.3", false),
        ("0.9.2", "0.9.2", true), // bare version means equals
        // missing components count as zero
        (">=0.15", "0.15.0", true),
        (">=26.3", "26.3", true),
        ("=26.3", "26.3.0", true),
        (">=26.1", "26.3", true),
        // components compare numerically, not as text
        (">=0.9.10", "0.9.9", false),
        ("<0.160.6+26.3", "0.99.0", true),
        // build metadata is ignored
        ("=0.9.2+mc26.3", "0.9.2", true),
        (">=0.9.2", "0.9.2+mc26.3", true),
        (">=12.0.0+26.3", "12.0.0", true),
        // ranges: space means AND
        (">26.2 <26.4", "26.3", true),
        (">26.2 <26.4", "26.4", false),
        (">=26.3 <26.3.1", "26.3", true),
        (">=26.3 <26.3.1", "26.3.1", false),
        (">=0.6.2 <0.7", "0.6.9", true),
        (">=0.6.2 <0.7", "0.7.0", false),
        // wildcards
        ("*", "anything-at-all", true),
        ("*", "1.2.3", true),
        ("26.3.x", "26.3", true),
        ("26.3.x", "26.3.7", true),
        ("26.3.x", "26.4.0", false),
        ("26.x", "26.9.1", true),
        ("26.x", "27.0.0", false),
        ("0.9.x", "0.9.2", true),
        ("0.9.x", "0.10.0", false),
        // tilde: same minor
        ("~26.3", "26.3.9", true),
        ("~26.3", "26.4.0", false),
        ("~26.3", "26.2.9", false),
        ("~0.12.1+26.3", "0.12.5", true),
        ("~0.12.1+26.3", "0.12.0", false),
        ("~0.12.1+26.3", "0.13.0", false),
        // caret: same major
        ("^26.3", "26.9.0", true),
        ("^26.3", "27.0.0", false),
        ("^26.3", "26.2.0", false),
        // OR
        ("<1.0.0 || >=2.0.0", "2.1.0", true),
        ("<1.0.0 || >=2.0.0", "1.5.0", false),
    ];
    for (pred, version, want) in table {
        assert_eq!(matches(pred, version), want, "{pred} vs {version}");
    }
}

#[test]
fn trailing_dash_excludes_prereleases_of_the_bound() {
    // Mods write `<0.29.0-` to mean "below every 0.29.0, prereleases included".
    assert!(matches("<0.29.0-", "0.28.9"));
    assert!(!matches("<0.29.0-", "0.29.0-alpha.1"));
    assert!(!matches("<0.29.0-", "0.29.0"));
    // `~26.3-` (fabric-api) accepts 26.3 and 26.3.x but not 26.4 prereleases.
    assert!(matches("~26.3-", "26.3"));
    assert!(matches("~26.3-", "26.3.4"));
    assert!(matches("~26.3-", "26.3.0-rc.1"));
    assert!(!matches("~26.3-", "26.4.0-alpha.1"));
    // `>=26.3-` accepts release candidates of 26.3.
    assert!(matches(">=26.3-", "26.3.0-rc.1"));
    assert!(!matches(">=26.3", "26.3.0-rc.1"));
}

#[test]
fn prerelease_ordering() {
    assert!(matches(">=1.0.0-alpha", "1.0.0-beta"));
    assert!(matches(">=1.0.0-alpha.2", "1.0.0-alpha.10")); // numeric identifiers
    assert!(!matches(">=1.0.0-alpha.10", "1.0.0-alpha.2"));
    assert!(matches(">=1.0.0-beta", "1.0.0")); // a release beats its prereleases
    assert!(matches("<1.0.0", "1.0.0-rc.1"));
    assert!(matches("<=1.6.0-beta.2", "1.6.0-beta.1"));
    assert!(matches(">=1.0.0-1", "1.0.0-alpha")); // numbers sort below words
}

#[test]
fn real_versions_from_the_manifest_mods() {
    // (installed version, predicate that the real mods declare against it)
    let table = [
        ("26.3", "26.3.x"),            // sodium on minecraft
        ("26.3", "~26.3"),             // easyanvils on minecraft
        ("26.3", "~26.3-"),            // fabric-api on minecraft
        ("0.20.1", ">=0.19.3"),        // fabric-api on fabricloader
        ("25", ">=25"),                // fabric-api on java
        ("0.167.0+26.3", ">=0.163.0"), // fabric-api itself
        ("0.167.0+26.3", ">=0.162.0+26.3"),
        ("0.9.2+mc26.3", ">=0.9.2"),                  // sodium
        ("3.9.7+26.3-fabric", ">=3.9.7+26.3-fabric"), // yacl, build with dash
        ("26.3.19", "*"),                             // puzzleslib
        ("5.27.20-build.2", ">=5.27.0"),              // modernfix: prerelease-looking suffix
        ("1.17.1+26.3", ">=1.17.0"),
    ];
    for (version, pred) in table {
        // 5.27.20-build.2 is a prerelease of 5.27.20, which is >= 5.27.0
        assert!(matches(pred, version), "{pred} vs {version}");
    }
}

#[test]
fn every_real_predicate_parses() {
    // All distinct shapes found in the 95 mods of the owner's folder.
    let all = [
        "*",
        "0.9.x",
        "26.3.x",
        "26.x",
        "<0.29.0-",
        "<0.160.5+26.3",
        "<2.0.2-1.21.2",
        "<=21.0.11",
        "<=3.4.0-fabric",
        "=2.2.2",
        "=0.9.2+mc26.3",
        ">26.2 <26.4",
        ">=0.29.0- <0.30.0-",
        ">=0.9.3- <=0.9.3",
        ">=1.12-",
        ">=1.14.1+kotlin.2.4.20",
        ">=18.0.0-alpha.8",
        ">=26.3 <26.4",
        ">=26.3- <=26.3",
        ">=26.3-rc.1",
        ">=26.3.0 <26.4.0-0",
        ">=3.0.4+fcdff87f2d",
        ">=4.1.9+ffef5f672d",
        ">=17",
        "^26.3",
        "~0.12.1+26.3",
        "~26.3",
        "~26.3-",
        "<26.2-1.11.0",
        "<31.0.0.5",
        "<=1.21-4.3",
        ">=8.40",
        "<0.9",
        "<=0.3",
        "0.9.2",
        "0.9.3",
    ];
    for p in all {
        assert!(Predicate::parse(p).is_ok(), "{p:?} should parse");
    }
}

#[test]
fn four_component_and_odd_versions() {
    assert!(matches("<31.0.0.5", "31.0.0.4"));
    assert!(!matches("<31.0.0.5", "31.0.0.5"));
    assert!(matches(">=26.3.0 <26.4.0-0", "26.3.9"));
    // Not numeric at the front: compared for equality only.
    assert!(matches("=nightly", "nightly"));
    assert!(!matches("=nightly", "release"));
    assert!(!matches(">=1.0", "nightly"));
}

#[test]
fn unparseable_predicates_are_errors_not_panics() {
    for bad in [
        "", "   ", ">=", ">= 1.2", "1.2.3 ||", "|| 1.2", ">=a.b", "1.x.3", "~", "!!",
    ] {
        assert!(Predicate::parse(bad).is_err(), "{bad:?} should be rejected");
    }
}

#[test]
fn check_ranges_gives_a_warning_marker_for_junk() {
    let installed = v("1.0.0");
    assert_eq!(check_ranges(&[">=1.0.0".into()], &installed), Check::Yes);
    assert_eq!(check_ranges(&[">=2.0.0".into()], &installed), Check::No);
    // An array of ranges is an OR.
    assert_eq!(
        check_ranges(&["<0.5".into(), ">=1.0.0".into()], &installed),
        Check::Yes
    );
    // A predicate we can't read never blocks: it comes back as Unparseable.
    match check_ranges(&[">=".into()], &installed) {
        Check::Unparseable(p) => assert_eq!(p, ">="),
        other => panic!("expected Unparseable, got {other:?}"),
    }
    // A readable range that matches still wins over an unreadable one.
    assert_eq!(
        check_ranges(&[">=".into(), ">=1.0.0".into()], &installed),
        Check::Yes
    );
}

// ---- fabric.mod.json ------------------------------------------------------

fn fixture(name: &str) -> String {
    let p = format!(
        "{}/tests/fixtures/mods/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

#[test]
fn parses_the_real_sodium_metadata() {
    let m = meta::parse_mod_json(&fixture("sodium")).unwrap();
    assert_eq!(m.id, "sodium");
    assert_eq!(m.version, "0.9.2+mc26.3");
    let dep = |id: &str| {
        m.depends
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("{id}"))
    };
    assert_eq!(dep("minecraft").ranges, ["26.3.x"]);
    assert_eq!(dep("fabricloader").ranges, [">=0.16.0"]);
    assert!(m
        .breaks
        .iter()
        .any(|r| r.id == "iris" && r.ranges == ["<=1.11.2"]));
    assert!(m
        .breaks
        .iter()
        .any(|r| r.id == "embeddium" && r.ranges == ["*"]));
}

#[test]
fn parses_mods_with_provides_and_nested_jars() {
    let sodium = meta::parse_mod_json(&fixture("sodium")).unwrap();
    assert_eq!(sodium.provides, ["indium"]);
    let api = meta::parse_mod_json(&fixture("fabric-api")).unwrap();
    assert_eq!(api.id, "fabric-api");
    assert_eq!(api.nested_files.len(), 45, "fabric-api nests its modules");
    assert!(api.nested_files.iter().all(|f| f.ends_with(".jar")));
}

#[test]
fn every_real_fixture_parses_and_its_predicates_are_readable() {
    let dir = format!("{}/tests/fixtures/mods", env!("CARGO_MANIFEST_DIR"));
    let mut count = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let m = meta::parse_mod_json(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for r in m.depends.iter().chain(&m.breaks).chain(&m.conflicts) {
            for range in &r.ranges {
                assert!(
                    Predicate::parse(range).is_ok(),
                    "{}: {} {range}",
                    m.id,
                    r.id
                );
            }
        }
        count += 1;
    }
    assert!(count >= 15, "fixtures went missing: {count}");
}

#[test]
fn value_may_be_a_string_or_an_array() {
    let m = meta::parse_mod_json(
        r#"{"schemaVersion":1,"id":"a","version":"1.0.0",
            "depends":{"b":">=1.0.0","c":["<1.0.0",">=2.0.0"]},
            "recommends":{"d":"*"},"suggests":{"e":"*"},
            "provides":["old-a",{"id":"newer-a","version":"1.0.0"}],
            "environment":"client"}"#,
    )
    .unwrap();
    assert_eq!(m.depends[0].ranges, [">=1.0.0"]);
    assert_eq!(m.depends[1].ranges, ["<1.0.0", ">=2.0.0"]);
    assert_eq!(m.recommends[0].id, "d");
    assert_eq!(m.suggests[0].id, "e");
    assert_eq!(m.provides, ["old-a", "newer-a"]);
    assert_eq!(m.environment, Environment::Client);
}

#[test]
fn defaults_when_fields_are_missing() {
    let m = meta::parse_mod_json(r#"{"schemaVersion":1,"id":"a","version":"1"}"#).unwrap();
    assert_eq!(m.environment, Environment::Both);
    assert!(m.depends.is_empty() && m.breaks.is_empty() && m.provides.is_empty());
}

#[test]
fn environment_values() {
    for (text, want) in [
        ("*", Environment::Both),
        ("client", Environment::Client),
        ("server", Environment::Server),
    ] {
        let m = meta::parse_mod_json(&format!(
            r#"{{"schemaVersion":1,"id":"a","version":"1","environment":"{text}"}}"#
        ))
        .unwrap();
        assert_eq!(m.environment, want, "{text}");
    }
}

#[test]
fn raw_control_characters_inside_strings_are_tolerated() {
    // Real mods (entity_texture_features and others) ship a raw newline/tab in a
    // description. Fabric's lenient reader accepts it, so we must too.
    let text = "{\"schemaVersion\":1,\"id\":\"etf\",\"version\":\"7.2.6\",\"description\":\"line one\nline\ttwo\"}";
    assert_eq!(meta::parse_mod_json(text).unwrap().id, "etf");
}

#[test]
fn bad_json_and_missing_fields_are_reported() {
    assert!(matches!(
        meta::parse_mod_json("not json"),
        Err(MetaError::BadJson(_))
    ));
    assert!(matches!(
        meta::parse_mod_json(r#"{"schemaVersion":1,"version":"1"}"#),
        Err(MetaError::BadJson(_))
    ));
    assert!(matches!(
        meta::parse_mod_json(r#"{"schemaVersion":1,"id":"x"}"#),
        Err(MetaError::BadJson(_))
    ));
}

// ---- jars -----------------------------------------------------------------

fn make_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn mod_json(id: &str, extra: &str) -> String {
    format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1.0.0"{extra}}}"#)
}

#[test]
fn reads_a_jar_from_disk() {
    let dir = tempdir("jar-disk");
    let path = dir.join("a.jar");
    std::fs::write(
        &path,
        make_jar(&[("fabric.mod.json", mod_json("a", "").as_bytes())]),
    )
    .unwrap();
    assert_eq!(meta::read_jar(&path).unwrap().id, "a");
}

#[test]
fn reads_nested_jars() {
    let inner = make_jar(&[("fabric.mod.json", mod_json("inner", "").as_bytes())]);
    let outer_json = mod_json("outer", r#","jars":[{"file":"META-INF/jars/inner.jar"}]"#);
    let outer = make_jar(&[
        ("fabric.mod.json", outer_json.as_bytes()),
        ("META-INF/jars/inner.jar", &inner),
    ]);
    let m = meta::read_jar_bytes(&outer).unwrap();
    assert_eq!(m.id, "outer");
    assert_eq!(m.nested.len(), 1);
    assert_eq!(m.nested[0].id, "inner");
}

#[test]
fn a_nested_jar_that_is_listed_but_absent_is_an_error() {
    let outer_json = mod_json("outer", r#","jars":[{"file":"META-INF/jars/gone.jar"}]"#);
    let outer = make_jar(&[("fabric.mod.json", outer_json.as_bytes())]);
    assert!(matches!(
        meta::read_jar_bytes(&outer),
        Err(MetaError::Nested { .. })
    ));
}

#[test]
fn a_jar_without_fabric_mod_json_reports_cleanly() {
    let jar = make_jar(&[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n")]);
    assert!(matches!(
        meta::read_jar_bytes(&jar),
        Err(MetaError::NoModJson)
    ));
}

#[test]
fn a_file_that_is_not_a_zip_reports_cleanly() {
    assert!(matches!(
        meta::read_jar_bytes(b"this is not a jar"),
        Err(MetaError::NotAJar(_))
    ));
}

#[test]
fn self_nesting_jars_do_not_recurse_forever() {
    // a.jar lists itself as nested; reading must stop at the depth limit.
    fn nest(level: usize) -> Vec<u8> {
        let json = mod_json(&format!("m{level}"), r#","jars":[{"file":"in.jar"}]"#);
        if level == 0 {
            return make_jar(&[("fabric.mod.json", mod_json("leaf", "").as_bytes())]);
        }
        make_jar(&[
            ("fabric.mod.json", json.as_bytes()),
            ("in.jar", &nest(level - 1)),
        ])
    }
    assert!(matches!(
        meta::read_jar_bytes(&nest(8)),
        Err(MetaError::TooDeep)
    ));
    assert!(meta::read_jar_bytes(&nest(2)).is_ok());
}

fn tempdir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("redlauncher-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Manual check against a real mods folder:
/// `REDLAUNCHER_MODS_DIR=~/.../mods cargo test --test preflight_meta real_folder -- --ignored --nocapture`
#[test]
#[ignore]
fn real_folder_reads_every_jar_quickly() {
    let dir = std::env::var("REDLAUNCHER_MODS_DIR").expect("set REDLAUNCHER_MODS_DIR");
    let start = std::time::Instant::now();
    let (mut ok, mut nested, mut bad) = (0, 0, Vec::new());
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "jar") {
            match meta::read_jar(&p) {
                Ok(m) => {
                    ok += 1;
                    nested += m.nested.len();
                }
                Err(e) => bad.push(format!("{}: {e}", p.display())),
            }
        }
    }
    println!(
        "{ok} jars, {nested} nested mods, {:?}, failures: {bad:?}",
        start.elapsed()
    );
    assert!(bad.is_empty());
}

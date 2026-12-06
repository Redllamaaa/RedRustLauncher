//! Task 11: one test per row of the spec's preflight check table, plus the
//! crash-report summary.

use redlauncher_lib::crash;
use redlauncher_lib::preflight::checks::{check, Context, Issue, Jar, Severity};
use redlauncher_lib::preflight::meta::{self, MetaError};

fn ctx() -> Context {
    Context {
        minecraft: "26.3".into(),
        loader: "0.20.1".into(),
        java_major: 25,
        required_java_major: Some(25),
        minecraft_exists: None,
        loader_exists: None,
        classpath_mods: Vec::new(),
    }
}

/// A mod jar whose metadata is `extra` fields on top of id and version.
fn jar(file: &str, id: &str, version: &str, extra: &str) -> Jar {
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"{version}"{extra}}}"#);
    Jar {
        file: file.into(),
        meta: Ok(meta::parse_mod_json(&json).unwrap()),
    }
}

fn errors(issues: &[Issue]) -> Vec<&Issue> {
    issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .collect()
}

fn warnings(issues: &[Issue]) -> Vec<&Issue> {
    issues
        .iter()
        .filter(|i| i.severity == Severity::Warning)
        .collect()
}

#[test]
fn a_consistent_set_has_no_issues() {
    let jars = [
        jar(
            "api.jar",
            "fabric-api",
            "0.167.0+26.3",
            r#","depends":{"minecraft":"~26.3-","fabricloader":">=0.19.3","java":">=25"}"#,
        ),
        jar(
            "a.jar",
            "a",
            "1.0.0",
            r#","depends":{"fabric-api":"*","minecraft":"26.3.x"}"#,
        ),
    ];
    assert_eq!(check(&ctx(), &jars), vec![]);
}

// Row: every `depends` entry is present

#[test]
fn missing_mod_dependency_is_an_error_naming_both_mods() {
    let jars = [jar(
        "a.jar",
        "a",
        "1.0.0",
        r#","depends":{"fabric-api":"*"}"#,
    )];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].mod_id.as_deref(), Some("a"));
    assert!(e[0].message.contains("fabric-api"), "{}", e[0].message);
    assert!(e[0].message.contains("not installed"), "{}", e[0].message);
}

#[test]
fn a_provides_alias_satisfies_a_dependency() {
    let jars = [
        jar("s.jar", "sodium", "0.9.2", r#","provides":["indium"]"#),
        jar("a.jar", "a", "1.0.0", r#","depends":{"indium":"*"}"#),
    ];
    assert!(errors(&check(&ctx(), &jars)).is_empty());
}

#[test]
fn a_mod_nested_inside_another_jar_satisfies_a_dependency() {
    // fabric-api ships its modules as nested jars.
    let mut api = jar("api.jar", "fabric-api", "0.167.0", "");
    let inner = jar("", "fabric-resource-loader-v0", "3.0.0", "")
        .meta
        .unwrap();
    api.meta.as_mut().unwrap().nested.push(inner);
    let jars = [
        api,
        jar(
            "a.jar",
            "a",
            "1.0.0",
            r#","depends":{"fabric-resource-loader-v0":"*"}"#,
        ),
    ];
    assert!(errors(&check(&ctx(), &jars)).is_empty());
}

#[test]
fn builtin_dependencies_minecraft_loader_and_java_are_provided_by_the_context() {
    let jars = [jar(
        "a.jar",
        "a",
        "1.0.0",
        r#","depends":{"minecraft":"26.3.x","fabricloader":">=0.20.1","java":">=21"}"#,
    )];
    assert!(check(&ctx(), &jars).is_empty());
}

#[test]
fn the_highest_version_wins_when_nested_jars_share_an_id() {
    // modernfix nests mixinextras 0.5.4; the loader's own copy is 0.5.5.
    let mut older = jar("m.jar", "modernfix", "5.0.0", "");
    older
        .meta
        .as_mut()
        .unwrap()
        .nested
        .push(jar("", "mixinextras", "0.5.4", "").meta.unwrap());
    let mut c = ctx();
    c.classpath_mods
        .push(jar("", "mixinextras", "0.5.5", "").meta.unwrap());
    let jars = [
        older,
        jar(
            "l.jar",
            "lithium",
            "1.0.0",
            r#","depends":{"mixinextras":">=0.5.5"}"#,
        ),
    ];
    assert!(check(&c, &jars).is_empty());
    // Without the loader's copy only 0.5.4 exists, and lithium is rightly refused.
    assert_eq!(errors(&check(&ctx(), &jars)).len(), 1);
}

#[test]
fn a_higher_nested_version_beats_a_lower_one_regardless_of_order() {
    let mut a = jar("a.jar", "a", "1.0.0", "");
    a.meta
        .as_mut()
        .unwrap()
        .nested
        .push(jar("", "lib", "2.0.0", "").meta.unwrap());
    let mut b = jar("b.jar", "b", "1.0.0", "");
    b.meta
        .as_mut()
        .unwrap()
        .nested
        .push(jar("", "lib", "1.0.0", "").meta.unwrap());
    let user = jar("u.jar", "u", "1.0.0", r#","depends":{"lib":">=2.0.0"}"#);
    assert!(check(&ctx(), &[a, b, user]).is_empty());
}

// Row: each dependency's installed version satisfies the declared range

#[test]
fn dependency_out_of_range_is_an_error_with_both_versions() {
    let jars = [
        jar("lib.jar", "lib", "1.0.0", ""),
        jar("a.jar", "a", "1.0.0", r#","depends":{"lib":">=2.0.0"}"#),
    ];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert!(
        e[0].message.contains(">=2.0.0") && e[0].message.contains("1.0.0"),
        "{}",
        e[0].message
    );
}

#[test]
fn mod_built_for_another_minecraft_version_is_an_error() {
    let jars = [jar(
        "a.jar",
        "a",
        "1.0.0",
        r#","depends":{"minecraft":"~26.2"}"#,
    )];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert!(
        e[0].message.contains("minecraft") && e[0].message.contains("26.3"),
        "{}",
        e[0].message
    );
}

#[test]
fn an_array_of_ranges_is_satisfied_by_any_of_them() {
    let jars = [
        jar("lib.jar", "lib", "3.0.0", ""),
        jar(
            "a.jar",
            "a",
            "1.0.0",
            r#","depends":{"lib":["<1.0.0",">=3.0.0"]}"#,
        ),
    ];
    assert!(check(&ctx(), &jars).is_empty());
}

#[test]
fn an_unreadable_range_is_a_warning_never_an_error() {
    let jars = [
        jar("lib.jar", "lib", "1.0.0", ""),
        jar("a.jar", "a", "1.0.0", r#","depends":{"lib":">="}"#),
    ];
    let issues = check(&ctx(), &jars);
    assert!(errors(&issues).is_empty(), "{issues:?}");
    assert_eq!(warnings(&issues).len(), 1);
}

// Row: no `breaks` entry matches an installed mod

#[test]
fn breaks_matching_an_installed_mod_is_an_error() {
    let jars = [
        jar("iris.jar", "iris", "1.8.0", ""),
        jar(
            "s.jar",
            "sodium",
            "0.9.2",
            r#","breaks":{"iris":"<=1.11.2"}"#,
        ),
    ];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert!(
        e[0].message.contains("iris") && e[0].message.contains("sodium"),
        "{}",
        e[0].message
    );
}

#[test]
fn breaks_that_does_not_match_or_is_absent_is_fine() {
    let jars = [
        jar("iris.jar", "iris", "1.11.7", ""),
        jar(
            "s.jar",
            "sodium",
            "0.9.2",
            r#","breaks":{"iris":"<=1.11.2","embeddium":"*","canvas":"*"}"#,
        ),
    ];
    assert!(check(&ctx(), &jars).is_empty());
}

// Row: conflicts, and missing recommends/suggests, are warnings

#[test]
fn conflicts_with_an_installed_mod_is_a_warning() {
    let jars = [
        jar("b.jar", "b", "1.0.0", ""),
        jar("a.jar", "a", "1.0.0", r#","conflicts":{"b":"*"}"#),
    ];
    let issues = check(&ctx(), &jars);
    assert!(errors(&issues).is_empty());
    assert_eq!(warnings(&issues).len(), 1);
}

#[test]
fn missing_recommends_and_suggests_are_warnings() {
    let jars = [jar(
        "a.jar",
        "a",
        "1.0.0",
        r#","recommends":{"r":"*"},"suggests":{"s":"*"}"#,
    )];
    let issues = check(&ctx(), &jars);
    assert!(errors(&issues).is_empty());
    assert_eq!(warnings(&issues).len(), 2);
}

#[test]
fn present_recommends_raise_nothing() {
    let jars = [
        jar("r.jar", "r", "1.0.0", ""),
        jar("a.jar", "a", "1.0.0", r#","recommends":{"r":"*"}"#),
    ];
    assert!(check(&ctx(), &jars).is_empty());
}

// Row: the same mod id twice

#[test]
fn the_same_mod_id_twice_is_an_error_naming_both_files() {
    let jars = [
        jar("a-1.0.jar", "a", "1.0.0", ""),
        jar("a-2.0.jar", "a", "2.0.0", ""),
    ];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert!(
        e[0].message.contains("a-1.0.jar") && e[0].message.contains("a-2.0.jar"),
        "{}",
        e[0].message
    );
}

// Row: jar is not a valid zip, or has no fabric.mod.json

#[test]
fn a_corrupt_jar_is_an_error_naming_the_file() {
    let jars = [Jar {
        file: "bad.jar".into(),
        meta: Err(MetaError::NotAJar("eof".into())),
    }];
    let issues = check(&ctx(), &jars);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].file.as_deref(), Some("bad.jar"));
}

#[test]
fn a_jar_with_no_mod_json_is_an_error() {
    let jars = [Jar {
        file: "lib.jar".into(),
        meta: Err(MetaError::NoModJson),
    }];
    let issues = check(&ctx(), &jars);
    assert_eq!(errors(&issues).len(), 1);
    assert!(errors(&issues)[0].message.contains("fabric.mod.json"));
}

// Row: Java runtime major >= what the version JSON requires

#[test]
fn java_older_than_the_version_requires_is_an_error() {
    let mut c = ctx();
    c.java_major = 21;
    let issues = check(&c, &[]);
    let e = errors(&issues);
    assert_eq!(e.len(), 1);
    assert!(
        e[0].message.contains("21") && e[0].message.contains("25"),
        "{}",
        e[0].message
    );
}

#[test]
fn java_equal_or_newer_is_fine() {
    let mut c = ctx();
    c.java_major = 27;
    assert!(check(&c, &[]).is_empty());
}

// Row: Minecraft version and Fabric loader exist upstream

#[test]
fn a_minecraft_version_that_does_not_exist_is_an_error() {
    let mut c = ctx();
    c.minecraft_exists = Some(false);
    let issues = check(&c, &[]);
    assert_eq!(errors(&issues).len(), 1);
    assert!(errors(&issues)[0].message.contains("26.3"));
}

#[test]
fn a_loader_that_does_not_exist_is_an_error() {
    let mut c = ctx();
    c.loader_exists = Some(false);
    let issues = check(&c, &[]);
    assert_eq!(errors(&issues).len(), 1);
    assert!(errors(&issues)[0].message.contains("0.20.1"));
}

#[test]
fn unknown_upstream_state_raises_nothing() {
    // None means "not checked" (offline client); Some(true) means confirmed.
    let mut c = ctx();
    c.minecraft_exists = Some(true);
    c.loader_exists = Some(true);
    assert!(check(&c, &[]).is_empty());
}

// Row: environment

#[test]
fn a_server_only_mod_is_a_warning() {
    let jars = [jar(
        "s.jar",
        "servermod",
        "1.0.0",
        r#","environment":"server""#,
    )];
    let issues = check(&ctx(), &jars);
    assert!(errors(&issues).is_empty());
    assert_eq!(warnings(&issues).len(), 1);
    assert!(warnings(&issues)[0].message.contains("server"));
}

#[test]
fn client_only_mods_are_fine() {
    let jars = [jar(
        "c.jar",
        "clientmod",
        "1.0.0",
        r#","environment":"client""#,
    )];
    assert!(check(&ctx(), &jars).is_empty());
}

// Ordering and reporting

#[test]
fn errors_come_before_warnings() {
    let jars = [
        jar("w.jar", "w", "1.0.0", r#","environment":"server""#),
        jar("a.jar", "a", "1.0.0", r#","depends":{"nope":"*"}"#),
    ];
    let issues = check(&ctx(), &jars);
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].severity, Severity::Error);
    assert_eq!(issues[1].severity, Severity::Warning);
}

// Crash summary

#[test]
fn crash_summary_reads_the_description_and_exception() {
    let report = "---- Minecraft Crash Report ----\n// Why did you do that?\n\nTime: 2026-12-06 00:00:00\nDescription: Rendering overlay\n\njava.lang.NullPointerException: Cannot invoke \"x\"\n\tat net.minecraft.Foo.bar(Foo.java:1)\n";
    let s = crash::summarize(report);
    assert_eq!(
        s,
        "Rendering overlay: java.lang.NullPointerException: Cannot invoke \"x\""
    );
}

#[test]
fn crash_summary_falls_back_gracefully() {
    assert_eq!(
        crash::summarize("Description: Exception in server tick loop\n"),
        "Exception in server tick loop"
    );
    assert_eq!(
        crash::summarize(""),
        "the game crashed (no description in the report)"
    );
}

#[test]
fn newest_crash_report_since_launch_is_found() {
    let dir = std::env::temp_dir().join(format!("redlauncher-crash-{}", std::process::id()));
    let reports = dir.join("crash-reports");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&reports).unwrap();

    let old = reports.join("crash-2026-01-01_00.00.00-client.txt");
    std::fs::write(&old, "Description: old crash\n").unwrap();
    let since = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
    // Nothing is newer than `since` yet.
    assert!(crash::newest_since(&dir, since).is_none());

    std::thread::sleep(std::time::Duration::from_millis(1100));
    let fresh = reports.join("crash-2026-12-06_00.00.00-client.txt");
    std::fs::write(&fresh, "Description: fresh crash\n").unwrap();
    std::fs::write(reports.join("notes.md"), "ignore me").unwrap();

    let found = crash::newest_since(&dir, since).expect("fresh report");
    assert_eq!(found.path, fresh);
    assert_eq!(found.summary, "fresh crash");
}

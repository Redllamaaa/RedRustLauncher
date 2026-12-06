//! The preflight checks: pure functions from what the jars declare to a list
//! of issues. Errors block the launch; warnings are shown and the launch goes on.

use std::collections::HashMap;
use std::path::Path;

use super::meta::{self, Environment, MetaError, ModMeta, Req};
use super::version::{check_ranges, Check, Version};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// The mod the issue is about, when it is about one.
    pub mod_id: Option<String>,
    pub file: Option<String>,
    pub message: String,
}

/// What the game will run on. `None` for the upstream flags means "not checked".
#[derive(Debug, Clone)]
pub struct Context {
    pub minecraft: String,
    pub loader: String,
    /// Major version of the Java runtime that will run the game.
    pub java_major: u32,
    /// The `javaVersion` the version JSON asks for.
    pub required_java_major: Option<u32>,
    pub minecraft_exists: Option<bool>,
    pub loader_exists: Option<bool>,
    /// Mods the loader finds on the classpath (e.g. its bundled `mixinextras`).
    pub classpath_mods: Vec<ModMeta>,
}

/// One file from `mods/` and what reading it gave.
pub struct Jar {
    pub file: String,
    pub meta: Result<ModMeta, MetaError>,
}

/// Read every `.jar` in `dir` (zip directories only, so this is fast).
pub fn load_dir(dir: &Path) -> std::io::Result<Vec<Jar>> {
    let mut jars = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(jars),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Some(file) = name.filter(|n| n.to_ascii_lowercase().ends_with(".jar")) {
            jars.push(Jar {
                meta: meta::read_jar(&path),
                file,
            });
        }
    }
    jars.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(jars)
}

fn issue(severity: Severity, m: Option<&ModMeta>, file: &str, message: String) -> Issue {
    Issue {
        severity,
        mod_id: m.map(|m| m.id.clone()),
        file: Some(file.to_owned()),
        message,
    }
}

/// An installed version, parsed and as shown to people.
type Have = (Version, String);

/// Every id a jar makes available: itself, its `provides`, and everything nested.
fn provide(m: &ModMeta, into: &mut HashMap<String, Have>) {
    let v = (Version::parse(&m.version), m.version.clone());
    // Like the loader: when several jars offer one id, the highest version wins.
    for id in std::iter::once(&m.id).chain(&m.provides) {
        match into.get(id) {
            Some(old) if old.0 >= v.0 => {}
            _ => {
                into.insert(id.clone(), v.clone());
            }
        }
    }
    for n in &m.nested {
        provide(n, into);
    }
}

fn describe(r: &Req) -> String {
    r.ranges.join(" or ")
}

pub fn check(ctx: &Context, jars: &[Jar]) -> Vec<Issue> {
    let mut issues = Vec::new();
    let err = |m, f: &str, msg| issue(Severity::Error, m, f, msg);
    let warn = |m, f: &str, msg| issue(Severity::Warning, m, f, msg);

    // The world the mods run in.
    let mut have: HashMap<String, Have> = HashMap::from([
        (
            "minecraft".into(),
            (Version::parse(&ctx.minecraft), ctx.minecraft.clone()),
        ),
        (
            "fabricloader".into(),
            (Version::parse(&ctx.loader), ctx.loader.clone()),
        ),
        (
            "java".into(),
            (
                Version::parse(&ctx.java_major.to_string()),
                format!("Java {}", ctx.java_major),
            ),
        ),
    ]);
    let mods: Vec<(&str, &ModMeta)> = jars
        .iter()
        .filter_map(|j| j.meta.as_ref().ok().map(|m| (j.file.as_str(), m)))
        .collect();
    for m in ctx
        .classpath_mods
        .iter()
        .chain(mods.iter().map(|(_, m)| *m))
    {
        provide(m, &mut have);
    }

    // Jars that couldn't be read.
    for j in jars {
        if let Err(e) = &j.meta {
            let msg = match e {
                MetaError::NoModJson => format!(
                    "{} has no fabric.mod.json, so it isn't a Fabric mod",
                    j.file
                ),
                other => format!("{} can't be read: {other}", j.file),
            };
            issues.push(err(None, &j.file, msg));
        }
    }

    // The same id twice.
    let mut by_id: HashMap<&str, Vec<&str>> = HashMap::new();
    for (file, m) in &mods {
        by_id.entry(m.id.as_str()).or_default().push(file);
    }
    let mut dups: Vec<_> = by_id.iter().filter(|(_, f)| f.len() > 1).collect();
    dups.sort();
    for (id, files) in dups {
        issues.push(Issue {
            severity: Severity::Error,
            mod_id: Some((*id).to_owned()),
            file: Some(files[1].to_owned()),
            message: format!("mod {id} is installed twice: {}", files.join(" and ")),
        });
    }

    for (file, m) in &mods {
        let me = Some(*m);
        let id = &m.id;

        for r in &m.depends {
            match have.get(&r.id) {
                None => issues.push(err(
                    me,
                    file,
                    format!(
                        "{id} needs {} {}, which is not installed",
                        r.id,
                        describe(r)
                    ),
                )),
                Some((v, shown)) => match check_ranges(&r.ranges, v) {
                    Check::Yes => {}
                    Check::No => issues.push(err(
                        me,
                        file,
                        format!(
                            "{id} needs {} {}, but {shown} is installed",
                            r.id,
                            describe(r)
                        ),
                    )),
                    Check::Unparseable(range) => issues.push(warn(
                        me,
                        file,
                        format!(
                            "couldn't read the version range {range:?} that {id} gives for {}",
                            r.id
                        ),
                    )),
                },
            }
        }

        for r in &m.breaks {
            if let Some((v, shown)) = have.get(&r.id) {
                match check_ranges(&r.ranges, v) {
                    Check::Yes => issues.push(err(
                        me,
                        file,
                        format!(
                            "{id} breaks {} {}, and {shown} is installed",
                            r.id,
                            describe(r)
                        ),
                    )),
                    Check::No => {}
                    Check::Unparseable(range) => issues.push(warn(
                        me,
                        file,
                        format!(
                            "couldn't read the version range {range:?} that {id} gives for {}",
                            r.id
                        ),
                    )),
                }
            }
        }

        for r in &m.conflicts {
            if let Some((v, _)) = have.get(&r.id) {
                if check_ranges(&r.ranges, v) == Check::Yes {
                    issues.push(warn(
                        me,
                        file,
                        format!(
                            "{id} conflicts with {} {}, which is installed",
                            r.id,
                            describe(r)
                        ),
                    ));
                }
            }
        }

        for (kind, list) in [("recommends", &m.recommends), ("suggests", &m.suggests)] {
            for r in list.iter().filter(|r| !have.contains_key(&r.id)) {
                issues.push(warn(
                    me,
                    file,
                    format!("{id} {kind} {}, which is not installed", r.id),
                ));
            }
        }

        if m.environment == Environment::Server {
            issues.push(warn(
                me,
                file,
                format!("{id} is a server-only mod; it doesn't belong in a client manifest"),
            ));
        }
    }

    if let Some(need) = ctx.required_java_major {
        if ctx.java_major < need {
            issues.push(Issue {
                severity: Severity::Error,
                mod_id: None,
                file: None,
                message: format!(
                    "Minecraft {} needs Java {need}, but Java {} would run it",
                    ctx.minecraft, ctx.java_major
                ),
            });
        }
    }
    for (what, name, exists) in [
        ("Minecraft", &ctx.minecraft, ctx.minecraft_exists),
        ("Fabric Loader", &ctx.loader, ctx.loader_exists),
    ] {
        if exists == Some(false) {
            issues.push(Issue {
                severity: Severity::Error,
                mod_id: None,
                file: None,
                message: format!("{what} {name} doesn't exist upstream"),
            });
        }
    }

    // Errors first; the sort is stable, so each group keeps its order.
    issues.sort_by_key(|i| i.severity == Severity::Warning);
    issues
}

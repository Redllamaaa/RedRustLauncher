//! Read `fabric.mod.json` from a jar and from the jars nested inside it.

use std::io::{Cursor, Read, Seek};
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MetaError {
    #[error("not a readable jar: {0}")]
    NotAJar(String),
    #[error("no fabric.mod.json")]
    NoModJson,
    #[error("bad fabric.mod.json: {0}")]
    BadJson(String),
    #[error("nested jar {file}: {msg}")]
    Nested { file: String, msg: String },
    #[error("jars are nested too deeply")]
    TooDeep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Both,
    Client,
    Server,
}

/// One `depends`/`breaks`/... entry. A mod may give one range or an array
/// (any of them satisfies it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Req {
    pub id: String,
    pub ranges: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ModMeta {
    pub id: String,
    pub version: String,
    pub environment: Environment,
    pub depends: Vec<Req>,
    pub breaks: Vec<Req>,
    pub conflicts: Vec<Req>,
    pub recommends: Vec<Req>,
    pub suggests: Vec<Req>,
    pub provides: Vec<String>,
    /// `jars[].file` as written, for tests and diagnostics.
    pub nested_files: Vec<String>,
    /// The mods inside those jars (filled by `read_jar*`, empty from `parse_mod_json`).
    pub nested: Vec<ModMeta>,
}

#[derive(Deserialize)]
struct Raw {
    id: String,
    version: String,
    environment: Option<String>,
    #[serde(default)]
    depends: serde_json::Map<String, Value>,
    #[serde(default)]
    breaks: serde_json::Map<String, Value>,
    #[serde(default)]
    conflicts: serde_json::Map<String, Value>,
    #[serde(default)]
    recommends: serde_json::Map<String, Value>,
    #[serde(default)]
    suggests: serde_json::Map<String, Value>,
    #[serde(default)]
    provides: Vec<Value>,
    #[serde(default)]
    jars: Vec<RawJar>,
}

#[derive(Deserialize)]
struct RawJar {
    file: String,
}

fn reqs(m: serde_json::Map<String, Value>) -> Result<Vec<Req>, MetaError> {
    m.into_iter()
        .map(|(id, v)| {
            let ranges = match v {
                Value::String(s) => vec![s],
                Value::Array(a) => a
                    .into_iter()
                    .map(|x| x.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| MetaError::BadJson(format!("{id}: ranges must be strings")))?,
                _ => return Err(MetaError::BadJson(format!("{id}: range must be a string"))),
            };
            Ok(Req { id, ranges })
        })
        .collect()
}

/// Fabric reads this file leniently; real mods ship raw newlines and tabs
/// inside strings. Turn control characters inside strings into spaces.
fn relax(text: &str) -> String {
    let (mut in_str, mut esc) = (false, false);
    text.chars()
        .map(|c| {
            let keep = !(in_str && c.is_control());
            match (in_str, esc, c) {
                (true, true, _) => esc = false,
                (true, false, '\\') => esc = true,
                (_, false, '"') => in_str = !in_str,
                _ => {}
            }
            if keep {
                c
            } else {
                ' '
            }
        })
        .collect()
}

pub fn parse_mod_json(text: &str) -> Result<ModMeta, MetaError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw: Raw =
        serde_json::from_str(&relax(text)).map_err(|e| MetaError::BadJson(e.to_string()))?;
    let environment = match raw.environment.as_deref() {
        None | Some("*") => Environment::Both,
        Some("client") => Environment::Client,
        Some("server") => Environment::Server,
        Some(other) => return Err(MetaError::BadJson(format!("unknown environment {other:?}"))),
    };
    let provides = raw
        .provides
        .into_iter()
        .filter_map(|p| match p {
            Value::String(s) => Some(s),
            Value::Object(o) => o.get("id").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        })
        .collect();
    Ok(ModMeta {
        id: raw.id,
        version: raw.version,
        environment,
        depends: reqs(raw.depends)?,
        breaks: reqs(raw.breaks)?,
        conflicts: reqs(raw.conflicts)?,
        recommends: reqs(raw.recommends)?,
        suggests: reqs(raw.suggests)?,
        provides,
        nested_files: raw.jars.into_iter().map(|j| j.file).collect(),
        nested: Vec::new(),
    })
}

const MAX_DEPTH: usize = 4;
const MAX_NESTED_BYTES: u64 = 128 * 1024 * 1024;

fn read_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    let mut f = match zip.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut buf = Vec::new();
    f.by_ref()
        .take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > limit {
        return Err("entry is too large".into());
    }
    Ok(Some(buf))
}

fn read_archive<R: Read + Seek>(r: R, depth: usize) -> Result<ModMeta, MetaError> {
    if depth > MAX_DEPTH {
        return Err(MetaError::TooDeep);
    }
    let mut zip = zip::ZipArchive::new(r).map_err(|e| MetaError::NotAJar(e.to_string()))?;
    let json = read_entry(&mut zip, "fabric.mod.json", 8 * 1024 * 1024)
        .map_err(MetaError::NotAJar)?
        .ok_or(MetaError::NoModJson)?;
    let text = String::from_utf8_lossy(&json);
    let mut meta = parse_mod_json(&text)?;
    for file in meta.nested_files.clone() {
        let nested = |msg: String| MetaError::Nested {
            file: file.clone(),
            msg,
        };
        let bytes = read_entry(&mut zip, &file, MAX_NESTED_BYTES)
            .map_err(nested)?
            .ok_or_else(|| nested("listed in fabric.mod.json but not in the jar".into()))?;
        match read_archive(Cursor::new(bytes), depth + 1) {
            Err(MetaError::TooDeep) => return Err(MetaError::TooDeep),
            Err(e) => return Err(nested(e.to_string())),
            Ok(m) => meta.nested.push(m),
        }
    }
    Ok(meta)
}

pub fn read_jar_bytes(bytes: &[u8]) -> Result<ModMeta, MetaError> {
    read_archive(Cursor::new(bytes), 0)
}

/// Reads only the zip directory and the metadata entries, not the whole jar.
pub fn read_jar(path: &Path) -> Result<ModMeta, MetaError> {
    let f = std::fs::File::open(path).map_err(|e| MetaError::NotAJar(e.to_string()))?;
    read_archive(std::io::BufReader::new(f), 0)
}

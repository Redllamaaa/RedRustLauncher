//! `state.json`: the manifest ETag and a cache of installed files, so a warm
//! launch can skip rehashing anything whose size and mtime are unchanged.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub size: u64,
    pub mtime_ms: u64,
    pub sha: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub manifest_etag: Option<String>,
    /// Keyed by a stable relative key (e.g. "mods/a.jar"), not an absolute path.
    #[serde(default)]
    pub files: BTreeMap<String, FileRecord>,
}

/// `(size, mtime in ms)` of a file, or None if it can't be read.
pub fn stamp(path: &Path) -> Option<(u64, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((md.len(), mtime.as_millis() as u64))
}

impl State {
    /// Missing or corrupt state is not an error: we just start from scratch
    /// (everything gets rehashed once).
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write via a temp file and rename so a crash never leaves a torn file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)
    }

    /// True if `path` still has the size and mtime we recorded for `key`.
    pub fn is_current(&self, key: &str, path: &Path) -> bool {
        match (self.files.get(key), stamp(path)) {
            (Some(r), Some((size, mtime_ms))) => r.size == size && r.mtime_ms == mtime_ms,
            _ => false,
        }
    }

    /// Record a file we have just verified. Returns false if it can't be stat'd.
    pub fn record(&mut self, key: &str, path: &Path, sha: &str) -> bool {
        match stamp(path) {
            Some((size, mtime_ms)) => {
                self.files.insert(
                    key.to_owned(),
                    FileRecord {
                        size,
                        mtime_ms,
                        sha: sha.to_owned(),
                    },
                );
                true
            }
            None => false,
        }
    }

    pub fn forget(&mut self, key: &str) {
        self.files.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("redlauncher-state-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn round_trips_and_survives_missing_or_corrupt_files() {
        let d = tmp("rt");
        let f = d.join("state.json");
        assert_eq!(State::load(&f), State::default());

        let mut s = State {
            manifest_etag: Some("\"abc\"".into()),
            ..State::default()
        };
        let jar = d.join("a.jar");
        std::fs::write(&jar, b"hello").unwrap();
        assert!(s.record("mods/a.jar", &jar, "deadbeef"));
        s.save(&f).unwrap();
        assert_eq!(State::load(&f), s);

        std::fs::write(&f, "{ not json").unwrap();
        assert_eq!(State::load(&f), State::default());
    }

    #[test]
    fn is_current_tracks_size_and_mtime() {
        let d = tmp("cur");
        let jar = d.join("a.jar");
        std::fs::write(&jar, b"hello").unwrap();
        let mut s = State::default();
        assert!(!s.is_current("k", &jar), "unknown key is not current");
        s.record("k", &jar, "x");
        assert!(s.is_current("k", &jar));

        std::fs::write(&jar, b"hello, changed").unwrap();
        assert!(!s.is_current("k", &jar), "size change invalidates");

        s.record("k", &jar, "x");
        std::fs::remove_file(&jar).unwrap();
        assert!(!s.is_current("k", &jar), "missing file is not current");
        s.forget("k");
        assert!(s.files.is_empty());
    }
}

//! Data-dir layout. Everything the launcher writes lives under one root.

use std::path::{Path, PathBuf};

const APP_DIR: &str = "RedLauncher";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Per-OS default: `%APPDATA%\RedLauncher`, else `$XDG_DATA_HOME/RedLauncher`,
    /// else `~/.local/share/RedLauncher`. None if no home can be found.
    pub fn default_root() -> Option<Self> {
        let env = |k| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let base = env("APPDATA")
            .or_else(|| env("XDG_DATA_HOME"))
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))?;
        Some(Self::new(base.join(APP_DIR)))
    }

    /// The single Minecraft game dir (saves, options, mods/, config/).
    pub fn instance(&self) -> PathBuf {
        self.root.join("instance")
    }
    pub fn mods(&self) -> PathBuf {
        self.instance().join("mods")
    }
    pub fn config(&self) -> PathBuf {
        self.instance().join("config")
    }
    pub fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }
    pub fn libraries(&self) -> PathBuf {
        self.root.join("libraries")
    }
    pub fn assets(&self) -> PathBuf {
        self.root.join("assets")
    }
    pub fn natives(&self) -> PathBuf {
        self.root.join("natives")
    }
    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }
    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }
}

impl AsRef<Path> for Paths {
    fn as_ref(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_rooted_and_distinct() {
        let p = Paths::new("/data/RedLauncher");
        let all = [
            p.instance(),
            p.mods(),
            p.config(),
            p.versions(),
            p.libraries(),
            p.assets(),
            p.runtime(),
            p.state_file(),
        ];
        assert!(all.iter().all(|x| x.starts_with(&p.root)));
        assert_eq!(p.mods(), PathBuf::from("/data/RedLauncher/instance/mods"));
        let mut uniq = all.to_vec();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), all.len());
    }

    #[test]
    fn default_root_ends_with_app_dir() {
        // HOME is set in any dev/CI environment we run in.
        let p = Paths::default_root().expect("home dir");
        assert!(p.root.ends_with(APP_DIR));
    }
}

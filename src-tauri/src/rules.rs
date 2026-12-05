//! Mojang `rules` evaluation, shared by libraries (installer) and
//! arguments (launcher).
//!
//! Semantics: no rules means allowed. Otherwise start disallowed and let every
//! rule that matches set the result to its action; the last match wins.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::version::{OsRule, Rule, VersionRange};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    Osx,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Osx
        } else {
            Self::Linux
        }
    }

    fn mojang_name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::Osx => "osx",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Env {
    pub os: Os,
    /// Mojang arch name: `x86` (32-bit), `x86_64`, `arm64`.
    pub arch: String,
    /// OS version for `versionRange` rules. None means "modern" (newer than
    /// any `min`, not older than any `max`).
    pub os_version: Option<String>,
    pub features: BTreeMap<String, bool>,
}

impl Env {
    pub fn current() -> Self {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other, // "x86", "x86_64"
        };
        Self {
            os: Os::current(),
            arch: arch.to_owned(),
            os_version: None, // ponytail: no Windows build lookup; None = modern, fine for Windows 10 1803+
            features: BTreeMap::new(),
        }
    }

    pub fn with_feature(mut self, name: &str, on: bool) -> Self {
        self.features.insert(name.to_owned(), on);
        self
    }
}

pub fn allowed(rules: &[Rule], env: &Env) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut result = false;
    for r in rules {
        if rule_matches(r, env) {
            result = r.action == "allow";
        }
    }
    result
}

fn rule_matches(r: &Rule, env: &Env) -> bool {
    let os_ok = r.os.as_ref().is_none_or(|o| os_matches(o, env));
    let feat_ok = r
        .features
        .iter()
        .all(|(k, want)| env.features.get(k).copied().unwrap_or(false) == *want);
    os_ok && feat_ok
}

fn os_matches(o: &OsRule, env: &Env) -> bool {
    o.name.as_deref().is_none_or(|n| n == env.os.mojang_name())
        && o.arch.as_deref().is_none_or(|a| a == env.arch)
        && o.version_range
            .as_ref()
            .is_none_or(|vr| in_range(vr, env.os_version.as_deref()))
}

fn in_range(vr: &VersionRange, have: Option<&str>) -> bool {
    // Unknown version: treat as the newest possible.
    let have = have.unwrap_or("999999");
    vr.min
        .as_deref()
        .is_none_or(|min| cmp_version(have, min) != Ordering::Less)
        && vr
            .max
            .as_deref()
            .is_none_or(|max| cmp_version(have, max) != Ordering::Greater)
}

/// Compare dotted numeric versions ("10.0.17134"); missing parts count as 0.
pub fn cmp_version(a: &str, b: &str) -> Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let o = a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0));
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(json: &str) -> Vec<Rule> {
        serde_json::from_str(json).unwrap()
    }

    fn env(os: Os) -> Env {
        Env {
            os,
            arch: "x86_64".into(),
            os_version: None,
            features: BTreeMap::new(),
        }
    }

    #[test]
    fn no_rules_means_allowed() {
        assert!(allowed(&[], &env(Os::Linux)));
    }

    #[test]
    fn os_name_rules() {
        let r = rules(r#"[{"action":"allow","os":{"name":"linux"}}]"#);
        assert!(allowed(&r, &env(Os::Linux)));
        assert!(!allowed(&r, &env(Os::Windows)));
        assert!(!allowed(&r, &env(Os::Osx)));
    }

    #[test]
    fn last_matching_rule_wins() {
        let r = rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]"#);
        assert!(allowed(&r, &env(Os::Linux)));
        assert!(!allowed(&r, &env(Os::Osx)));
    }

    #[test]
    fn arch_rule_x86_is_32_bit_only() {
        let r = rules(r#"[{"action":"allow","os":{"arch":"x86"}}]"#);
        assert!(!allowed(&r, &env(Os::Linux)));
        let mut e = env(Os::Linux);
        e.arch = "x86".into();
        assert!(allowed(&r, &e));
    }

    #[test]
    fn features_default_to_off() {
        let r = rules(r#"[{"action":"allow","features":{"is_quick_play_multiplayer":true}}]"#);
        let e = env(Os::Linux);
        assert!(!allowed(&r, &e));
        assert!(allowed(
            &r,
            &e.with_feature("is_quick_play_multiplayer", true)
        ));
    }

    #[test]
    fn windows_version_ranges() {
        let min = rules(
            r#"[{"action":"allow","os":{"name":"windows","versionRange":{"min":"10.0.17134"}}}]"#,
        );
        let max = rules(
            r#"[{"action":"allow","os":{"name":"windows","versionRange":{"max":"10.0.17134"}}}]"#,
        );
        let mut e = env(Os::Windows);
        // Unknown version = modern: new flags yes, legacy flags no.
        assert!(allowed(&min, &e) && !allowed(&max, &e));
        e.os_version = Some("10.0.19045".into());
        assert!(allowed(&min, &e) && !allowed(&max, &e));
        e.os_version = Some("10.0.16299".into());
        assert!(!allowed(&min, &e) && allowed(&max, &e));
        // Not Windows: version rules never match.
        assert!(!allowed(&min, &env(Os::Linux)));
    }

    #[test]
    fn dotted_version_compare() {
        assert_eq!(cmp_version("10.0.17134", "10.0.17134"), Ordering::Equal);
        assert_eq!(cmp_version("10.0.9", "10.0.17134"), Ordering::Less);
        assert_eq!(cmp_version("10.1", "10.0.5"), Ordering::Greater);
        assert_eq!(cmp_version("10", "10.0.0"), Ordering::Equal);
    }
}

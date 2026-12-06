//! Fabric version predicates: `>=1.2 <2`, `1.21.x`, `~`, `^`, `*`, `||`.
//!
//! Versions compare as semantic versions with any number of numeric
//! components (missing ones count as zero) and ignore `+build`. A trailing
//! `-` on a bound (`<0.29.0-`) is the lowest possible prerelease, so the
//! bound excludes prereleases of that version. A version that doesn't start
//! with numbers is kept as plain text and only matches by equality.
// ponytail: hand-rolled subset of Fabric's SemanticVersion; port the rest if a real mod trips it.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Semver {
    comps: Vec<u64>,
    /// `None` is a release. `Some([])` is the bare `-` (below every prerelease).
    pre: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    Semver(Semver),
    Plain(String),
}

/// Semantic versions order; a plain version only compares equal to itself.
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Version::Semver(a), Version::Semver(b)) => Some(a.cmp(b)),
            (a, b) if a == b => Some(Ordering::Equal),
            _ => None,
        }
    }
}

impl Version {
    /// Never fails: anything that isn't numeric-dotted becomes `Plain`.
    pub fn parse(s: &str) -> Version {
        let s = s.trim();
        match Semver::parse(s) {
            Some(v) => Version::Semver(v),
            None => Version::Plain(s.to_owned()),
        }
    }
}

impl Semver {
    fn parse(s: &str) -> Option<Semver> {
        let s = s.split('+').next().unwrap_or(s); // build metadata never matters
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let comps = core
            .split('.')
            .map(|c| {
                let digits = !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit());
                digits.then(|| c.parse().ok()).flatten()
            })
            .collect::<Option<Vec<u64>>>()?;
        let pre = pre.map(|p| {
            p.split('.')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        });
        Some(Semver { comps, pre })
    }

    /// `[comps...]` with the lowest prerelease: the exclusive upper bound `N-`.
    fn bound(comps: Vec<u64>) -> Semver {
        Semver {
            comps,
            pre: Some(Vec::new()),
        }
    }
}

fn cmp_pre_id(a: &str, b: &str) -> Ordering {
    let num = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less, // numbers sort below words
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.comps.len().max(other.comps.len());
        for i in 0..n {
            let (a, b) = (
                self.comps.get(i).copied().unwrap_or(0),
                other.comps.get(i).copied().unwrap_or(0),
            );
            if a != b {
                return a.cmp(&b);
            }
        }
        match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater, // a release beats its prereleases
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => {
                for (x, y) in a.iter().zip(b) {
                    let o = cmp_pre_id(x, y);
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                a.len().cmp(&b.len())
            }
        }
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Ge,
    Gt,
    Le,
    Lt,
    Eq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cmp {
    Num(Op, Semver),
    /// A non-numeric version: equality on the exact text.
    Text(String),
}

/// OR of ANDs. An empty AND matches everything (`*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate(Vec<Vec<Cmp>>);

impl Predicate {
    pub fn parse(s: &str) -> Result<Predicate, String> {
        let alts = s
            .split("||")
            .map(parse_and)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{e} in {s:?}"))?;
        Ok(Predicate(alts))
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.0.iter().any(|and| and.iter().all(|c| c.matches(v)))
    }
}

impl Cmp {
    fn matches(&self, v: &Version) -> bool {
        match (self, v) {
            (Cmp::Num(op, bound), Version::Semver(have)) => {
                let o = have.cmp(bound);
                match op {
                    Op::Ge => o != Ordering::Less,
                    Op::Gt => o == Ordering::Greater,
                    Op::Le => o != Ordering::Greater,
                    Op::Lt => o == Ordering::Less,
                    Op::Eq => o == Ordering::Equal,
                }
            }
            (Cmp::Text(want), Version::Plain(have)) => want == have,
            _ => false,
        }
    }
}

fn parse_and(s: &str) -> Result<Vec<Cmp>, String> {
    let tokens: Vec<&str> = s.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("empty predicate".into());
    }
    let mut out = Vec::new();
    for t in tokens {
        parse_token(t, &mut out)?;
    }
    Ok(out)
}

fn parse_token(t: &str, out: &mut Vec<Cmp>) -> Result<(), String> {
    let (op, rest) = ["<=", ">=", "<", ">", "=", "~", "^"]
        .iter()
        .find_map(|p| t.strip_prefix(p).map(|r| (*p, r)))
        .unwrap_or(("", t));
    if rest.is_empty() {
        return Err(format!("{t:?} has no version"));
    }
    if matches!(rest, "*" | "x" | "X") && op.is_empty() {
        return Ok(()); // matches anything
    }
    // `1.2.x` / `26.x`: a numeric prefix, then a wildcard.
    if let Some(prefix) = wildcard_prefix(rest) {
        if !op.is_empty() && op != "=" {
            return Err(format!("{t:?}: wildcard can't follow {op}"));
        }
        let prefix = prefix?;
        let mut hi = prefix.clone();
        *hi.last_mut().expect("non-empty") += 1;
        out.push(Cmp::Num(
            Op::Ge,
            Semver {
                comps: prefix,
                pre: None,
            },
        ));
        out.push(Cmp::Num(Op::Lt, Semver::bound(hi)));
        return Ok(());
    }
    let Some(ver) = Semver::parse(rest) else {
        // Not numeric: only plain equality makes sense.
        let wordlike = rest.starts_with(|c: char| c.is_ascii_alphanumeric());
        return if (op.is_empty() || op == "=") && wordlike {
            out.push(Cmp::Text(rest.to_owned()));
            Ok(())
        } else {
            Err(format!("{t:?}: can't order non-numeric version {rest:?}"))
        };
    };
    match op {
        "" | "=" => out.push(Cmp::Num(Op::Eq, ver)),
        ">=" => out.push(Cmp::Num(Op::Ge, ver)),
        ">" => out.push(Cmp::Num(Op::Gt, ver)),
        "<=" => out.push(Cmp::Num(Op::Le, ver)),
        "<" => out.push(Cmp::Num(Op::Lt, ver)),
        // ~1.2.3 := >=1.2.3 <1.3.0-   ~1 := >=1 <2-
        "~" => {
            let hi = match ver.comps.as_slice() {
                [major] => vec![major + 1],
                [major, minor, ..] => vec![*major, minor + 1],
                [] => unreachable!("parse yields at least one component"),
            };
            out.push(Cmp::Num(Op::Ge, ver));
            out.push(Cmp::Num(Op::Lt, Semver::bound(hi)));
        }
        // ^1.2.3 := >=1.2.3 <2.0.0-
        "^" => {
            let hi = vec![ver.comps[0] + 1];
            out.push(Cmp::Num(Op::Ge, ver));
            out.push(Cmp::Num(Op::Lt, Semver::bound(hi)));
        }
        _ => unreachable!("operator list is closed"),
    }
    Ok(())
}

/// `Some(Ok(prefix))` for `26.x` / `1.2.*`; `Some(Err)` for a wildcard in the
/// wrong place; `None` when there is no wildcard at all.
fn wildcard_prefix(s: &str) -> Option<Result<Vec<u64>, String>> {
    let parts: Vec<&str> = s.split('.').collect();
    let is_wild = |p: &&str| matches!(*p, "x" | "X" | "*");
    let first = parts.iter().position(is_wild)?;
    if first == 0 || first != parts.len() - 1 {
        return Some(Err(format!("misplaced wildcard in {s:?}")));
    }
    Some(
        parts[..first]
            .iter()
            .map(|p| {
                p.parse::<u64>()
                    .map_err(|_| format!("bad number {p:?} in {s:?}"))
            })
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Yes,
    No,
    /// A range we couldn't read. Callers warn and carry on, never block.
    Unparseable(String),
}

/// Does `v` satisfy any of `ranges` (a mod's `depends` value may be an array)?
pub fn check_ranges(ranges: &[String], v: &Version) -> Check {
    let mut unreadable = None;
    for r in ranges {
        match Predicate::parse(r) {
            Ok(p) if p.matches(v) => return Check::Yes,
            Ok(_) => {}
            Err(_) => unreadable = unreadable.or_else(|| Some(r.clone())),
        }
    }
    match unreadable {
        Some(r) => Check::Unparseable(r),
        None => Check::No,
    }
}

//! Build the game command line from a version JSON, spawn the JVM and stream
//! its output. `build_plan` is pure so it is tested against the real 26.3 JSON.
//!
//! Argument order: default-user-jvm, logging config, jvm, `-cp`, main class,
//! game args. Fabric (Task 8) merges its profile into the `VersionJson` first,
//! so this module never needs to know about it.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

use crate::auth::Session;
use crate::install::client_jar;
use crate::paths::Paths;
use crate::rules::{self, Env, Os};
use crate::version::{Arg, VersionJson};

pub const LAUNCHER_NAME: &str = "RedLauncher";

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("version JSON uses an unknown template variable ${{{0}}}")]
    UnknownVariable(String),
    #[error("couldn't start Java at {path}: {msg}")]
    Spawn { path: String, msg: String },
    #[error("couldn't prepare {path}: {msg}")]
    Io { path: String, msg: String },
}

/// Everything needed to start the game. `args` contains the access token, so
/// `Debug` redacts it.
#[derive(Clone)]
pub struct Plan {
    pub java: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub natives: PathBuf,
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = self.args.clone();
        if let Some(i) = shown.iter().position(|a| a == "--accessToken") {
            if let Some(v) = shown.get_mut(i + 1) {
                *v = "<redacted>".into();
            }
        }
        f.debug_struct("Plan")
            .field("java", &self.java)
            .field("args", &shown)
            .field("cwd", &self.cwd)
            .field("natives", &self.natives)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub is_err: bool,
    pub text: String,
}

fn expand(args: &[Arg], env: &Env, out: &mut Vec<String>) {
    for a in args {
        match a {
            Arg::Plain(s) => out.push(s.clone()),
            Arg::Conditional { rules, value } if rules::allowed(rules, env) => {
                out.extend(value.as_slice().iter().cloned());
            }
            Arg::Conditional { .. } => {}
        }
    }
}

/// Replace every `${name}`; an unknown name is an error so a Mojang format
/// change fails loudly here instead of as a confusing game crash.
fn substitute(s: &str, vars: &BTreeMap<&str, String>) -> Result<String, LaunchError> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let name = &after[..end];
        let val = vars
            .get(name)
            .ok_or_else(|| LaunchError::UnknownVariable(name.to_owned()))?;
        out.push_str(val);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn classpath(v: &VersionJson, paths: &Paths, env: &Env) -> String {
    let mut seen = HashSet::new();
    let mut entries: Vec<PathBuf> = v
        .libraries
        .iter()
        .filter(|l| rules::allowed(&l.rules, env))
        .map(|l| paths.libraries().join(&l.downloads.artifact.path))
        .filter(|p| seen.insert(p.clone()))
        .collect();
    entries.push(client_jar(paths, &v.id));
    let sep = if env.os == Os::Windows { ";" } else { ":" };
    entries
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join(sep)
}

pub fn build_plan(
    v: &VersionJson,
    paths: &Paths,
    env: &Env,
    java: &Path,
    session: &Session,
    server: &str,
) -> Result<Plan, LaunchError> {
    let env = env.clone().with_feature("is_quick_play_multiplayer", true);
    let natives = paths.natives().join(&v.id);
    let s = |p: PathBuf| p.to_string_lossy().into_owned();

    let vars: BTreeMap<&str, String> = BTreeMap::from([
        ("auth_player_name", session.name.clone()),
        ("auth_uuid", session.uuid.clone()),
        ("auth_access_token", session.access_token.clone()),
        ("auth_xuid", String::new()),
        ("clientid", String::new()),
        ("version_name", v.id.clone()),
        ("version_type", "release".into()),
        ("game_directory", s(paths.instance())),
        ("assets_root", s(paths.assets())),
        ("assets_index_name", v.asset_index.id.clone()),
        ("natives_directory", s(natives.clone())),
        ("launcher_name", LAUNCHER_NAME.into()),
        ("launcher_version", env!("CARGO_PKG_VERSION").into()),
        ("classpath", classpath(v, paths, &env)),
        ("quickPlayMultiplayer", server.to_owned()),
    ]);

    let mut raw = Vec::new();
    expand(&v.arguments.default_user_jvm, &env, &mut raw);
    if let Some(log) = &v.logging {
        let path = paths.assets().join("log_configs").join(&log.client.file.id);
        raw.push(log.client.argument.replace("${path}", &s(path)));
    }
    expand(&v.arguments.jvm, &env, &mut raw);
    raw.push(v.main_class.clone());
    expand(&v.arguments.game, &env, &mut raw);

    let args = raw
        .iter()
        .map(|a| substitute(a, &vars))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Plan {
        java: java.to_owned(),
        args,
        cwd: paths.instance(),
        natives,
    })
}

/// Create the dirs the game expects, then run it.
pub async fn run(plan: &Plan, tx: &UnboundedSender<LogLine>) -> Result<ExitStatus, LaunchError> {
    for d in [&plan.cwd, &plan.natives] {
        std::fs::create_dir_all(d).map_err(|e| LaunchError::Io {
            path: d.display().to_string(),
            msg: e.to_string(),
        })?;
    }
    run_process(&plan.java, &plan.args, &plan.cwd, tx).await
}

async fn pump<R: AsyncRead + Unpin>(r: R, is_err: bool, tx: UnboundedSender<LogLine>) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    // Read bytes, not `lines()`, so one non-UTF-8 byte can't end the stream.
    while let Ok(n) = r.read_until(b'\n', &mut buf).await {
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&buf).trim_end().to_owned();
        buf.clear();
        if tx.send(LogLine { is_err, text }).is_err() {
            break;
        }
    }
}

/// Spawn `program`, forward its stdout/stderr lines, and wait for it to exit.
pub async fn run_process(
    program: &Path,
    args: &[String],
    cwd: &Path,
    tx: &UnboundedSender<LogLine>,
) -> Result<ExitStatus, LaunchError> {
    let spawn_err = |e: std::io::Error| LaunchError::Spawn {
        path: program.display().to_string(),
        msg: e.to_string(),
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_err)?;
    let out = tokio::spawn(pump(child.stdout.take().unwrap(), false, tx.clone()));
    let err = tokio::spawn(pump(child.stderr.take().unwrap(), true, tx.clone()));
    let status = child.wait().await.map_err(spawn_err)?;
    let _ = tokio::join!(out, err); // drain what is left before reporting
    Ok(status)
}

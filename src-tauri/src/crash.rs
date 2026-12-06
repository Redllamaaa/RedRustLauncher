//! After the game exits badly, find the crash report it wrote and boil it
//! down to one line for the user.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct CrashReport {
    pub path: PathBuf,
    pub summary: String,
}

/// "Description: X" plus the exception line that follows it, as `X: exception`.
pub fn summarize(report: &str) -> String {
    let mut lines = report.lines();
    let Some(desc) = lines
        .by_ref()
        .find_map(|l| l.strip_prefix("Description:"))
        .map(str::trim)
        .filter(|d| !d.is_empty())
    else {
        return "the game crashed (no description in the report)".into();
    };
    match lines.map(str::trim).find(|l| !l.is_empty()) {
        Some(exception) => format!("{desc}: {exception}"),
        None => desc.to_owned(),
    }
}

/// The newest `crash-reports/*.txt` modified at or after `since` (the launch time).
pub fn newest_since(instance: &Path, since: SystemTime) -> Option<CrashReport> {
    let (path, _) = std::fs::read_dir(instance.join("crash-reports"))
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .filter_map(|p| {
            let t = p.metadata().ok()?.modified().ok()?;
            (t >= since).then_some((p, t))
        })
        .max_by_key(|(_, t)| *t)?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    Some(CrashReport {
        summary: summarize(&text),
        path,
    })
}

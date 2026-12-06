//! Preflight: read what the installed mods declare and check it is consistent
//! before the JVM starts. Pure (no network); the client and `redlauncher-check` share it.

pub mod checks;
pub mod meta;
pub mod version;

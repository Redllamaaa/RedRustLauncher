//! Preflight: read what the installed mods declare and check it is consistent
//! before the JVM starts. This module is pure (no network); Task 11 adds the checks.

pub mod meta;
pub mod version;

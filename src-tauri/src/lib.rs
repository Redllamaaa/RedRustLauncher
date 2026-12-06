pub mod auth;
pub mod check;
pub mod crash;
pub mod download;
pub mod fabric;
pub mod install;
pub mod java;
pub mod launch;
pub mod manifest;
pub mod mods;
pub mod paths;
pub mod preflight;
pub mod rules;
pub mod state;
pub mod version;

pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running RedLauncher");
}

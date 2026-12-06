pub mod auth;
pub mod check;
pub mod commands;
pub mod crash;
pub mod download;
pub mod fabric;
pub mod install;
pub mod java;
pub mod launch;
pub mod logfmt;
pub mod manifest;
pub mod mods;
pub mod paths;
pub mod play;
pub mod preflight;
pub mod rules;
pub mod state;
pub mod version;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(commands::AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::status,
            commands::login,
            commands::logout,
            commands::play,
            commands::verify_files,
            commands::check_update,
            commands::install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running RedLauncher");
}

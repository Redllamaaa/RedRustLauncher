pub mod auth;
pub mod paths;

pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running RedLauncher");
}

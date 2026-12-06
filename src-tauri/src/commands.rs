//! The webview's whole API: five commands. Progress for the long ones streams
//! back over a `Channel` as [`UiEvent`]s.
//! Docs: https://v2.tauri.app/develop/calling-rust/ (commands, channels),
//! https://v2.tauri.app/develop/state-management/ (managed state).

use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::State;
use tauri_plugin_updater::UpdaterExt;

use crate::auth::{self, AuthError, Session};
use crate::paths::Paths;
use crate::play::{self, UiEvent};
use crate::state::State as Files;

#[derive(Default)]
pub struct AppState {
    session: Mutex<Option<Session>>,
    /// One sync/launch at a time.
    busy: AtomicBool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The signed-in player's name, if any.
    name: Option<String>,
    running: bool,
}

fn msg(e: impl Display) -> String {
    format!("{e:#}")
}

fn name(app: &AppState) -> Option<String> {
    app.session.lock().unwrap().as_ref().map(|s| s.name.clone())
}

/// Who is signed in. Tries a silent sign-in once if nobody is yet.
#[tauri::command]
pub async fn status(app: State<'_, AppState>) -> Result<Status, String> {
    if name(&app).is_none() {
        let client = auth::http_client().map_err(msg)?;
        match auth::silent_or_offline(&client, &auth::client_id().map_err(msg)?).await {
            Ok(s) => *app.session.lock().unwrap() = Some(s),
            Err(AuthError::SignInRequired) => {}
            Err(e) => return Err(msg(e)),
        }
    }
    Ok(Status {
        name: name(&app),
        running: app.busy.load(Ordering::SeqCst),
    })
}

/// Device-code sign-in: sends the code to show, opens the browser, waits.
#[tauri::command]
pub async fn login(app: State<'_, AppState>, on_event: Channel<UiEvent>) -> Result<String, String> {
    let client = auth::http_client().map_err(msg)?;
    let id = auth::client_id().map_err(msg)?;
    let code = auth::start_device_code(&client, &id).await.map_err(msg)?;
    let _ = on_event.send(UiEvent::DeviceCode {
        uri: code.verification_uri.clone(),
        code: code.user_code.clone(),
    });
    open_in_browser(&code.verification_uri);
    let session = auth::finish_device_login(&client, &id, &code)
        .await
        .map_err(msg)?;
    let who = session.name.clone();
    *app.session.lock().unwrap() = Some(session);
    Ok(who)
}

/// Best effort: the code is on screen too. Only https links are ever opened.
fn open_in_browser(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(not(target_os = "windows"))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[tauri::command]
pub fn logout(app: State<'_, AppState>) -> Result<(), String> {
    auth::sign_out().map_err(msg)?;
    *app.session.lock().unwrap() = None;
    Ok(())
}

#[tauri::command]
pub async fn play(app: State<'_, AppState>, on_event: Channel<UiEvent>) -> Result<(), String> {
    run(&app, on_event, true, false).await
}

/// Re-hash every installed file and repair what's wrong, without starting the game.
#[tauri::command]
pub async fn verify_files(
    app: State<'_, AppState>,
    on_event: Channel<UiEvent>,
) -> Result<(), String> {
    run(&app, on_event, false, true).await
}

async fn run(
    app: &AppState,
    on_event: Channel<UiEvent>,
    launch: bool,
    rehash: bool,
) -> Result<(), String> {
    let mut session = app.session.lock().unwrap().clone().ok_or("sign in first")?;
    if session.is_offline() {
        // We started without a network; try again now that Play was pressed.
        let client = auth::http_client().map_err(msg)?;
        let id = auth::client_id().map_err(msg)?;
        if let Ok(s) = auth::silent_or_offline(&client, &id).await {
            *app.session.lock().unwrap() = Some(s.clone());
            session = s;
        }
    }
    if app.busy.swap(true, Ordering::SeqCst) {
        return Err("already running".into());
    }
    let res = go(&session, on_event, launch, rehash).await;
    app.busy.store(false, Ordering::SeqCst);
    res.map_err(msg)
}

async fn go(
    session: &Session,
    on_event: Channel<UiEvent>,
    launch: bool,
    rehash: bool,
) -> anyhow::Result<()> {
    let emit: play::Emit = Arc::new(move |e| {
        let _ = on_event.send(e);
    });
    let paths = Paths::default_root().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
    std::fs::create_dir_all(&paths.root)?;
    let client = auth::http_client()?;
    let mut state = Files::load(&paths.state_file());
    if rehash {
        state.files.clear();
        state.manifest_etag = None;
    }
    let res = async {
        let manifest = play::sync_manifest(&client, &paths, &mut state, &emit).await?;
        play::start(
            &client, &paths, &mut state, &manifest, session, launch, &emit,
        )
        .await
    }
    .await;
    state.save(&paths.state_file())?;
    res
}

#[derive(Serialize)]
pub struct UpdateInfo {
    version: String,
    notes: Option<String>,
}

/// Is a newer launcher published? `None` means up to date. Errors (offline, no
/// release yet) are returned for the UI to ignore quietly.
/// Docs: https://v2.tauri.app/plugin/updater/#checking-for-updates
#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>, String> {
    let update = app.updater().map_err(msg)?.check().await.map_err(msg)?;
    Ok(update.map(|u| UpdateInfo {
        version: u.version,
        notes: u.body,
    }))
}

/// Download, verify (the updater checks the signature against our public key)
/// and install the update, then restart.
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(msg)?
        .check()
        .await
        .map_err(msg)?
        .ok_or("already up to date")?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(msg)?;
    app.restart()
}

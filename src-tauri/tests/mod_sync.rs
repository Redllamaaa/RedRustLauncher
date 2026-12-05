//! Mod and config-seed sync against a local HTTP server and a temp data dir.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use redlauncher_lib::manifest::{ConfigEntry, Manifest, ModEntry};
use redlauncher_lib::mods::{sync, sync_from_url, Outcome};
use redlauncher_lib::paths::Paths;
use redlauncher_lib::state::State;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Server {
    base: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}
impl Server {
    fn hits(&self, path: &str) -> usize {
        *self.hits.lock().unwrap().get(path).unwrap_or(&0)
    }
    fn total(&self) -> usize {
        self.hits.lock().unwrap().values().sum()
    }
}

type Routes = HashMap<String, (Vec<u8>, Option<String>)>;

/// path -> (body, optional ETag). Unknown paths 404. A matching If-None-Match gets 304.
async fn serve(routes: Vec<(&str, Vec<u8>, Option<&str>)>) -> Server {
    let routes: Arc<Routes> = Arc::new(
        routes
            .into_iter()
            .map(|(p, b, e)| (p.to_owned(), (b, e.map(str::to_owned))))
            .collect(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(HashMap::new()));
    let h = hits.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (routes, hits) = (routes.clone(), h.clone());
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
                *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                let inm = text.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .starts_with("if-none-match:")
                        .then(|| l[14..].trim().to_owned())
                });
                let resp = match routes.get(&path) {
                    Some((_, Some(etag))) if inm.as_deref() == Some(etag.as_str()) => {
                        b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".to_vec()
                    }
                    Some((body, etag)) => {
                        let e = etag
                            .as_ref()
                            .map(|e| format!("ETag: {e}\r\n"))
                            .unwrap_or_default();
                        let mut r = format!(
                            "HTTP/1.1 200 OK\r\n{e}Content-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(body);
                        r
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = sock.write_all(&resp).await;
            });
        }
    });
    Server { base, hits }
}

fn scratch(name: &str) -> (Paths, PathBuf) {
    let d = std::env::temp_dir().join(format!("rl-modsync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    (Paths::new(&d), d)
}

fn manifest(mods: Vec<ModEntry>, configs: Vec<ConfigEntry>) -> Manifest {
    Manifest {
        schema: 1,
        minecraft: "26.3".into(),
        fabric_loader: "0.20.1".into(),
        server: "cutie.redllamaaa.uk".into(),
        mods,
        configs,
    }
}
fn modentry(s: &Server, id: &str, file: &str, body: &[u8]) -> ModEntry {
    ModEntry {
        id: id.into(),
        file: file.into(),
        url: format!("{}/{file}", s.base),
        sha256: sha(body),
    }
}
fn cfg(s: &Server, path: &str, body: &[u8], overwrite: bool) -> ConfigEntry {
    ConfigEntry {
        path: path.into(),
        url: format!("{}/{path}", s.base),
        sha256: sha(body),
        overwrite,
    }
}
fn client() -> reqwest::Client {
    reqwest::Client::new()
}
fn read(p: impl AsRef<std::path::Path>) -> Vec<u8> {
    std::fs::read(p).unwrap()
}

#[tokio::test]
async fn missing_mods_are_downloaded_and_a_second_sync_downloads_nothing() {
    let (paths, _d) = scratch("add");
    let s = serve(vec![
        ("/a.jar", b"AAA".to_vec(), None),
        ("/b.jar", b"BBB".to_vec(), None),
    ])
    .await;
    let m = manifest(
        vec![
            modentry(&s, "a", "a.jar", b"AAA"),
            modentry(&s, "b", "b.jar", b"BBB"),
        ],
        vec![],
    );
    let mut st = State::default();
    let r = sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(r.downloaded, 2);
    assert_eq!(read(paths.mods().join("a.jar")), b"AAA");
    let before = s.total();
    let r = sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(r.downloaded, 0);
    assert_eq!(s.total(), before, "warm sync makes no requests");
}

#[tokio::test]
async fn a_mod_with_the_wrong_content_is_replaced() {
    let (paths, _d) = scratch("wrong");
    std::fs::create_dir_all(paths.mods()).unwrap();
    std::fs::write(paths.mods().join("a.jar"), b"tampered").unwrap();
    let s = serve(vec![("/a.jar", b"AAA".to_vec(), None)]).await;
    let m = manifest(vec![modentry(&s, "a", "a.jar", b"AAA")], vec![]);
    sync(&client(), &paths, &mut State::default(), &m, None)
        .await
        .unwrap();
    assert_eq!(read(paths.mods().join("a.jar")), b"AAA");
}

#[tokio::test]
async fn unlisted_jars_are_deleted_but_other_files_and_dirs_are_left_alone() {
    let (paths, _d) = scratch("rm");
    let mods = paths.mods();
    std::fs::create_dir_all(mods.join("subdir")).unwrap();
    std::fs::write(mods.join("old.jar"), b"x").unwrap();
    std::fs::write(mods.join("OLD2.JAR"), b"x").unwrap();
    std::fs::write(mods.join("notes.txt"), b"keep").unwrap();
    std::fs::write(mods.join("subdir/inner.jar"), b"keep").unwrap();
    let s = serve(vec![("/a.jar", b"AAA".to_vec(), None)]).await;
    let m = manifest(vec![modentry(&s, "a", "a.jar", b"AAA")], vec![]);
    let r = sync(&client(), &paths, &mut State::default(), &m, None)
        .await
        .unwrap();
    assert!(!mods.join("old.jar").exists() && !mods.join("OLD2.JAR").exists());
    assert!(mods.join("notes.txt").exists() && mods.join("subdir/inner.jar").exists());
    assert!(mods.join("a.jar").exists());
    assert_eq!(r.removed.len(), 2);
}

#[tokio::test]
async fn updating_a_mod_swaps_the_old_jar_for_the_new_one() {
    let (paths, _d) = scratch("upd");
    let s = serve(vec![
        ("/a-1.jar", b"v1".to_vec(), None),
        ("/a-2.jar", b"v2".to_vec(), None),
    ])
    .await;
    let mut st = State::default();
    sync(
        &client(),
        &paths,
        &mut st,
        &manifest(vec![modentry(&s, "a", "a-1.jar", b"v1")], vec![]),
        None,
    )
    .await
    .unwrap();
    sync(
        &client(),
        &paths,
        &mut st,
        &manifest(vec![modentry(&s, "a", "a-2.jar", b"v2")], vec![]),
        None,
    )
    .await
    .unwrap();
    assert!(!paths.mods().join("a-1.jar").exists());
    assert_eq!(read(paths.mods().join("a-2.jar")), b"v2");
}

#[tokio::test]
async fn saves_options_and_unlisted_configs_are_never_touched() {
    let (paths, _d) = scratch("safe");
    let inst = paths.instance();
    std::fs::create_dir_all(inst.join("saves/w")).unwrap();
    std::fs::create_dir_all(inst.join("config")).unwrap();
    std::fs::write(inst.join("saves/w/level.dat"), b"world").unwrap();
    std::fs::write(inst.join("options.txt"), b"opts").unwrap();
    std::fs::write(inst.join("config/other.toml"), b"mine").unwrap();
    let s = serve(vec![("/a.jar", b"AAA".to_vec(), None)]).await;
    sync(
        &client(),
        &paths,
        &mut State::default(),
        &manifest(vec![modentry(&s, "a", "a.jar", b"AAA")], vec![]),
        None,
    )
    .await
    .unwrap();
    assert_eq!(read(inst.join("saves/w/level.dat")), b"world");
    assert_eq!(read(inst.join("options.txt")), b"opts");
    assert_eq!(read(inst.join("config/other.toml")), b"mine");
}

#[tokio::test]
async fn config_seed_is_written_when_absent_and_kept_when_present() {
    let (paths, _d) = scratch("cfg");
    let s = serve(vec![("/config/x.toml", b"seed".to_vec(), None)]).await;
    let m = manifest(vec![], vec![cfg(&s, "config/x.toml", b"seed", false)]);
    let mut st = State::default();
    let r = sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    let target = paths.instance().join("config/x.toml");
    assert_eq!(read(&target), b"seed");
    assert_eq!(r.configs_written, ["config/x.toml"]);
    std::fs::write(&target, b"friend tweak").unwrap();
    let r = sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(read(&target), b"friend tweak", "friend's edits survive");
    assert_eq!(r.configs_kept, ["config/x.toml"]);
}

#[tokio::test]
async fn overwrite_forces_the_manifest_version_once_per_manifest_version() {
    let (paths, _d) = scratch("ow");
    let target = paths.instance().join("config/x.toml");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"old local").unwrap();
    let s = serve(vec![("/config/x.toml", b"v1".to_vec(), None)]).await;
    let mut st = State::default();
    let m = manifest(vec![], vec![cfg(&s, "config/x.toml", b"v1", true)]);
    sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(read(&target), b"v1", "forced to the manifest's version");
    std::fs::write(&target, b"tweak after").unwrap();
    sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(
        read(&target),
        b"tweak after",
        "already applied, so not clobbered every launch"
    );
    // The owner publishes a new version of the same seed.
    let s2 = serve(vec![("/config/x.toml", b"v2".to_vec(), None)]).await;
    let m2 = manifest(vec![], vec![cfg(&s2, "config/x.toml", b"v2", true)]);
    sync(&client(), &paths, &mut st, &m2, None).await.unwrap();
    assert_eq!(read(&target), b"v2");
}

#[tokio::test]
async fn a_deleted_config_seed_comes_back() {
    let (paths, _d) = scratch("regrow");
    let s = serve(vec![("/config/x.toml", b"seed".to_vec(), None)]).await;
    let m = manifest(vec![], vec![cfg(&s, "config/x.toml", b"seed", false)]);
    let mut st = State::default();
    sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    std::fs::remove_file(paths.instance().join("config/x.toml")).unwrap();
    sync(&client(), &paths, &mut st, &m, None).await.unwrap();
    assert_eq!(read(paths.instance().join("config/x.toml")), b"seed");
}

#[tokio::test]
async fn hostile_paths_are_rejected_before_anything_is_written_or_deleted() {
    let (paths, d) = scratch("evil");
    std::fs::create_dir_all(paths.mods()).unwrap();
    std::fs::write(paths.mods().join("keep-me.jar"), b"x").unwrap();
    let s = serve(vec![
        ("/a.jar", b"AAA".to_vec(), None),
        ("/p", b"P".to_vec(), None),
    ])
    .await;
    let bad_mods = ["../evil.jar", "a/b.jar", "..", ".", "x\\y.jar", ""];
    for f in bad_mods {
        let m = manifest(vec![modentry(&s, "a", f, b"AAA")], vec![]);
        assert!(
            sync(&client(), &paths, &mut State::default(), &m, None)
                .await
                .is_err(),
            "mod {f:?}"
        );
    }
    let bad_cfg = [
        "../outside.toml",
        "config/../../outside.toml",
        "/etc/passwd",
        "other/x.toml",
        "config",
        "config/",
    ];
    for p in bad_cfg {
        let m = manifest(vec![], vec![cfg(&s, p, b"P", true)]);
        assert!(
            sync(&client(), &paths, &mut State::default(), &m, None)
                .await
                .is_err(),
            "config {p:?}"
        );
    }
    assert!(
        paths.mods().join("keep-me.jar").exists(),
        "rejection must not delete anything"
    );
    assert!(!d.join("outside.toml").exists() && !paths.instance().join("outside.toml").exists());
    assert_eq!(s.total(), 0, "nothing was even requested");
}

#[tokio::test]
async fn a_failed_download_leaves_existing_mods_in_place() {
    let (paths, _d) = scratch("fail");
    std::fs::create_dir_all(paths.mods()).unwrap();
    std::fs::write(paths.mods().join("old.jar"), b"x").unwrap();
    let s = serve(vec![]).await; // every URL 404s
    let m = manifest(vec![modentry(&s, "a", "a.jar", b"AAA")], vec![]);
    assert!(sync(&client(), &paths, &mut State::default(), &m, None)
        .await
        .is_err());
    assert!(
        paths.mods().join("old.jar").exists(),
        "don't strip mods when we can't replace them"
    );
}

fn manifest_body() -> Vec<u8> {
    br#"{"schema":1,"minecraft":"26.3","fabric_loader":"0.20.1","server":"s.example","mods":[],"configs":[]}"#.to_vec()
}

#[tokio::test]
async fn an_unchanged_manifest_etag_skips_the_sync() {
    let (paths, _d) = scratch("etag");
    let s = serve(vec![("/manifest.json", manifest_body(), Some("\"v1\""))]).await;
    let url = format!("{}/manifest.json", s.base);
    let mut st = State::default();
    let (m, o) = sync_from_url(&client(), &paths, &mut st, &url, None)
        .await
        .unwrap();
    assert!(matches!(o, Outcome::Synced(_)));
    assert_eq!(m.minecraft, "26.3");
    assert_eq!(st.manifest_etag.as_deref(), Some("\"v1\""));
    let (m2, o2) = sync_from_url(&client(), &paths, &mut st, &url, None)
        .await
        .unwrap();
    assert!(matches!(o2, Outcome::Unchanged));
    assert_eq!(m2, m, "the cached manifest is returned");
}

#[tokio::test]
async fn offline_with_a_cached_manifest_launches_the_last_good_state() {
    let (paths, _d) = scratch("offline");
    let s = serve(vec![("/manifest.json", manifest_body(), Some("\"v1\""))]).await;
    let mut st = State::default();
    sync_from_url(
        &client(),
        &paths,
        &mut st,
        &format!("{}/manifest.json", s.base),
        None,
    )
    .await
    .unwrap();
    let dead = "http://127.0.0.1:1/manifest.json"; // nothing listens on port 1
    let (m, o) = sync_from_url(&client(), &paths, &mut st, dead, None)
        .await
        .unwrap();
    assert!(matches!(o, Outcome::Offline));
    assert_eq!(m.server, "s.example");
}

#[tokio::test]
async fn offline_with_no_cached_manifest_is_an_error() {
    let (paths, _d) = scratch("offline-fresh");
    let r = sync_from_url(
        &client(),
        &paths,
        &mut State::default(),
        "http://127.0.0.1:1/manifest.json",
        None,
    )
    .await;
    assert!(r.is_err());
}

#[tokio::test]
async fn a_failed_sync_does_not_remember_the_etag() {
    let (paths, _d) = scratch("etag-fail");
    // Valid manifest whose mod 404s: sync fails, so the ETag must not be stored.
    let body = serde_json::json!({
        "schema":1,"minecraft":"26.3","fabric_loader":"0.20.1","server":"s.example",
        "mods":[{"id":"a","file":"a.jar","url":"https://127.0.0.1:1/a.jar","sha256":sha(b"A")}]
    })
    .to_string()
    .into_bytes();
    let s = serve(vec![("/manifest.json", body, Some("\"v9\""))]).await;
    let mut st = State::default();
    let r = sync_from_url(
        &client(),
        &paths,
        &mut st,
        &format!("{}/manifest.json", s.base),
        None,
    )
    .await;
    assert!(r.is_err());
    assert_eq!(st.manifest_etag, None);
    assert_eq!(s.hits("/manifest.json"), 1);
}

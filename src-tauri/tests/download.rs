//! Download engine against a tiny local HTTP server.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use redlauncher_lib::download::{download_all, DownloadError, Event, Hash, Job};
use redlauncher_lib::state::State;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
enum Route {
    Body(Vec<u8>),
    /// Promise `claimed` bytes but send only `sent`, then hang up.
    Truncated {
        claimed: usize,
        sent: Vec<u8>,
    },
    /// First `fails` requests get a 500, then the body.
    FailThenBody {
        fails: Arc<AtomicUsize>,
        body: Vec<u8>,
    },
    /// Respond after a delay (to observe concurrency).
    Slow(Vec<u8>),
}

struct Server {
    base: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    max_in_flight: Arc<AtomicUsize>,
}

impl Server {
    fn hits(&self, path: &str) -> usize {
        *self.hits.lock().unwrap().get(path).unwrap_or(&0)
    }
    fn total_hits(&self) -> usize {
        self.hits.lock().unwrap().values().sum()
    }
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

async fn serve(routes: HashMap<String, Route>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(HashMap::new()));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let routes = Arc::new(routes);
    let (h, inf, max) = (hits.clone(), in_flight, max_in_flight.clone());
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (routes, hits, inf, max) = (routes.clone(), h.clone(), inf.clone(), max.clone());
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&req);
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                let now = inf.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(now, Ordering::SeqCst);

                let head = |status: u16, len: usize| {
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    )
                };
                match routes.get(&path).cloned() {
                    Some(Route::Body(b)) => {
                        let _ = sock.write_all(head(200, b.len()).as_bytes()).await;
                        let _ = sock.write_all(&b).await;
                    }
                    Some(Route::Truncated { claimed, sent }) => {
                        let _ = sock.write_all(head(200, claimed).as_bytes()).await;
                        let _ = sock.write_all(&sent).await;
                    }
                    Some(Route::FailThenBody { fails, body }) => {
                        if fails.load(Ordering::SeqCst) > 0 {
                            fails.fetch_sub(1, Ordering::SeqCst);
                            let _ = sock.write_all(head(500, 0).as_bytes()).await;
                        } else {
                            let _ = sock.write_all(head(200, body.len()).as_bytes()).await;
                            let _ = sock.write_all(&body).await;
                        }
                    }
                    Some(Route::Slow(b)) => {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        let _ = sock.write_all(head(200, b.len()).as_bytes()).await;
                        let _ = sock.write_all(&b).await;
                    }
                    None => {
                        let _ = sock.write_all(head(404, 0).as_bytes()).await;
                    }
                }
                inf.fetch_sub(1, Ordering::SeqCst);
                let _ = sock.shutdown().await;
            });
        }
    });
    Server {
        base,
        hits,
        max_in_flight,
    }
}

fn sha256(b: &[u8]) -> Hash {
    Hash::Sha256(
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect(),
    )
}

fn sha1(b: &[u8]) -> Hash {
    Hash::Sha1(Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect())
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("redlauncher-dl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn job(dir: &std::path::Path, srv: &Server, path: &str, body: &[u8]) -> Job {
    let name = path.trim_start_matches('/');
    Job {
        key: format!("t/{name}"),
        url: srv.url(path),
        dest: dir.join("nested").join(name),
        hash: sha256(body),
    }
}

fn leftovers(dir: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.to_string_lossy().ends_with(".part") {
                out.push(p.display().to_string());
            }
        }
    }
    out
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

#[tokio::test]
async fn downloads_verifies_and_records() {
    let body = b"hello jar".to_vec();
    let srv = serve([("/a.jar".into(), Route::Body(body.clone()))].into()).await;
    let dir = tmpdir("ok");
    let j = job(&dir, &srv, "/a.jar", &body);
    let mut state = State::default();

    let r = download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap();
    assert_eq!((r.downloaded, r.cached, r.verified), (1, 0, 0));
    assert_eq!(std::fs::read(&j.dest).unwrap(), body);
    assert!(state.is_current(&j.key, &j.dest));
    assert!(leftovers(&dir).is_empty());
}

#[tokio::test]
async fn sha1_hashes_work_too() {
    let body = b"mojang style".to_vec();
    let srv = serve([("/l.jar".into(), Route::Body(body.clone()))].into()).await;
    let dir = tmpdir("sha1");
    let mut j = job(&dir, &srv, "/l.jar", &body);
    j.hash = sha1(&body);
    let r = download_all(&client(), vec![j], &mut State::default(), 4, None)
        .await
        .unwrap();
    assert_eq!(r.downloaded, 1);
}

#[tokio::test]
async fn hash_mismatch_fails_and_leaves_nothing_behind() {
    let srv = serve([("/a.jar".into(), Route::Body(b"tampered".to_vec()))].into()).await;
    let dir = tmpdir("mismatch");
    let j = job(&dir, &srv, "/a.jar", b"the real content");
    let mut state = State::default();

    let err = download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Mismatch { .. }), "{err:?}");
    assert!(!j.dest.exists(), "bad file must not reach the final path");
    assert!(leftovers(&dir).is_empty(), "no .part left behind");
    assert!(state.files.is_empty());
    assert_eq!(srv.hits("/a.jar"), 1, "a mismatch is not retried");
}

#[tokio::test]
async fn interrupted_download_fails_cleanly() {
    let body = vec![7u8; 100];
    let route = Route::Truncated {
        claimed: 100,
        sent: body[..10].to_vec(),
    };
    let srv = serve([("/a.jar".into(), route)].into()).await;
    let dir = tmpdir("trunc");
    let j = job(&dir, &srv, "/a.jar", &body);

    let err = download_all(&client(), vec![j.clone()], &mut State::default(), 4, None)
        .await
        .unwrap_err();
    assert!(matches!(err, DownloadError::Network { .. }), "{err:?}");
    assert!(!j.dest.exists());
    assert!(leftovers(&dir).is_empty());
    assert_eq!(srv.hits("/a.jar"), 3, "transient errors are retried");
}

#[tokio::test]
async fn server_error_is_retried_then_succeeds() {
    let body = b"eventually".to_vec();
    let route = Route::FailThenBody {
        fails: Arc::new(AtomicUsize::new(1)),
        body: body.clone(),
    };
    let srv = serve([("/a.jar".into(), route)].into()).await;
    let dir = tmpdir("retry");
    let j = job(&dir, &srv, "/a.jar", &body);

    let r = download_all(&client(), vec![j.clone()], &mut State::default(), 4, None)
        .await
        .unwrap();
    assert_eq!(r.downloaded, 1);
    assert_eq!(srv.hits("/a.jar"), 2);
    assert_eq!(std::fs::read(&j.dest).unwrap(), body);
}

#[tokio::test]
async fn not_found_fails_without_retry() {
    let srv = serve(HashMap::new()).await;
    let dir = tmpdir("404");
    let j = job(&dir, &srv, "/missing.jar", b"x");
    let err = download_all(&client(), vec![j], &mut State::default(), 4, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DownloadError::Http { status: 404, .. }),
        "{err:?}"
    );
    assert_eq!(srv.hits("/missing.jar"), 1);
}

#[tokio::test]
async fn second_run_makes_zero_requests() {
    let body = b"cached".to_vec();
    let srv = serve([("/a.jar".into(), Route::Body(body.clone()))].into()).await;
    let dir = tmpdir("cache");
    let j = job(&dir, &srv, "/a.jar", &body);
    let mut state = State::default();
    download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap();
    let before = srv.total_hits();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let r = download_all(&client(), vec![j.clone()], &mut state, 4, Some(&tx))
        .await
        .unwrap();
    assert_eq!((r.cached, r.downloaded), (1, 0));
    assert_eq!(srv.total_hits(), before, "no requests on a warm run");
    assert_eq!(rx.try_recv().unwrap(), Event::Cached(j.key));
}

#[tokio::test]
async fn existing_correct_file_is_adopted_without_a_request() {
    let body = b"already here".to_vec();
    let srv = serve(HashMap::new()).await;
    let dir = tmpdir("adopt");
    let j = job(&dir, &srv, "/a.jar", &body);
    std::fs::create_dir_all(j.dest.parent().unwrap()).unwrap();
    std::fs::write(&j.dest, &body).unwrap();
    let mut state = State::default();

    let r = download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap();
    assert_eq!((r.verified, r.downloaded), (1, 0));
    assert_eq!(srv.total_hits(), 0);
    assert!(
        state.is_current(&j.key, &j.dest),
        "now cached for next time"
    );
}

#[tokio::test]
async fn corrupt_existing_file_is_replaced() {
    let body = b"the good one".to_vec();
    let srv = serve([("/a.jar".into(), Route::Body(body.clone()))].into()).await;
    let dir = tmpdir("replace");
    let j = job(&dir, &srv, "/a.jar", &body);
    std::fs::create_dir_all(j.dest.parent().unwrap()).unwrap();
    std::fs::write(&j.dest, b"corrupted").unwrap();

    let r = download_all(&client(), vec![j.clone()], &mut State::default(), 4, None)
        .await
        .unwrap();
    assert_eq!(r.downloaded, 1);
    assert_eq!(std::fs::read(&j.dest).unwrap(), body);
}

#[tokio::test]
async fn changed_expected_hash_invalidates_the_cache() {
    let (old, new) = (b"v1".to_vec(), b"v2".to_vec());
    let srv = serve([("/a.jar".into(), Route::Body(new.clone()))].into()).await;
    let dir = tmpdir("rehash");
    let mut j = job(&dir, &srv, "/a.jar", &old);
    std::fs::create_dir_all(j.dest.parent().unwrap()).unwrap();
    std::fs::write(&j.dest, &old).unwrap();
    let mut state = State::default();
    download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap();
    assert_eq!(srv.total_hits(), 0);

    j.hash = sha256(&new);
    let r = download_all(&client(), vec![j.clone()], &mut state, 4, None)
        .await
        .unwrap();
    assert_eq!(
        r.downloaded, 1,
        "cache must not trust a different expected hash"
    );
    assert_eq!(std::fs::read(&j.dest).unwrap(), new);
}

#[tokio::test]
async fn concurrency_is_bounded_but_real() {
    let body = b"x".to_vec();
    let routes: HashMap<_, _> = (0..12)
        .map(|i| (format!("/f{i}.jar"), Route::Slow(body.clone())))
        .collect();
    let srv = serve(routes).await;
    let dir = tmpdir("conc");
    let jobs: Vec<_> = (0..12)
        .map(|i| job(&dir, &srv, &format!("/f{i}.jar"), &body))
        .collect();

    let r = download_all(&client(), jobs, &mut State::default(), 4, None)
        .await
        .unwrap();
    assert_eq!(r.downloaded, 12);
    let max = srv.max_in_flight.load(Ordering::SeqCst);
    assert!((2..=4).contains(&max), "max in flight was {max}");
}

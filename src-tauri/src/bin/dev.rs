//! Headless dev harness: `cargo run --bin dev -- <command>`.
//! Commands: login | whoami | logout | install <mc-version> [--refresh] | java <major> | play [server]

use redlauncher_lib::{
    auth,
    download::Event,
    fabric, install, java, manifest, mods,
    paths::Paths,
    play::{self, UiEvent},
    rules::Env,
    state::State,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    let client = auth::http_client()?;
    match cmd.as_str() {
        "login" => {
            let id = auth::client_id()?;
            // Silent first; fall back to the device-code flow.
            match auth::silent_login(&client, &id).await {
                Ok(s) => println!("signed in silently as {} ({})", s.name, s.uuid),
                Err(auth::AuthError::SignInRequired) => {
                    let code = auth::start_device_code(&client, &id).await?;
                    println!(
                        "Open {} and enter the code: {}",
                        code.verification_uri, code.user_code
                    );
                    let s = auth::finish_device_login(&client, &id, &code).await?;
                    println!("signed in as {} ({})", s.name, s.uuid);
                }
                Err(e) => return Err(e.into()),
            }
        }
        "whoami" => {
            let s = auth::silent_login(&client, &auth::client_id()?).await?;
            println!("{} ({})", s.name, s.uuid);
        }
        "logout" => {
            auth::sign_out()?;
            println!("signed out");
        }
        "install" => {
            let version = args.next().unwrap_or_else(|| "26.3".into());
            let refresh = args.any(|a| a == "--refresh");
            let paths =
                Paths::default_root().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
            std::fs::create_dir_all(&paths.root)?;
            let mut state = State::load(&paths.state_file());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let printer = tokio::spawn(async move {
                let (mut n, mut bytes) = (0usize, 0u64);
                while let Some(ev) = rx.recv().await {
                    n += 1;
                    if let Event::Downloaded { bytes: b, .. } = ev {
                        bytes += b;
                    }
                    if n % 500 == 0 {
                        eprintln!("  {n} files, {} MB downloaded", bytes / 1_000_000);
                    }
                }
            });
            let started = std::time::Instant::now();
            let res = install::install_vanilla(
                &client,
                &paths,
                &mut state,
                &version,
                &Env::current(),
                refresh,
                Some(&tx),
            )
            .await;
            state.save(&paths.state_file())?; // keep progress even on failure
            drop(tx);
            let _ = printer.await;
            let done = res?;
            println!(
                "installed {} in {:.1}s: {} downloaded, {} adopted, {} cached (Java {})",
                done.version.id,
                started.elapsed().as_secs_f32(),
                done.report.downloaded,
                done.report.verified,
                done.report.cached,
                done.version.java_version.major_version
            );
            println!("data dir: {}", paths.root.display());
        }
        "java" => {
            let major: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(25);
            let paths =
                Paths::default_root().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
            std::fs::create_dir_all(&paths.root)?;
            let mut state = State::load(&paths.state_file());
            let env = Env::current();
            let started = std::time::Instant::now();
            let bin =
                java::ensure_java(&client, &paths, &mut state, major, env.os, &env.arch, None)
                    .await;
            state.save(&paths.state_file())?;
            println!(
                "{} ({:.1}s)",
                bin?.display(),
                started.elapsed().as_secs_f32()
            );
        }
        "fabric" => {
            let loader = args.next().unwrap_or_else(|| "0.20.1".into());
            let paths = Paths::default_root().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
            std::fs::create_dir_all(&paths.root)?;
            let mut state = State::load(&paths.state_file());
            let v = install::install_vanilla(&client, &paths, &mut state, "26.3", &Env::current(), false, None).await?;
            let started = std::time::Instant::now();
            let m = fabric::install_fabric(&client, &paths, &mut state, &v.version, &loader, false, None).await;
            state.save(&paths.state_file())?;
            let m = m?;
            println!("{} libs, main class {} ({:.2}s)", m.libraries.len(), m.main_class, started.elapsed().as_secs_f32());
        }
        "play" => {
            let t0 = std::time::Instant::now();
            let paths = Paths::default_root().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
            std::fs::create_dir_all(&paths.root)?;
            let mut state = State::load(&paths.state_file());
            let session = auth::silent_or_offline(&client, &auth::client_id()?).await?;
            println!("timing: auth {:.2}s", t0.elapsed().as_secs_f32());

            // Manifest: REDLAUNCHER_MANIFEST_URL if set, else the local server/manifest.json.
            let manifest = if let Ok(url) = std::env::var("REDLAUNCHER_MANIFEST_URL") {
                let (m, outcome) = mods::sync_from_url(&client, &paths, &mut state, &url, None).await?;
                println!("manifest: {outcome:?}");
                m
            } else {
                let text = std::fs::read_to_string("server/manifest.json")?;
                let m = manifest::Manifest::parse(&text)?;
                let report = mods::sync(&client, &paths, &mut state, &m, None).await?;
                println!("mods: {report:?}");
                m
            };
            state.save(&paths.state_file())?;
            println!("timing: manifest+mods done at {:.2}s", t0.elapsed().as_secs_f32());
            let mut manifest = manifest;
            if let Some(server) = args.next() {
                manifest.server = server;
            }
            let emit: play::Emit = std::sync::Arc::new(move |e| match e {
                UiEvent::Stage(s) => {
                    // Linux-only: bytes read by this process so far, to show nothing was hashed.
                    let read = std::fs::read_to_string("/proc/self/io")
                        .ok()
                        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("rchar: ").map(str::to_owned)))
                        .and_then(|n| n.trim().parse::<u64>().ok())
                        .unwrap_or(0);
                    println!("== {s} (at {:.2}s, {} MB read)", t0.elapsed().as_secs_f32(), read / 1_000_000)
                }
                UiEvent::Notice(s) => println!("notice: {s}"),
                UiEvent::Issue { error, message } => {
                    println!("preflight {}: {message}", if error { "error" } else { "warning" })
                }
                UiEvent::Log { err, text } => println!("[{}] {text}", if err { "err" } else { "out" }),
                UiEvent::Crash { summary, path } => println!("crash report {path}: {summary}"),
                UiEvent::Files(_) | UiEvent::DeviceCode { .. } => {}
            });
            let res = play::start(&client, &paths, &mut state, &manifest, &session, true, &emit).await;
            state.save(&paths.state_file())?;
            res?;
        }
        _ => eprintln!(
            "usage: dev <login|whoami|logout|install <version> [--refresh]|java <major>|fabric [loader]|play [server]>"
        ),
    }
    Ok(())
}

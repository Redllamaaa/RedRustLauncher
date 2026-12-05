# Spec: RedLauncher — V1

## Objective
A Tauri launcher for one friends' Minecraft Java server. A friend installs it, signs in with Microsoft, presses **Play**, and lands on the server with the exact version, Fabric loader and mods the owner published.

- **Users:** the owner (publishes the manifest) and a handful of friends (press Play). All own Java Edition.
- **Why:** fun project; practical payoff is nobody hand-installs mods or mismatches versions.
- **Success:** see Success Criteria.

## Assumptions (correct me before the plan)
1. Linux and Windows only. macOS is untested and not a target.
2. **Rust-first:** all logic (auth, manifest, downloads, hashing, install, launch, update) is Rust. The Tauri webview is a thin view: one static `index.html` plus ~100 lines of vanilla JS that renders state events from Rust. No npm, no bundler, no framework. If you want zero web tech, the alternative is a pure-Rust UI (egui/iced), which replaces the webview and nothing else (see Open Questions).
3. One instance, one data dir, one server. No profiles.
4. Minecraft version is **26.3** now, moving to **26.4** on release. The version lives only in the manifest, so the bump is a manifest edit and needs no launcher release. Nothing in the launcher hardcodes a Minecraft or Java version: the Java major comes from the version JSON's `javaVersion` field.
5. Hosting is GitHub, single repo for now. The manifest lives in `server/manifest.json` and is fetched from its raw/Pages URL. Mod jars and config seeds are release assets, and `latest.json` is attached to launcher releases. No custom backend. The manifest base URL is one constant (overridable by env var at build time), so moving content to your VPS later is a config change, not a code change.
6. Mods are downloaded by direct URL and verified by SHA-256. The launcher does not talk to Modrinth.
7. The Azure app registration already exists (public client, device-code flow). Its client ID is compiled in.

## Tech Stack
- Rust (stable), Tauri 2 (shell only), `tokio`, `reqwest` (rustls, HTTP/2), `serde`/`serde_json`, `sha1`/`sha2`, `zip`, `keyring`, `anyhow`/`thiserror`.
- `tauri-plugin-updater` for launcher self-update.
- Frontend: static HTML + vanilla JS, shipped inside the binary.

## Speed
Speed is a goal, not a stretch: the common launch (nothing changed) must be near-instant, and a first install should be bandwidth-bound.
- Downloads run concurrently (bounded, ~16 in flight) over one pooled HTTP/2 client. Hashing is streamed during download, with no second pass.
- A local state file records `(path, size, mtime, sha)` of installed files. If size and mtime match, the file is trusted without rehashing. A "Verify files" button forces a full rehash.
- The manifest fetch uses `If-None-Match`/ETag. If it is unchanged, the whole sync step is skipped.
- Auth refresh, manifest fetch and Java check start in parallel.
- Release profile: `lto = "thin"`, `codegen-units = 1`, `strip = true`, `panic = "abort"`.

## Manifest (the contract)
Hosted at one fixed URL, baked into the launcher at build time. Fetched on every launch.

```json
{
  "schema": 1,
  "minecraft": "26.3",
  "fabric_loader": "<latest stable for 26.3>",
  "server": "play.example.com:25565",
  "mods": [
    { "id": "sodium", "file": "sodium-fabric-x.y.z.jar",
      "url": "https://github.com/<owner>/<repo>/releases/download/<tag>/sodium-fabric-x.y.z.jar",
      "sha256": "…" }
  ],
  "configs": [
    { "path": "config/example.toml", "url": "https://…/example.toml",
      "sha256": "…", "overwrite": false }
  ]
}
```

Mod sync rules: the `mods/` dir is made to match `mods[]` exactly. Missing or hash-mismatched jars are downloaded, and jars not in the manifest are deleted.

Config rules: `configs[]` is a short list of pre-imported files. Each is written only if the target is missing, so friends' tweaks survive. `"overwrite": true` forces the file to the manifest's version on the next sync (use it when you must change a shared setting). Every other config file is created by the mods themselves and never touched by the launcher. Paths are confined to the instance's `config/` dir.

Everything else in the instance dir (saves, options, screenshots) is never touched.

## Launch pipeline (Play button)
1. Refresh the Microsoft/Xbox/Minecraft token (silent if the refresh token is valid, otherwise device-code or browser sign-in).
2. Fetch the manifest. If offline and an installed copy exists, launch the last good state with a warning.
3. Ensure vanilla `minecraft` version: version JSON, client jar, libraries (including natives for the OS), asset index and assets (all hash-verified).
4. Ensure the Fabric profile JSON from `meta.fabricmc.net` and its libraries.
5. Ensure a Java runtime of the major version the version JSON asks for. The launcher downloads an Adoptium JRE into its own data dir and never uses or touches system Java, so friends install nothing.
6. Sync mods and config seeds per the rules above.
7. **Preflight check** (below). Hard errors block the launch with a plain-language message. Warnings are shown and the launch continues.
8. Build the argument list and spawn the game with `--quickPlayMultiplayer <server>`. Stream the game log to the UI.

## Preflight check
Goal: catch wrong versions and missing dependencies before the JVM starts, instead of letting friends hit a crash screen. It reads each installed jar's `fabric.mod.json` (and nested jars under `jars`), and checks:

| Check | Severity |
|---|---|
| Every `depends` entry is present: `minecraft`, `fabricloader`, `java`, `fabric-api` and other mods (resolving `provides` aliases) | Error |
| Each dependency's installed version satisfies the declared range | Error |
| No `breaks` entry matches an installed mod | Error |
| `conflicts` entries and `recommends`/`suggests` that are missing | Warning |
| Same mod id present twice (two versions) | Error |
| Jar is not a valid zip, or has no `fabric.mod.json` (and is not a library) | Error |
| Java runtime major version ≥ the `javaVersion` the version JSON requires | Error |
| Manifest `minecraft` and `fabric_loader` exist upstream (Mojang manifest, Fabric meta) | Error |
| Environment: a mod marked `"environment": "server"` is flagged (it should not be in a client manifest) | Warning |

It runs in two places, from the same code:
1. **Owner side:** `redlauncher-check <manifest.json>` (a second binary in the workspace). It downloads the listed jars, runs the checks, and fails with a non-zero exit. A GitHub Actions job runs it on every change to `server/manifest.json`, so a broken manifest never gets published.
2. **Client side:** automatically before every launch, against what is actually on disk.

Limits (stated plainly): this proves the declared metadata is consistent. It cannot detect mixin conflicts, bugs, or mods that declare the wrong ranges. As a second line of defense, after the game exits abnormally the launcher finds the newest `crash-reports/*.txt` and shows its summary line and path.

Version ranges: Fabric uses its own predicate syntax (`>=1.2 <2`, `1.21.x`, `~`, `^`, `*`, `||`). V1 implements exactly that and treats any predicate it can't parse as a warning, never a block. <!-- ponytail: hand-rolled subset; swap for a full SemanticVersion port if a real mod trips it -->

## Self-update
Tauri updater against a signed `latest.json` attached to the GitHub Release (built by a GitHub Actions workflow on tag push, producing Linux and Windows bundles). On startup the launcher checks, prompts, installs and restarts. The signing key is generated once by the owner and never committed.

## Commands
```
Dev:      cargo tauri dev
Build:    cargo tauri build
Test:     cargo test --workspace
Lint:     cargo clippy --all-targets -- -D warnings
Format:   cargo fmt --check
```
(No frontend build step.)

## Project Structure
```
src-tauri/src/
  main.rs        → Tauri setup, command registration
  auth.rs        → Microsoft → Xbox → XSTS → Minecraft token chain, token storage
  manifest.rs    → fetch + parse manifest, diff against disk
  install.rs     → vanilla + Fabric + libraries + assets + JRE downloads
  mods.rs        → mod + config-seed sync (download, verify, delete extras)
  preflight.rs   → fabric.mod.json parsing, version predicates, dependency/breaks checks
  bin/check.rs   → `redlauncher-check`: the same preflight, run on a manifest in CI
server/
  manifest.json  → the published manifest (for now it lives in this repo)
  configs/       → pre-imported config seeds
.github/workflows/ → release build, manifest check
  state.rs       → installed-file cache (size/mtime/sha) and manifest ETag
  launch.rs      → argument building, process spawn, log streaming
  paths.rs       → data dir layout
src-tauri/tests/ → integration tests (against fixture JSON, no network)
ui/              → static index.html + app.js (sign-in, Play, progress, log)
docs/            → manifest format, release/update runbook
```

## Code Style
Plain, boring Rust: `Result<T, anyhow::Error>` at the edges, small modules, no traits without a second implementation.

```rust
pub async fn sync_mods(dir: &Path, wanted: &[Mod]) -> anyhow::Result<SyncReport> {
    let mut report = SyncReport::default();
    for m in wanted {
        let path = dir.join(&m.file);
        if sha256_file(&path).ok().as_deref() != Some(&m.sha256) {
            download_verified(&m.url, &path, &m.sha256).await?;
            report.downloaded += 1;
        }
    }
    report.removed = remove_unlisted(dir, wanted)?;
    Ok(report)
}
```

Conventions: `snake_case`, `cargo fmt` defaults, no `unwrap()` outside tests.

## Testing Strategy
- **Unit (`cargo test`):** manifest parsing, mod diff and sync against a temp dir, argument building from fixture version JSONs, path-traversal rejection for manifest filenames.
- **Integration:** download and verify against a local `httpbin`-style test server (hash mismatch must fail and must not leave a partial file).
- **Manual (per release):** full Microsoft sign-in and real launch into the server on Linux and Windows. Auth and the actual game launch cannot be meaningfully automated.
- No coverage target. Every parser and every deletion path has a test.

## Boundaries
- **Always:** verify SHA-256 before a file is placed in `mods/`, write downloads to a temp file and rename atomically, reject manifest filenames containing path separators or `..`, keep tokens in the OS keyring.
- **Ask first:** adding a dependency, changing the manifest schema, changing the update key or update URL, anything that deletes files outside `mods/`.
- **Never:** spawn the game when preflight reports an error, silently skip a preflight check, commit the Azure client secret (a public client ID is fine) or the updater private key, log tokens, delete saves or options, support offline/cracked accounts, or auto-download from a URL that isn't HTTPS.

## Success Criteria
1. Fresh machine, clean install: sign in, press Play, and reach the server's multiplayer screen with all manifest mods loaded, with no manual steps.
2. Owner bumps the manifest (adds, updates and removes one mod each). The next launch applies exactly those changes and nothing else.
3. A corrupted or tampered mod jar (wrong hash) is never loaded: the launcher fails with a clear message.
4. Launching a second time with nothing changed makes no downloads, hashes nothing, and spawns the JVM in under 2 seconds on a warm cache (excluding network latency of the auth refresh).
4a. A manifest with a mod missing a required dependency, a mod built for the wrong Minecraft version, or a `breaks` conflict is rejected by both `redlauncher-check` (CI) and the client preflight, with a message naming the mod and the problem. The JVM is never spawned.
4b. A fully valid manifest passes preflight with no errors. Preflight over ~100 mods takes under 1 second (it reads zip directories only).
5a. Changing the manifest from 26.3 to 26.4 (and its mods) updates an existing install with no launcher release, including fetching the correct Java runtime if the major version changed.
5b. A config seed is written when absent, preserved when present, and replaced only with `"overwrite": true`.
5. Offline with a previously installed setup: the launcher still plays and shows a "couldn't check for updates" notice.
6. A new launcher release is picked up by an older install via the updater, signature-verified, on both OSes.
7. `cargo clippy -D warnings`, `cargo fmt --check` and `cargo test` pass.

## Out of Scope (Deferred)
- Multiple instances/profiles: single-server by design.
- Forge/NeoForge and loader choice: Fabric only.
- Modrinth/CurseForge browsing and per-friend mod picks: owner publishes everything.
- macOS: untested; add when a friend needs it.
- Skins, Bedrock, offline accounts, public release.
- Delta/partial downloads and a download cache shared across versions.
- Owner-side tooling to generate the manifest from a mod folder (V1 owner edits JSON; a small `manifest-gen` CLI is the first V2 candidate).

## Open Questions
1. ~~Azure app and Mojang approval~~ **Resolved:** the app is registered and approved. The client ID is read at build time from the `AZURE_CLIENT_ID` env var (set as a GitHub Actions repo variable for releases). It is a public identifier, so it is not a secret, but it stays out of the source.
2. ~~Fabric on 26.x~~ **Resolved:** you confirm 26.3 builds exist. The `redlauncher-check` CI job (see Preflight) also verifies this on every manifest change, and will do the same for 26.4.
3. ~~UI tech~~ **Resolved:** Tauri 2 with the thin static frontend.
4. ~~Repo layout~~ **Resolved:** single repo for now, with content under `server/`. A later move to your VPS only changes the manifest base URL.

No open questions remain.

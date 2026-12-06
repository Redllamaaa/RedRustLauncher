# RedLauncher V1: Task List

Plan: [plan.md](plan.md). Spec: [../SPEC.md](../SPEC.md). Sizes: S = 1-2 files, M = 3-5 files.
Common verification for every task: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` pass.

## Phase 1: Foundation and risk

- [x] **Task 1: Scaffold workspace and tooling** (S)
  - Acceptance: Tauri 2 project builds; `src-tauri` is a lib plus `main.rs`; release profile set (`lto=thin`, `codegen-units=1`, `strip`, `panic=abort`); `paths.rs` returns the data-dir layout (instance, versions, libraries, assets, runtime, state) per OS; empty window opens.
  - Verify: `cargo tauri dev` opens a window; a `paths.rs` unit test passes on Linux.
  - Depends on: none
  - Files: `Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `src-tauri/src/{lib,main,paths}.rs`

- [x] **Task 2: Microsoft login chain** (M)
  - Acceptance: device-code sign-in → Xbox Live → XSTS → Minecraft token → entitlement check → profile (uuid, name) works against the real service using `AZURE_CLIENT_ID`; refresh token stored in the OS keyring; silent refresh works on second run; each failure (no game, no Xbox profile, child account, expired refresh) yields a distinct readable error. Tokens are never logged.
  - Verify: unit tests for response parsing against fixture JSON; manual: `cargo run --bin dev -- login` with your account twice (second is silent).
  - Depends on: 1
  - Files: `src-tauri/src/auth.rs`, `src-tauri/src/bin/dev.rs`, `src-tauri/tests/auth_parse.rs`

- [x] **Task 3: Manifest model, state file, real 26.3 fixtures** (M)
  - Acceptance: `manifest.rs` parses and validates the spec'd manifest (schema field, filename and config-path confinement rejects `..` and separators); ETag-conditional fetch; `state.rs` reads/writes the installed-file cache; real 26.3 Mojang version JSON, asset index and Fabric profile JSON are saved under `src-tauri/tests/fixtures/`; the Mojang version JSON `javaVersion` field is read.
  - Verify: tests: valid manifest parses, traversal filenames rejected, state round-trips, fixtures parse into the version-JSON structs.
  - Depends on: 1
  - Files: `src-tauri/src/{manifest,state}.rs`, `src-tauri/tests/manifest.rs`, `src-tauri/tests/fixtures/*`, `server/manifest.json` (initial, can be empty mod list)

### Checkpoint A
- [x] All tests pass; you can log in from the dev CLI; real 26.3 fixtures captured and reviewed (any surprise in the 26.x format is noted in plan.md before Phase 2).

## Phase 2: Vanilla launch (headless)

- [x] **Task 4: Download engine** (M)
  - Acceptance: bounded-concurrency (~16) downloads over one pooled client; SHA streamed during download; writes to temp then atomic rename; mismatch deletes the temp and errors; skips files whose size+mtime match the state cache; progress events through a channel; a partial file never appears at the final path.
  - Verify: integration tests against a local test server: success, hash mismatch, interrupted download, cache skip (second run makes zero requests).
  - Depends on: 3
  - Files: `src-tauri/src/download.rs`, `src-tauri/tests/download.rs`, `src-tauri/src/state.rs` (small)

- [x] **Task 5: Vanilla install** (M)
  - Acceptance: from the 26.3 version JSON installs the client jar, libraries (evaluating `rules` for OS/arch and extracting natives where required), asset index and assets (objects by hash); idempotent.
  - Verify: tests: library rule evaluation for linux/windows fixtures; manual: `dev -- install 26.3` populates the data dir; rerun downloads nothing.
  - Depends on: 4
  - Files: `src-tauri/src/install.rs`, `src-tauri/tests/install_rules.rs`

- [x] **Task 6: Java runtime download** (S)
  - Acceptance: reads the required major from the version JSON, downloads and verifies the matching Adoptium JRE into the data dir for this OS/arch, reuses it afterwards; never touches system Java; re-fetches if the required major changes.
  - Verify: test mapping (os, arch, major) → download URL/path; manual: `dev -- java <major>` then `runtime/bin/java -version` prints the major.
  - Depends on: 4
  - Files: `src-tauri/src/java.rs` (or inside `install.rs`), `src-tauri/tests/java.rs`

- [x] **Task 7: Launch builder, spawn, quick-join** (M)
  - Acceptance: builds JVM and game arguments from the version JSON (variable substitution, rules, classpath ordering, natives dir), including `--quickPlayMultiplayer <server>`; spawns the JVM; streams stdout/stderr lines through a channel; reports the exit status.
  - Verify: argument-builder tests against the 26.3 fixture; manual: `dev -- play` launches vanilla 26.3 and lands on your server.
  - Depends on: 2, 5, 6
  - Files: `src-tauri/src/launch.rs`, `src-tauri/tests/launch_args.rs`

### Checkpoint B
- [x] Vanilla 26.3 launches into your server from the dev CLI on Linux; second launch downloads and hashes nothing. If the 26.x quick-play flag behaves differently than the spec, update the spec before continuing.
  - Result: launched as Redllamaaa_, quick-play connected to cutie.redllamaaa.uk (spec flag `--quickPlayMultiplayer` behaves as written). The server then refused vanilla ("requires Fabric Loader and Fabric API"), which is expected until Task 8.

## Phase 3: Fabric, mods, safety

- [x] **Task 8: Fabric profile install** (S)
  - Acceptance: fetches the Fabric profile JSON for (minecraft, loader) from Fabric meta; merges `inheritsFrom` onto the vanilla version (libraries, main class, arguments); installs its libraries through the download engine; launch uses the merged profile.
  - Verify: merge test with the fixture (main class becomes Fabric's, libs are the union); manual: `dev -- play` shows the Fabric loader in the game's log.
  - Depends on: 5, 7
  - Files: `src-tauri/src/fabric.rs`, `src-tauri/src/launch.rs` (small), `src-tauri/tests/fabric_merge.rs`

- [x] **Task 9: Mod and config-seed sync** (M)
  - Acceptance: `mods/` matches `mods[]` exactly (download missing or wrong-hash, delete unlisted jars); `configs[]` entries are written if absent, kept if present, replaced when `overwrite` is true; nothing outside `mods/` and the listed config paths is touched; unchanged manifest (ETag hit) skips the step.
  - Verify: temp-dir tests for add/update/remove, config absent/present/overwrite, and a malicious path rejected; manual: edit the manifest and see exactly those changes.
  - Depends on: 3, 4
  - Files: `src-tauri/src/mods.rs`, `src-tauri/tests/mod_sync.rs`

- [x] **Task 10: Preflight: metadata and version predicates** (M)
  - Acceptance: reads `fabric.mod.json` from a jar (and nested `jars`); extracts id, version, `depends`, `breaks`, `conflicts`, `recommends`, `provides`, `environment`; implements Fabric version predicates (`>=`, `<`, `~`, `^`, `x`, `*`, ranges, `||`); an unparseable predicate yields a warning marker, never a panic.
  - Verify: table-driven tests including predicates taken from the real mods in your manifest; jar with no `fabric.mod.json` reports cleanly.
  - Depends on: 1
  - Files: `src-tauri/src/preflight/{meta,version}.rs`, `src-tauri/src/preflight/mod.rs`, `src-tauri/tests/preflight_meta.rs`

- [x] **Task 11: Preflight: checks, client wiring, crash summary** (M)
  - Acceptance: implements the spec's check table (missing/out-of-range dependency, `breaks`, duplicate ids, corrupt jar, Java major, MC and loader existence, environment warning), with severities; errors block the spawn and name the mod and problem; warnings are shown and the launch continues; after an abnormal exit the newest `crash-reports/*.txt` summary and path are surfaced.
  - Verify: one test per row of the check table; manual: a manifest with a deliberately missing dependency refuses to launch with a clear message.
  - Depends on: 7, 9, 10
  - Files: `src-tauri/src/preflight/checks.rs`, `src-tauri/src/launch.rs` (small), `src-tauri/src/crash.rs`, `src-tauri/tests/preflight_checks.rs`

- [x] **Task 12: `redlauncher-check` binary and manifest CI** (S)
  - Acceptance: `redlauncher-check <manifest.json>` downloads the listed jars to a temp dir, runs preflight, prints issues, and exits non-zero on any error; a GitHub Actions job runs it on changes to `server/**`; the check verifies the Minecraft version and Fabric loader exist upstream.
  - Verify: run it against a good manifest (exit 0) and a deliberately broken one (non-zero) locally; the workflow passes on a PR.
  - Depends on: 11
  - Files: `src-tauri/src/bin/check.rs`, `.github/workflows/manifest-check.yml`

### Checkpoint C
- [x] Headless pipeline end to end on Linux: login → sync → preflight → Fabric launch into your server. A broken manifest is rejected by both the CLI and CI. Review with you before UI work.
  - Result: `dev play` joins the server on the real manifest; CI passes the real manifest and failed a throwaway PR (#1, closed unmerged) with `puzzleslib` removed. Both take about 4.5 min on a cold runner (the build dominates).

## Phase 4: UI and release

- [x] **Task 13: Tauri commands and static UI** (M)
  - Acceptance: commands `status`, `login`, `play`, `verify_files`, `logout`; Rust emits events (progress, log lines, preflight issues, state changes); `ui/index.html` + `app.js` (no build step) shows the signed-in name, a Play button, a progress bar, a log pane, and readable preflight and crash messages; Play is disabled while running.
  - Verify: `cargo tauri dev`: sign in, press Play, join the server; offline launch shows the "couldn't check for updates" notice and still plays.
  - Depends on: 11
  - Files: `src-tauri/src/lib.rs`, `src-tauri/src/commands.rs`, `ui/index.html`, `ui/app.js`, `src-tauri/tauri.conf.json`

- [x] **Task 14: Self-update and release workflow** (M)
  - Acceptance: `tauri-plugin-updater` configured with the public key; a GitHub Actions workflow on tag builds Linux and Windows bundles, signs them, attaches the bundles and `latest.json` to the release, with `AZURE_CLIENT_ID` supplied from repo variables; the launcher checks for updates on startup and installs on confirmation.
  - Verify: install release N, publish N+1, and the installed copy offers and applies the update (signature verified) on Linux and Windows.
  - Result: Linux verified end to end: installed v0.1.0 AppImage, published v0.1.1, the app offered the update and applied it (signature verified). Windows installer is built and signed by the same workflow but its in-place update is not yet tested; that moves to Task 15.
  - Depends on: 13
  - Files: `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, `src-tauri/src/lib.rs`, `.github/workflows/release.yml`, `docs/release.md`

- [ ] **Task 15: Acceptance, 26.4 rehearsal, docs** (S)
  - Acceptance: every spec success criterion is walked through and ticked on Linux and Windows (Windows by a friend or a Windows runner); a rehearsal bumps the manifest to a newer version in a branch and the existing install migrates (including a Java major change if applicable); `docs/manifest.md` documents the manifest and how to publish a change; warm-launch timing recorded.
  - Verify: the criteria checklist in this file is fully checked, with notes for any that were waived.
  - Depends on: 14
  - Files: `docs/manifest.md`, `docs/release.md`, `tasks/todo.md`

### Task 15 acceptance checklist (spec success criteria)
Legend: L = Linux, W = Windows. Tick when walked through, with a note if waived.
- [x] 1. Clean install: sign in, Play, reach the server with all mods (L done, W still to do). Linux, empty data dir, release build: 35.5 s to JVM spawn (19 mods, Minecraft, libraries, assets, Fabric and Java 25 downloaded), then the game logged `Connecting to cutie.redllamaaa.uk, 25565` as Redllamaaa_.
- [x] 2. Manifest add/update/remove one mod each: next launch applies exactly those (L); sync level: exactly +2/-2 jars, 15 untouched (dev, isolated data dir)
- [x] 3. Tampered jar (wrong hash) is never loaded; clear message (L); hash mismatch error names the jar, nothing left in mods/
- [x] 4. Second launch: no downloads, no hashing, JVM spawn under 2 s warm (L). Release build, real install: auth refresh 2.09 s (excluded by the spec); after it, sync + install checks + preflight take 0.08 s to JVM spawn; 0 downloaded, 19 unchanged; the process had read only 17 MB at spawn (preflight reading mod jars), versus hundreds of MB of libraries and assets, so none were hashed.
- [x] 4a. Missing dependency / wrong MC version / `breaks` rejected by CI and client; JVM never spawned (L); CLI exit 1 naming both mods; client printed the same errors and did not spawn the JVM
- [x] 4b. Valid manifest passes preflight with no errors, ~100 mods under 1 s (L); 19 mods, 0 errors, whole check 1.4 s incl. downloads
- [ ] 5a. 26.3 to 26.4 migration, incl. Java major change if any. Blocked: 26.4 does not exist upstream yet (`redlauncher-check` reports it). Rehearse when it is published.
- [x] 5b. Config seed: written if absent, kept if present, replaced with `overwrite` (L); absent written, present kept, overwrite replaces once per new sha256 (by design)
- [x] 5. Offline with an install: plays and shows the notice (L; W still to do). Fixed: the last sign-in's name and uuid are saved in the keyring and, when the Microsoft refresh can't reach the network, the game starts with them (placeholder token, notice "Offline: starting as NAME..."; the next Play retries the sign-in). Verified on Linux with no network: preflight passes, game starts as the saved profile. Unit tests for the saved-profile round trip.
- [ ] 6. Updater picks up a new release (L done in Task 14; W)
- [ ] 7. fmt, clippy `-D warnings`, tests pass (done on every task)

Windows: hand `docs/windows-test.md` to a friend and record their results against criteria 1, 5 and 6 above.

### Checkpoint D
- [ ] All spec success criteria met; ready for friends to install.

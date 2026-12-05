# Implementation Plan: RedLauncher V1

Source spec: [SPEC.md](../SPEC.md). Tasks are tracked in [tasks/todo.md](todo.md).

## Overview
A Tauri 2 launcher for one friends' Fabric server. All logic is Rust and lives in a library crate. The Tauri shell, the `redlauncher-check` CI binary and a dev CLI are thin callers of that library. The library is built and proven headless first (auth → install → launch → Fabric → mods → preflight), and the UI, updater and release pipeline go on last, so the risky parts fail early and the UI is a thin skin over something that already works.

## Architecture Decisions
- **Library first, UI last.** `src-tauri/src/lib.rs` holds the logic. `main.rs` (Tauri), `bin/check.rs` and `bin/dev.rs` (headless harness) are thin. This makes everything testable without a window and lets us verify a real launch before any UI exists.
- **Real 26.3 fixtures from day one.** Minecraft's 26.x versioning is newer than my knowledge. Task 3 fetches the real 26.3 version JSON, asset index and Fabric profile and saves them as fixtures. Every later parser is written against the real thing, not 1.21-era assumptions. Nothing hardcodes a Minecraft or Java version.
- **One download engine** (Task 4) is reused by assets, libraries, JRE, mods, configs and CI checking: bounded concurrency, streaming SHA, temp file plus atomic rename, and a `(path, size, mtime, sha)` state cache.
- **Preflight is pure.** It takes parsed `ModMeta` values and returns a list of issues, so it is table-tested with no network. The client and CI binary share it.
- **Auth first.** The Microsoft → Xbox → XSTS → Minecraft chain is the highest-risk integration, and nothing else is useful without a token. It is proven in Task 2 against the real service.
- **Manifest base URL is one constant**, with a build-time env override, for a later VPS move. `AZURE_CLIENT_ID` is read with `option_env!` at build time.
- **No new dependency beyond the spec's stack** without asking (Boundaries). Crates the plan may need beyond it (`semver`-style parsing is hand-rolled per spec; `clap` for the dev CLI is the one I'd propose) are called out in the task that needs them.

## Dependency Graph
```
Scaffold(1) ─┬─ Auth(2) ───────────────────────────────┐
             ├─ Manifest+fixtures(3) ─┬─ Download engine(4) ─ Vanilla install(5) ─ JRE(6) ─ Launch(7)
             │                        │                                                       │
             │                        └─ Fabric install(8) ───────────────────────────────────┤
             │                           Mod+config sync(9) ──────────────────────────────────┤
             └─ Preflight parse(10) ─ Preflight checks(11) ─┬─ check bin + CI(12)              │
                                                            └──────────────┬────────────────┘
                                                                  Headless E2E checkpoint
                                                                           │
                                          Tauri commands + UI(13) ─ Updater + release(14) ─ Acceptance(15)
```
Parallelizable once Task 4 lands: 5/6 (vanilla path), 8, 9, and 10/11 (preflight is independent of downloads until wiring).

## Task List
See [todo.md](todo.md) for the full checklist with acceptance criteria and verification. Order:

### Phase 1: Foundation and risk
1. Scaffold workspace and tooling
2. Microsoft login chain (proven against the real service)
3. Manifest model, state file, real 26.3 fixtures

### Checkpoint A: auth works, fixtures captured

### Phase 2: Vanilla launch (headless)
4. Download engine
5. Vanilla install (version JSON, jar, libraries, assets)
6. Java runtime download
7. Launch builder + spawn + quick-join

### Checkpoint B: vanilla 26.3 launches into the server from the dev CLI

### Phase 3: Fabric, mods, safety
8. Fabric profile install
9. Mod and config-seed sync
10. Preflight: `fabric.mod.json` + version predicates
11. Preflight: checks, wiring, crash summary
12. `redlauncher-check` + manifest CI

### Checkpoint C: full headless pipeline, bad manifests rejected

### Phase 4: UI and release
13. Tauri commands + static UI
14. Self-update + release workflow
15. Cross-OS acceptance + 26.4 rehearsal + docs

### Checkpoint D: all success criteria met

## Findings from the real 26.3 data (Task 3)
Captured from Mojang and Fabric meta on 2026-12-05; these change later tasks:
- **Java 25.** `javaVersion` is `{component: java-runtime-epsilon, majorVersion: 25}`. Task 6 must fetch Java 25 (read from the JSON, never hardcoded).
- **No native extraction (Task 5 gets simpler).** There is no `natives`/`classifiers`. Natives (LWJGL, jtracy) are ordinary libraries named `...:natives-linux` etc., chosen by OS `rules`, and go on the classpath. `${natives_directory}` is only a writable scratch dir the JVM args point at.
- **New `default-user-jvm` argument list** (`-Xms2G -Xmx4G`, GC flags, ZGC rules). Task 7 must decide whether to apply these defaults (it should, with a user-overridable memory setting later).
- **OS rules have `versionRange`** (Windows 10.0.17134 split for GC flags) and `arch` rules (`x86`). Task 5/7 rule evaluation must handle both.
- **Quick join confirmed:** `--quickPlayMultiplayer ${quickPlayMultiplayer}` is gated on feature `is_quick_play_multiplayer`; `has_quick_plays_support` also adds `--quickPlayPath` (needs a writable log path).
- **Fabric profile:** `fabric-loader` 0.20.1 is stable for 26.3 (intermediary `0.0.0`, i.e. no mapping libraries). Its libraries are Maven coordinates with a base `url` and hashes; the `fabric-loader` entry itself has **no hash**, so Task 8 must fetch its published `.sha1` or pin it another way. Main class `net.fabricmc.loader.impl.launch.knot.KnotClient`.
- **26.4 is already at `26.4-rc-1`** upstream, so the bump rehearsal in Task 15 can use real data soon.
- The manifest's `server` is a placeholder (`play.example.com:25565`) until you give me the real address.
- Hardening found by tests: control characters in mod file names and config paths are rejected.

## Risks and Mitigations
| Risk | Impact | Mitigation |
|---|---|---|
| 26.x version JSON, argument format or `--quickPlayMultiplayer` behave differently than I expect | High | Task 3 captures real fixtures; Task 7 is verified by a real launch at Checkpoint B, not by unit tests alone. |
| Microsoft/Xbox chain edge cases (child accounts, no Xbox profile, no entitlement) | High | Task 2 maps each failure to a readable message; tested with your real account first. |
| Fabric loader or a mod's declared ranges reject 26.3 | Med | CI check (Task 12) catches it at publish time, so friends never see it. |
| Hand-rolled Fabric version predicates mis-parse a real mod | Med | Unparseable predicate is a warning, not a block; table tests include predicates harvested from the real mod jars at Task 10. |
| Natives/libraries differ per OS (rules, classifiers) | Med | Library rule evaluation is tested with Linux and Windows fixtures; Checkpoint D requires a real run on both. |
| Tauri updater signing misconfigured, bricking self-update | Med | Task 14 tests an update from release N to N+1 before declaring done; the private key is a repo secret. |
| Preflight gives false confidence | Med | Spec states the limit; the crash-report summary (Task 11) is the second line of defense. |
| Windows not available to the developer for testing | Med | GitHub Actions `windows-latest` builds and runs unit tests; a friend does the manual run at Task 15. |

## Open Questions
- None blocking. At Task 2 I'll need `AZURE_CLIENT_ID` in your shell environment (`export AZURE_CLIENT_ID=…`), and at Task 15 a Windows tester.

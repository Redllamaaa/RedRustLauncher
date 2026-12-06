# Releasing RedLauncher

Friends install once; after that the launcher updates itself from GitHub Releases.

## One-time setup

1. **Signing key** (keep it private, never commit it; if you lose it, installed copies can't be updated):
   ```
   cargo tauri signer generate -w ~/.tauri/redlauncher.key
   ```
   Put the **public** key (the `.key.pub` file's content, not a path) in `src-tauri/tauri.conf.json` under `plugins.updater.pubkey`.
2. **GitHub secrets** (repo → Settings → Secrets and variables → Actions → Secrets):
   - `TAURI_SIGNING_PRIVATE_KEY`: the content of `~/.tauri/redlauncher.key`
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: the password you chose (empty string if none)
3. **GitHub variable** (same page → Variables): `AZURE_CLIENT_ID`: the public Azure app client ID.
4. Settings → Actions → General → Workflow permissions: **Read and write**.

## Publishing a version

1. Bump `version` in `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml` (they must match; the updater compares against it).
2. Commit, then tag and push:
   ```
   git tag v0.1.1 && git push origin v0.1.1
   ```
3. The `release` workflow builds Linux (AppImage) and Windows (NSIS installer), signs them, and publishes the release with `latest.json`. Installed launchers see it on their next start and offer "Update and restart".

Updates are at `https://github.com/Redllamaaa/RedRustLauncher/releases/latest/download/latest.json`.

## Testing an update

Install release N, publish N+1, start the installed N: the banner offers N+1. Each platform must be checked on that platform.

## Changing the Minecraft version or mods

That is not a launcher release. Edit `server/manifest.json`; see the manifest CI job.

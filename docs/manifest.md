# The server manifest

`server/manifest.json` is the only thing that decides what every friend plays: the Minecraft version, the Fabric loader, the server address, the mods and the config seeds. The launcher fetches it on every launch from `play::MANIFEST_URL` (the raw file on `master`). Changing it never needs a launcher release.

## Fields

| Field | Meaning |
| --- | --- |
| `schema` | Always `1`. A launcher that doesn't understand the number refuses to run. |
| `minecraft` | Version id, e.g. `26.3`. Must exist in Mojang's version manifest. |
| `fabric_loader` | Loader version, e.g. `0.20.1`. Must be published for that Minecraft version. |
| `server` | `host` or `host:port`, used for quick play. |
| `mods[]` | `id` (the `fabric.mod.json` id), `file` (bare `.jar` name), `url` (https), `sha256` (64 lowercase hex). |
| `configs[]` | `path` (relative, under `config/`), `url` (https), `sha256`, `overwrite` (default `false`). |

Every path and URL is validated before anything touches the disk. Unsafe file names, paths outside `config/`, non-https URLs, bad hashes and duplicates are rejected.

## What the launcher does with it

- `mods/` is made to match `mods[]` exactly: missing or wrong-hash jars are downloaded, jars not listed are deleted.
- A config seed is written only if the file is absent. `"overwrite": true` replaces it once per version of the seed: the launcher remembers the `sha256` it applied, so a friend's later edit survives until you publish a seed with a new `sha256`. Nothing else in `config/`, and nothing outside `mods/` and the listed paths, is touched.
- If the manifest is unchanged (ETag hit) the sync is skipped. If the fetch fails and an install exists, the last good state launches with a notice.

## Publishing a change

1. Edit `server/manifest.json` on a branch.
   - Add a mod: host the jar (a GitHub release asset or a Modrinth CDN URL), then add an entry with `sha256sum <jar>`.
   - Update a mod: change `file`, `url` and `sha256`.
   - Remove a mod: delete its entry.
2. Open a PR. The `manifest-check` workflow runs `redlauncher-check`, which downloads every jar and runs the same preflight the launcher runs: missing dependencies, out-of-range versions, `breaks`, duplicate ids, corrupt jars, wrong Java major, and a Minecraft version or loader that doesn't exist. Errors fail the check and name the mod.
3. Merge to `master`. The next launch of every friend picks it up.

Check locally first with:

```bash
cargo run --release --bin redlauncher-check -- server/manifest.json
```

## Moving to a new Minecraft version

Change `minecraft` and `fabric_loader`, then replace every mod with a build for the new version (the check will list the ones that don't match). The existing installs migrate on their next launch: the launcher installs the new version and Fabric profile, fetches a new Java runtime if the required major changed, and syncs the mods.

The check fails with `Minecraft X doesn't exist upstream` until Mojang has published the version, so a bump branch can be prepared early but only merged once the check is green.

# Recipe: `hozd update`

How the self-update command is built, and the rules it must keep.

## Goal

`hozd update` replaces the running binary with the latest release from
<https://github.com/LeoBorai/hozd/releases>.

Rules:

- **Lazy.** Nothing runs unless the user types the command. No background version check, no telemetry.
- **Verified.** The download is always checked against the SHA-256 that GitHub reports for the asset.
- **Confirmed.** The user sees the SHA-256 and a link to the asset, and must answer `y` before anything is downloaded.

## Layout

```
crates/hozd/src/
  update.rs           orchestration, UpdateError, confirmation prompt
  update/github.rs    GitHub client: latest release, download, digest check
  update/version.rs   semver comparison, release triple for this OS/CPU
  update/install.rs   extract the binary from the archive, replace the running one
```

Wiring: `Command::Update` in `cli.rs` is a unit variant. `cli::run` handles it before any
connection or session setup, prints the result to stderr, and exits 0 on success or 1 on error.

## Flow

1. **Platform.** `version::target_triple` maps `std::env::consts::{OS, ARCH}` to a release triple:
   `x86_64`/`aarch64` on Linux (`-unknown-linux-gnu`) and macOS (`-apple-darwin`). Anything else,
   Windows included, fails with `UpdateError::Unsupported` and a link to the releases page.
2. **Look up.** `GitHub::latest` calls `GET https://api.github.com/repos/LeoBorai/hozd/releases/latest`
   (HTTPS only, native root certificates, 60 s timeout, 4 MiB cap on the body).
3. **Pick the asset.** `parse_release` looks for `hozd-<tag>-<triple>.tar.gz`, the name the
   release workflow produces. The asset's `digest` field must be `sha256:<64 hex>`.
   If it is missing or malformed the update stops with `NoDigest`; there is no fallback.
4. **Compare.** `version::is_newer` parses the tag (leading `v` optional) and the running version
   with the `semver` crate. Not newer: print `hozd X is up to date` and stop.
   A tag that is not valid semver is an error, never an update.
5. **Confirm.** Stdin must be a terminal, or the command fails with `NotInteractive`. There is no
   `--yes`. The prompt shows version change, asset name, SHA-256 and the asset URL, then asks
   `[y/N]`. Only `y` or `yes` continues.
6. **Download.** `GitHub::download` fetches the asset (256 MiB cap) and hashes it with `sha2`.
   A mismatch with GitHub's digest returns `Mismatch` and nothing else happens. Callers only ever
   get bytes that passed the check.
7. **Install.** `install::install` reads `hozd` from the `.tar.gz` (`flate2` + `tar`), resolves
   the running executable with `current_exe` + `canonicalize`, writes the new binary to a temp file
   in the same directory, sets mode `0755`, and renames it over the old one. The rename is atomic,
   so a failure never leaves a half-written executable.

## Dependencies

| crate    | use                              |
|----------|----------------------------------|
| `ureq`   | HTTP (already used for Vault)    |
| `semver` | version comparison               |
| `sha2`   | SHA-256 of the download          |
| `flate2` | gunzip the archive               |
| `tar`    | read the archive                 |

## Tests

Unit tests sit next to the code they cover and need no network:

- `github.rs`: asset selection, missing or malformed digest, missing asset, checksum match and mismatch.
- `version.rs`: ordering, pre-releases (`1.0.0` > `1.0.0-rc.1`), invalid tags.
- `install.rs`: extract `hozd` from a generated archive, archive without `hozd`, replace leaves no temp files.
- `update.rs`: the prompt shows the digest and URL and defaults to no.

Not covered: a full update against a real newer release.

## Limits

- The install directory must be writable by the user. Otherwise the update fails with a `Replace`
  error; the command never escalates privileges.
- Windows is unsupported. Download the `.zip` from the releases page.
- The SHA-256 comes from the same API call as the asset link, so it guards against a corrupted or
  tampered download, not against a compromised GitHub account. The prompt shows the link so the
  user can compare by hand.

## Adding a platform

1. Add the target to the release workflow matrix (`.github/workflows/release.yml`).
2. Add its triple constant and match arm in `version::target_triple`.
3. If the archive is not `.tar.gz`, teach `github::parse_release` and `install::extract_binary` the new format.

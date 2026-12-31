# Releasing Siphon for Windows

1. Update the `siphon-desktop` version in `Cargo.toml` and refresh `Cargo.lock` with
   `cargo check`. Review the lockfile diff and merge the version change after Windows CI passes.
2. Check out the reviewed commit on `main`. To test packaging without publishing,
   follow the [local installer instructions](BUILDING.md#windows-installer).
3. When ready to publish, push a new tag for that commit. For example, for version
   `2.0.0`, run `git tag -a v2.0.0 -m "Siphon 2.0.0"` followed by
   `git push origin refs/tags/v2.0.0`. **Pushing the tag publishes a release automatically.**

The [release workflow](../.github/workflows/release.yml) requires an exact
`vMAJOR.MINOR.PATCH` match. The installer uses numeric Windows version fields,
so prerelease suffixes and build metadata are unsupported. The Windows job runs
the locked tests and builds the x64 installer with Inno Setup 6. A separate job
checks the tag still points at the built commit and publishes the installer,
its SHA-256 checksum, an Ed25519 signature (when signing is configured), and
generated release notes using the repository token.
If a run fails, inspect the Actions log and check for a draft release before
retrying. Keep published tags immutable.

## In-app update signing (one-time setup)

Installed Windows builds can download, verify, and apply updates silently on
restart ("Restart to update") once an Ed25519 update-signing keypair is
configured in GitHub Actions:

```bash
openssl genpkey -algorithm ED25519 -out siphon-update-private.pem
openssl pkey -in siphon-update-private.pem -pubout -out siphon-update-public.pem
openssl pkey -in siphon-update-private.pem -pubout -outform DER | tail -c 32 | base64 -w0
```

1. Save the full contents of `siphon-update-private.pem` as a GitHub Actions
   **Repository Secret** named `SIPHON_UPDATE_SIGNING_KEY` (only used by the
   isolated `publish` job).
2. Save the single-line base64 public key as a GitHub Actions **Repository
   Variable** named `SIPHON_UPDATE_PUBLIC_KEY` (embedded into `siphon-desktop.exe`
   at build time).
3. Keep `siphon-update-private.pem` stored safely offline and never commit it to
   the repository. Optionally share `siphon-update-public.pem` in release notes
   or documentation so users can verify `.sha256.sig` locally.

If a build has no embedded public key, a release has no `.sha256.sig` asset, or
Siphon is running outside its registered per-user Inno Setup installation (such
as `cargo run`), the updater fails closed and falls back to opening the official
GitHub installer or release page in the browser.

> **Bootstrap note:** Existing installations built before
> `SIPHON_UPDATE_PUBLIC_KEY` was configured do not have an embedded verification
> key and will perform one final browser-based update to the first signed
> release. All subsequent releases update silently in-app.

## Verify a download

Download the installer, `.sha256` checksum, and (for signed releases)
`.sha256.sig` signature to the same directory. In PowerShell, substitute the
version you downloaded and run the following commands to verify integrity:

```powershell
$file = 'Siphon-2.0.0-Setup-x64.exe'
$expected = (Get-Content -LiteralPath "$file.sha256" -Raw -ErrorAction Stop).Trim()
$hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256 -ErrorAction Stop).Hash
if ($expected -ne "$hash *$file") { throw 'Installer checksum mismatch.' }
```

To also verify the Ed25519 signature of `$file.sha256` using OpenSSL (with the
official public key PEM file `siphon-update-public.pem`):

```bash
base64 -d "$file.sha256.sig" > "$file.sha256.sig.bin"
openssl pkeyutl -verify -pubin -inkey siphon-update-public.pem -rawin \
  -in "$file.sha256" -sigfile "$file.sha256.sig.bin"
```

The checksum detects a damaged download, and the Ed25519 signature authenticates
the checksum against Siphon's release signing key. The Windows executable itself
is currently not Authenticode-signed.

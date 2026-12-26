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
its SHA-256 checksum and generated release notes using the repository token.
If a run fails, inspect the Actions log and check for a draft release before
retrying. Keep published tags immutable.

## Verify a download

Download both assets to the same directory. In PowerShell, substitute the
version you downloaded and run the following commands.

```powershell
$file = 'Siphon-2.0.0-Setup-x64.exe'
$expected = (Get-Content -LiteralPath "$file.sha256" -Raw -ErrorAction Stop).Trim()
$hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256 -ErrorAction Stop).Hash
if ($expected -ne "$hash *$file") { throw 'Installer checksum mismatch.' }
```

The checksum detects a damaged download. The installer is unsigned.

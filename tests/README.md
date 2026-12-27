# Windows integration tests

Run from the repository root on Windows with a disposable Windows account or CI runner. Close Siphon before testing IPC. Use a separate build directory for each worktree.

```powershell
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
$env:CARGO_BUILD_JOBS = '2'
cargo test --locked --test windows_download_recovery --test windows_share_lifecycle --test windows_native
```

The default suites use temporary recovery records, partials, upload folders and sample files. The public APIs still read the Windows account's Siphon preferences and may create its settings directory. Use default settings, especially for bandwidth and adapters. The tests interrupt transfers before successful publication to avoid adding history. A failed download can write history, so use a disposable profile.

- Download recovery uses a loopback range server that stalls the final response. Shutdown must flush completed chunks. After restart, cancellation must release the worker so removal can finish. Separate tests hold Windows file locks, retry cleanup and check retained user data.
- Sharing uses loopback clients. The production listener binds all IPv4 interfaces, so run on an isolated network. The tests use temporary sample data and check token rotation, listener shutdown, range delivery and upload approval through HTTP.
- Native tests create hidden windows and read back the DWM dark-mode flag. Caption and text color readback returned E_INVALIDARG on Windows 11 build 26300. IPC uses the application's session-wide mutex and named pipe. Avoid concurrent app launches.

## Interactive Explorer smoke test

Run only on an attended desktop. This ignored test asks the shell to open a temporary folder. Check that Explorer opens. The automated assertion covers shell dispatch only.

```powershell
cargo test --locked --test windows_native interactive_open_path_launches_file_manager -- --ignored --exact
```

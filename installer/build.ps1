param(
    [string]$OutputDir = [Environment]::GetFolderPath('Desktop'),
    [string]$Compiler,
    [string]$RuntimeDll
)

$ErrorActionPreference = 'Stop'
if (-not $Compiler) {
    $Compiler = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    if (-not $Compiler) {
        $Compiler = @("$env:LOCALAPPDATA\Programs", ${env:ProgramFiles(x86)}, $env:ProgramFiles) |
            ForEach-Object { Join-Path $_ 'Inno Setup 6\ISCC.exe' } |
            Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
}
if (-not $Compiler) { throw 'Install Inno Setup 6 or specify -Compiler.' }
if (-not $RuntimeDll) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vs) {
        $RuntimeDll = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll" |
            Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
}
if (-not $RuntimeDll) { throw 'Specify -RuntimeDll with the x64 VC redistributable vcruntime140.dll.' }
$OutputDir = (Resolve-Path -LiteralPath $OutputDir).Path
$RuntimeDll = (Resolve-Path -LiteralPath $RuntimeDll).Path
$Compiler = (Resolve-Path -LiteralPath $Compiler).Path

Push-Location "$PSScriptRoot\.."
try {
    $project = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not read package metadata.' }
    $package = $project.packages | Where-Object name -eq 'siphon-desktop'
    $version = $package.version
    # Use Cargo's paths so a stale icon from another build cannot be packaged.
    $binary = $icon = $null
    cargo build --locked --release --bin siphon-desktop --message-format=json-render-diagnostics |
        ForEach-Object {
            $event = $_ | ConvertFrom-Json
            if ($event.package_id -eq $package.id) {
                if ($event.reason -eq 'build-script-executed') {
                    $icon = Join-Path $event.out_dir 'siphon.ico'
                }
                if ($event.reason -eq 'compiler-artifact' -and $event.executable) {
                    $binary = $event.executable
                }
            }
        }
    if ($LASTEXITCODE -or !$binary -or !$icon) { throw 'Windows release build failed.' }
    $app = [IO.File]::ReadAllBytes($binary)
    $pe = [BitConverter]::ToInt32($app, 60)
    if ([BitConverter]::ToUInt16($app, $pe + 4) -ne 0x8664) { throw 'Expected a Windows x64 executable.' }

    & $Compiler /Qp "/O$OutputDir" "/DAppVersion=$version" "/DAppBinary=$binary" "/DAppIcon=$icon" "/DRuntimeDll=$RuntimeDll" "$PSScriptRoot\Siphon.iss"
    if ($LASTEXITCODE) { throw 'Inno Setup compilation failed.' }
    Get-Item -LiteralPath "$OutputDir\Siphon-$version-Setup-x64.exe"
} finally {
    Pop-Location
}

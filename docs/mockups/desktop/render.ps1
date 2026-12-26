param(
  [string[]]$Screens = @('downloads', 'downloads-light', 'networks', 'transfer', 'share', 'speedtest', 'library', 'settings', 'components'),
  [double]$Scale = 2
)
$ErrorActionPreference = 'Stop'
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$chrome = 'C:\Users\Qaiser\AppData\Local\ms-playwright\chromium_headless_shell-1255\chrome-headless-shell-win64\chrome-headless-shell.exe'
if (-not (Test-Path $chrome)) { throw "Chromium headless shell not found at $chrome" }
$map = @{
  'downloads'       = '01-downloads.png'
  'downloads-light' = '09-downloads-light.png'
  'networks'        = '02-networks.png'
  'transfer'        = '03-transfer.png'
  'share'           = '04-share.png'
  'speedtest'       = '05-speedtest.png'
  'library'         = '06-library.png'
  'settings'        = '07-settings.png'
  'components'      = '08-components.png'
}
foreach ($s in $Screens) {
  $out = Join-Path $dir $map[$s]
  $uri = ([System.Uri](Join-Path $dir 'screen.html')).AbsoluteUri + "?s=$s"
  $profile = Join-Path $env:TEMP "siphon-mockup-chrome-$s"
  $args = @(
    '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--no-first-run', '--no-default-browser-check',
    '--allow-file-access-from-files', "--user-data-dir=$profile",
    "--force-device-scale-factor=$Scale", '--window-size=1120,700', "--screenshot=$out", $uri
  )
  $proc = Start-Process -FilePath $chrome -ArgumentList $args -Wait -PassThru -NoNewWindow -RedirectStandardError (Join-Path $env:TEMP "siphon-mockup-$s.err") -RedirectStandardOutput (Join-Path $env:TEMP "siphon-mockup-$s.out")
  if (-not (Test-Path $out)) { throw "Failed to render $s (exit $($proc.ExitCode))" }
  Write-Output "rendered $($map[$s])"
}

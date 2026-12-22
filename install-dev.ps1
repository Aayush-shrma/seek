# Installs Seek for the current user, starts it at login, and hands Alt+Space over from Flow Launcher.
# Rerun after `cargo build --release` to update the installed copy.
$ErrorActionPreference = 'Stop'

# wherever cargo puts builds (target\ by default, or a target-dir from .cargo/config.toml)
$meta  = cargo metadata --format-version 1 --no-deps --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') | ConvertFrom-Json
$build = Join-Path $meta.target_directory 'release'
$dest  = Join-Path $env:LOCALAPPDATA 'Programs\Seek'
$run   = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

if (-not (Test-Path "$build\seek.exe")) { throw "No release build at $build. Run: cargo build --release" }

# 1. Stop running copies so files can be replaced and the hotkey is free.
Get-Process seek, Flow.Launcher -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800

# 2. Flow Launcher: don't start at login (both the Run entry and Flow's own setting, which would re-add it).
Remove-ItemProperty -Path $run -Name 'Flow.Launcher' -ErrorAction SilentlyContinue
$flowSettings = Join-Path $env:APPDATA 'FlowLauncher\Settings\Settings.json'
if (Test-Path $flowSettings) {
    $text = Get-Content $flowSettings -Raw
    $new = $text -replace '"StartFlowLauncherOnSystemStartup":\s*true', '"StartFlowLauncherOnSystemStartup": false'
    if ($new -ne $text) { [IO.File]::WriteAllText($flowSettings, $new) }
}

# 3. Copy Seek to a stable location.
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item "$build\seek.exe", "$build\WebView2Loader.dll" $dest -Force

# 4. Start Seek at login, hidden until Alt+Space.
Set-ItemProperty -Path $run -Name 'Seek' -Value "`"$dest\seek.exe`" --hidden"

# 5. Start it now.
Start-Process "$dest\seek.exe"
"Seek installed to $dest and set to start at login. Flow Launcher autostart is off."
"To undo: Remove-ItemProperty '$run' -Name Seek; and turn 'Start on system startup' back on in Flow's settings."

# Installs or updates Seek from the latest GitHub release. Run in PowerShell:
#   irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/get.ps1 | iex
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # the progress bar makes Invoke-WebRequest very slow
$setup = Join-Path $env:TEMP 'Seek-setup.exe'
Write-Host 'Downloading Seek...'
Invoke-WebRequest 'https://github.com/Aayush-shrma/seek/releases/latest/download/Seek-setup.exe' -OutFile $setup -UseBasicParsing
Write-Host 'Installing...'
Start-Process $setup -ArgumentList '/S' -Wait   # per-user install, no admin prompt
Remove-Item $setup
Start-Process (Join-Path $env:LOCALAPPDATA 'Seek\seek.exe')
Write-Host 'Seek is installed and running. Press Alt+Space to open it.'

# Removes Seek, then asks whether to delete its data too. Run in PowerShell:
#   irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/uninstall.ps1 | iex
$ErrorActionPreference = 'Stop'

# glyphs built from code points: Windows PowerShell 5.1 misreads non-ASCII in scripts saved without a BOM
$spin = 0x280B, 0x2819, 0x2839, 0x2838, 0x283C, 0x2834, 0x2826, 0x2827, 0x2807, 0x280F | ForEach-Object { [string][char]$_ }
$ok = [char]0x2713

function Step([string]$text, [scriptblock]$work) {
  # runs $work in the background and spins next to $text until it ends
  $job = Start-Job $work
  $i = 0
  while ($job.State -eq 'Running') {
    Write-Host -NoNewline ("`r  {0} {1}" -f $spin[$i++ % $spin.Count], $text) -ForegroundColor Cyan
    Start-Sleep -Milliseconds 80
  }
  Receive-Job $job -ErrorAction SilentlyContinue | Out-Null
  Remove-Job $job -Force
  Write-Host ("`r  $ok $text   ") -ForegroundColor Green
}

Write-Host ''
Write-Host '  Uninstalling Seek' -ForegroundColor White
Write-Host ''

Step 'Closing Seek' { Get-Process seek -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Milliseconds 600 }

Step 'Removing the app' {
  $dir = Join-Path $env:LOCALAPPDATA 'Seek'
  $un = Join-Path $dir 'uninstall.exe'
  if (Test-Path $un) {
    # _?= keeps the uninstaller in place so -Wait really waits for it
    Start-Process $un -ArgumentList '/S', "_?=$dir" -Wait
    Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
  # a copy installed from source with install-dev.ps1
  Remove-Item (Join-Path $env:LOCALAPPDATA 'Programs\Seek') -Recurse -Force -ErrorAction SilentlyContinue
  Remove-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name Seek -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host '  Also delete your Seek data (search index, learned results, settings)? ' -NoNewline
Write-Host '[y/N] ' -ForegroundColor Yellow -NoNewline
$answer = Read-Host
if ($answer -match '^(y|yes)$') {
  Step 'Deleting your data' {
    Remove-Item (Join-Path $env:APPDATA 'dev.seek.launcher'), (Join-Path $env:LOCALAPPDATA 'dev.seek.launcher') -Recurse -Force -ErrorAction SilentlyContinue
  }
} else {
  Write-Host "  Kept your data in $env:APPDATA\dev.seek.launcher" -ForegroundColor DarkGray
}

Write-Host ''
Write-Host '  Seek is uninstalled. Bye!' -ForegroundColor Green
Write-Host ''

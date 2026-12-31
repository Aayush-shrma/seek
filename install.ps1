# Installs or updates Seek from the latest GitHub release. Run in PowerShell:
#   irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$url = 'https://github.com/Aayush-shrma/seek/releases/latest/download/Seek-setup.exe'

# glyphs built from code points: Windows PowerShell 5.1 misreads non-ASCII in scripts saved without a BOM
$spin = 0x280B, 0x2819, 0x2839, 0x2838, 0x283C, 0x2834, 0x2826, 0x2827, 0x2807, 0x280F | ForEach-Object { [string][char]$_ }
$ok, $full, $empty = [char]0x2713, [char]0x2588, [char]0x2591

function Step([string]$text, [scriptblock]$done) {
  # spins next to $text until $done returns true
  $i = 0
  while (-not (& $done)) {
    Write-Host -NoNewline ("`r  {0} {1}" -f $spin[$i++ % $spin.Count], $text) -ForegroundColor Cyan
    Start-Sleep -Milliseconds 80
  }
  Write-Host ("`r  $ok $text   ") -ForegroundColor Green
}

Write-Host ''
Write-Host '  Seek' -ForegroundColor White -NoNewline
Write-Host '  one search bar for apps, files, and text in images and PDFs' -ForegroundColor DarkGray
Write-Host ''

# download with a live progress bar
$setup = Join-Path $env:TEMP 'Seek-setup.exe'
$res = [Net.WebRequest]::Create($url).GetResponse()
$total = [double]$res.ContentLength
$in = $res.GetResponseStream()
$out = [IO.File]::Create($setup)
$err = $null
try {
  $buf = New-Object byte[] 65536
  $got = 0
  while (($n = $in.Read($buf, 0, $buf.Length)) -gt 0) {
    $out.Write($buf, 0, $n)
    $got += $n
    $f = if ($total -gt 0) { $got / $total } else { 0 }
    $w = [int](28 * $f)
    Write-Host -NoNewline ("`r  {0} Downloading  {1}{2} {3,3}%  {4:N1} MB" -f $spin[[int]($got / 65536) % $spin.Count], ([string]$full * $w), ([string]$empty * (28 - $w)), [int](100 * $f), ($got / 1MB)) -ForegroundColor Cyan
  }
  if ($total -gt 0 -and $got -ne $total) { throw "Download incomplete: got $got of $total bytes" }
} catch {
  $err = $_
} finally {
  $out.Close(); $in.Close(); $res.Close()
}
if ($err) {
  Remove-Item $setup -ErrorAction SilentlyContinue
  throw $err
}
Write-Host ("`r  $ok Downloaded {0:N1} MB" -f ($got / 1MB)).PadRight(64) -ForegroundColor Green

# close a running copy so its files can be replaced
Get-Process seek -ErrorAction SilentlyContinue | Stop-Process -Force

$p = Start-Process $setup -ArgumentList '/S' -PassThru   # per-user install, no admin prompt
$null = $p.Handle   # ExitCode stays $null unless Handle is read while the process runs
Step 'Installing' { $p.HasExited }
Remove-Item $setup -ErrorAction SilentlyContinue
if ($p.ExitCode -ne 0) { throw "Installer failed with exit code $($p.ExitCode)" }

$exe = Join-Path $env:LOCALAPPDATA 'Seek\seek.exe'
if (-not (Test-Path $exe)) { throw "Install finished but $exe is missing (installer exit code $($p.ExitCode))" }
Start-Process $exe
$t0 = Get-Date
Step 'Starting Seek' { ((Get-Date) - $t0).TotalSeconds -gt 1.2 }

Write-Host ''
Write-Host '  Done! Press ' -NoNewline
Write-Host 'Alt+Space' -ForegroundColor Yellow -NoNewline
Write-Host ' to search. It starts with Windows; to remove it later run:'
Write-Host '  irm https://raw.githubusercontent.com/Aayush-shrma/seek/main/uninstall.ps1 | iex' -ForegroundColor DarkGray
Write-Host ''

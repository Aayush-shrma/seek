# Signs a scanned Seek-setup.exe and adds the signature to its GitHub release. Installed copies refuse an update without it.
#   .\sign-release.ps1 0.3.12 C:\path\to\Seek-setup.exe
# The key is only on the owner's PC. If it is lost, installed copies can't update by themselves any more: keep a backup.
param([Parameter(Mandatory)][string]$Version, [Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$dir = New-Item -ItemType Directory (Join-Path $env:TEMP "seek-sign-$([guid]::NewGuid())")
try {
  # the signature covers this name, so an old installer can't be passed off as a newer version
  $exe = Join-Path $dir "Seek-setup-$Version.exe"
  Copy-Item $Setup $exe
  npx --yes '@tauri-apps/cli@2' signer sign -f "$HOME\.tauri\seek.key" --password= $exe | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'signing failed' }
  # Tauri wraps the minisign file in base64
  $sig = Join-Path $dir 'Seek-setup.exe.minisig'
  [IO.File]::WriteAllBytes($sig, [Convert]::FromBase64String([IO.File]::ReadAllText("$exe.sig")))
  gh release upload "v$Version" $sig --clobber
  if ($LASTEXITCODE -ne 0) { throw 'upload failed' }
} finally { Remove-Item $dir -Recurse -Force }

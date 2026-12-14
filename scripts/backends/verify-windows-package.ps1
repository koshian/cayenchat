param(
  [Parameter(Mandatory = $true)][string]$Archive,
  [Parameter(Mandatory = $true)][string]$ExpectedKey
)
$ErrorActionPreference = 'Stop'
$archivePath = (Resolve-Path $Archive).Path
# A non-ASCII folder name, as a user's profile may have: the DLLs must load
# from there too.
$extract = Join-Path (Join-Path (Get-Location) 'target/tmp') ('windows-package-日本語-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $extract | Out-Null
try {
  Expand-Archive -LiteralPath $archivePath -DestinationPath $extract
  foreach ($name in @('cayenchat.exe', 'cayenslated.exe', 'llama.dll', 'ggml.dll', 'ggml-base.dll', 'LICENSE-llama.cpp-MIT.txt', 'manifest.json')) {
    $path = if ($name -eq 'manifest.json') { Join-Path $extract 'backends/manifest.json' }
      elseif ($name -eq 'LICENSE-llama.cpp-MIT.txt') { Join-Path $extract "backends/$name" }
      else { Join-Path $extract $name }
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "package is missing $name" }
  }
  $manifestPath = Join-Path $extract 'backends/manifest.json'
  $manifest = Get-Content -Raw -LiteralPath $manifestPath | ConvertFrom-Json
  if ($manifest.schema -ne 1 -or $manifest.key -cne $ExpectedKey) { throw 'manifest schema or compatibility key did not match' }
  if ($manifest.verification -ne 'same-build' -or $manifest.notices -notcontains 'LICENSE-llama.cpp-MIT.txt') { throw 'manifest verification or license notice is missing' }
  $cpu = @($manifest.modules | Where-Object backend -eq 'cpu')
  $expected = @(Get-Content (Join-Path $PSScriptRoot 'windows-cpu-variants.txt'))
  $missing = @($expected | Where-Object { $cpu.path -notcontains $_ })
  if ($missing.Count) { throw "manifest lacks CPU variants: $($missing -join ', ')" }
  $seen = @{}
  foreach ($module in $manifest.modules) {
    if ($module.path -notmatch '^ggml-[A-Za-z0-9_-]+\.dll$' -or $seen.ContainsKey($module.path)) { throw "invalid or duplicate module path: $($module.path)" }
    $seen[$module.path] = $true
    $path = Join-Path (Join-Path $extract 'backends') $module.path
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "package is missing backend $($module.path)" }
    $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -cne $module.sha256) { throw "backend checksum mismatch: $($module.path)" }
  }
  $files = @(Get-ChildItem (Join-Path $extract 'backends') -File -Filter 'ggml-*.dll' | Select-Object -ExpandProperty Name)
  if ($files.Count -ne $seen.Count -or @($files | Where-Object { -not $seen.ContainsKey($_) }).Count -ne 0) { throw 'backend directory and manifest differ' }

  # This command prints its help and exits.
  $app = Start-Process -FilePath (Join-Path $extract 'cayenchat.exe') -ArgumentList 'translate', '--help' -Wait -PassThru
  if ($app.ExitCode -ne 0) { throw "cayenchat.exe did not start (exit code $($app.ExitCode))" }
  # The daemon (D125) imports the core DLLs: it starts only if Windows
  # resolves them beside it. Without arguments it prints its usage.
  $daemon = Start-Process -FilePath (Join-Path $extract 'cayenslated.exe') -Wait -PassThru -NoNewWindow
  if ($daemon.ExitCode -ne 2) { throw "cayenslated.exe did not start (exit code $($daemon.ExitCode))" }
  & (Get-Process -Id $PID).Path -NoProfile -File (Join-Path $PSScriptRoot 'verify-windows-load.ps1') $extract
  if ($LASTEXITCODE -ne 0) { throw 'the bundled DLLs did not load' }
  Write-Host "Validated package layout, $($manifest.modules.Count) module checksums, and DLL loading for key $ExpectedKey"
} finally {
  Remove-Item -LiteralPath $extract -Recurse -Force
}

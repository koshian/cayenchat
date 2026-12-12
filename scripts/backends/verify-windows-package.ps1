param(
  [Parameter(Mandatory = $true)][string]$Archive,
  [Parameter(Mandatory = $true)][string]$ExpectedKey
)
$ErrorActionPreference = 'Stop'
$archivePath = (Resolve-Path $Archive).Path
$extract = Join-Path (Join-Path (Get-Location) 'target/tmp') ('windows-package-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $extract | Out-Null
try {
  Expand-Archive -LiteralPath $archivePath -DestinationPath $extract
  foreach ($name in @('cayenchat.exe', 'llama.dll', 'ggml.dll', 'ggml-base.dll', 'LICENSE-llama.cpp-MIT.txt', 'manifest.json')) {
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
  if ($cpu.Count -eq 0) { throw 'manifest contains no CPU backend' }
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

  # Verify the Windows loader can resolve each bundled DLL from its final
  # location. Core DLLs are beside the executable; backend modules are loaded
  # by full path after their shared ggml dependencies are resident.
  Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NativeLibraryCheck {
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern IntPtr LoadLibraryW(string path);
  [DllImport("kernel32", SetLastError = true)]
  public static extern bool FreeLibrary(IntPtr handle);
}
'@
  $handles = @()
  try {
    foreach ($name in @('ggml-base.dll', 'ggml.dll', 'llama.dll')) {
      $handle = [NativeLibraryCheck]::LoadLibraryW((Join-Path $extract $name))
      if ($handle -eq [IntPtr]::Zero) { throw "Windows could not resolve $name (error $([Runtime.InteropServices.Marshal]::GetLastWin32Error()))" }
      $handles += $handle
    }
    foreach ($module in $manifest.modules) {
      $handle = [NativeLibraryCheck]::LoadLibraryW((Join-Path (Join-Path $extract 'backends') $module.path))
      if ($handle -eq [IntPtr]::Zero) { throw "Windows could not resolve $($module.path) (error $([Runtime.InteropServices.Marshal]::GetLastWin32Error()))" }
      $handles += $handle
    }
  } finally {
    for ($i = $handles.Count - 1; $i -ge 0; $i--) { [void][NativeLibraryCheck]::FreeLibrary($handles[$i]) }
  }
  Write-Host "Validated package layout, $($manifest.modules.Count) module checksums, and DLL loading for key $ExpectedKey"
} finally {
  Remove-Item -LiteralPath $extract -Recurse -Force
}

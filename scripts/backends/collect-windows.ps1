param(
  [Parameter(Mandatory = $true)][string]$OutDir,
  [Parameter(Mandatory = $true)][string]$Key,
  [Parameter(Mandatory = $true)][string]$Destination
)
$ErrorActionPreference = 'Stop'

$out = (Resolve-Path $OutDir).Path
$dest = [System.IO.Path]::GetFullPath($Destination)
$core = @('llama.dll', 'ggml.dll', 'ggml-base.dll')
$coreDir = Join-Path $out 'bin'
$backendDir = Join-Path $out 'backends'
foreach ($name in $core) {
  $source = Join-Path $coreDir $name
  if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "missing $source" }
}
$modules = @(Get-ChildItem -LiteralPath $backendDir -File -Filter 'ggml-*.dll' | Sort-Object Name)
$cpuModules = @($modules | Where-Object { $_.Name -like 'ggml-cpu*.dll' })
if ($cpuModules.Count -eq 0) { throw "no CPU backend DLL in $backendDir" }

if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
New-Item -ItemType Directory -Force -Path $dest | Out-Null
foreach ($name in $core) { Copy-Item -LiteralPath (Join-Path $coreDir $name) -Destination $dest }
$backendsDest = Join-Path $dest 'backends'
New-Item -ItemType Directory -Force -Path $backendsDest | Out-Null
$entries = @()
foreach ($module in $modules) {
  Copy-Item -LiteralPath $module.FullName -Destination $backendsDest
  $stem = [System.IO.Path]::GetFileNameWithoutExtension($module.Name)
  $backend = ($stem -replace '^ggml-', '') -split '-', 2 | Select-Object -First 1
  $hash = (Get-FileHash -LiteralPath (Join-Path $backendsDest $module.Name) -Algorithm SHA256).Hash.ToLowerInvariant()
  $entries += [ordered]@{ backend = $backend; path = $module.Name; sha256 = $hash }
}
Copy-Item licenses/LLAMA-CPP-MIT.txt (Join-Path $backendsDest 'LICENSE-llama.cpp-MIT.txt')
$manifest = [ordered]@{
  schema = 1
  key = $Key
  verification = 'same-build'
  notices = @('LICENSE-llama.cpp-MIT.txt')
  modules = $entries
}
$json = $manifest | ConvertTo-Json -Depth 5 -Compress
[System.IO.File]::WriteAllText((Join-Path $backendsDest 'manifest.json'), $json, [System.Text.UTF8Encoding]::new($false))

# Keep the collected core DLLs and modules independently loadable from the
# final package locations, and reject missing CPU variants before archiving.
if (@(Get-ChildItem $dest -File -Filter '*.dll').Count -ne 3) { throw 'expected exactly three core DLLs' }
if (@(Get-ChildItem $backendsDest -File -Filter 'ggml-cpu*.dll').Count -ne $cpuModules.Count) { throw 'CPU module collection was incomplete' }
Write-Host "Collected $($cpuModules.Count) CPU modules and $($modules.Count) total backend modules from $out"

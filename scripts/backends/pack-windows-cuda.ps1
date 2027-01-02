# Make a local test ZIP from the set just checked by addon-build.sh.
# Never package the SDK directory or a user's installed copy of cuBLAS.
param(
  [Parameter(Mandatory)][string]$AddOn,
  [Parameter(Mandatory)][string]$Cuda,
  [Parameter(Mandatory)][string]$Archive
)
$ErrorActionPreference = 'Stop'
if ((Test-Path -LiteralPath $Archive) -or (Test-Path -LiteralPath "$Archive.sha256")) {
  throw "Choose a new archive path: $Archive"
}
$manifest = Get-Content -Raw -LiteralPath (Join-Path $AddOn 'manifest.json') | ConvertFrom-Json
if ($manifest.package.backend -cne 'cuda' -or $manifest.key -cnotmatch ';target=x86_64-pc-windows-msvc;' -or
    $manifest.modules.Count -ne 1 -or $manifest.modules[0].path -cne 'ggml-cuda.dll') {
  throw 'Expected the checked Windows x64 CUDA add-on'
}
# CUDA 13.5.1, cuBLAS 13.11.0.59. Review the terms before changing these pins.
$runtime = @{
  'cublas64_13.dll'   = '5add17ca3a604bc2ab87dae529bfeee92d03ff02d080356a8a063c8cda59d935'
  'cublasLt64_13.dll' = 'b956f770feb0005a087a7c8f7becf0c2f51496997dc4bbc3080f4a4feee16a03'
}
$notices = @('LICENSE-CCCL.txt', 'LICENSE-CUDA-EULA.txt', 'LICENSE-llama.cpp-MIT.txt')
if (Compare-Object $notices @($manifest.notices) -CaseSensitive) { throw 'Unexpected CUDA notices' }
$source = $manifest.package.source
if ($source -isnot [string] -or $source -cnotmatch '\A[0-9a-f]{40}\z') { throw 'Invalid Cayenslate source commit' }
$stage = Join-Path 'target/tmp' ([guid]::NewGuid().ToString('N'))
try {
  $module = Join-Path $stage 'backends.d/cuda'
  New-Item -ItemType Directory -Path $module -Force | Out-Null
  foreach ($name in $notices + @('manifest.json', 'ggml-cuda.dll')) {
    Copy-Item -LiteralPath (Join-Path $AddOn $name) -Destination $module
  }
  foreach ($name in $runtime.Keys) {
    Copy-Item -LiteralPath (Join-Path $Cuda "bin/x64/$name") -Destination $stage
    if ((Get-FileHash -LiteralPath (Join-Path $stage $name)).Hash -ne $runtime[$name]) { throw "Unexpected $name" }
  }
  if ((Get-FileHash -LiteralPath "$module/LICENSE-CUDA-EULA.txt").Hash -ne
      '47168f0a8dbfbbbfb80faab15d6dcfbb3d0deeed8f9b15b0f8c4635bd778bd6a') { throw 'CUDA terms changed' }
  if ((Get-FileHash -LiteralPath "$module/ggml-cuda.dll").Hash -ne $manifest.modules[0].sha256) {
    throw 'CUDA module checksum mismatch'
  }
  $notice = Get-Content -LiteralPath "$PSScriptRoot/../release/CUDA-NOTICE.txt" -Encoding utf8
  if (-not $notice) { throw 'Missing CUDA notice' }
  $notice + @('', "Cayenslate source — https://github.com/koshian/cayenchat/tree/$source") |
    Set-Content -LiteralPath "$stage/CUDA-NOTICE.txt" -Encoding utf8NoBOM
  Compress-Archive -Path "$stage/*" -DestinationPath $Archive
  $digest = (Get-FileHash -LiteralPath $Archive).Hash.ToLowerInvariant()
  "$digest  $(Split-Path -Leaf $Archive)" | Set-Content -LiteralPath "$Archive.sha256" -Encoding ascii
  Write-Host "Local CUDA ZIP $digest $((Get-Item -LiteralPath $Archive).Length) bytes"
} finally {
  if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}

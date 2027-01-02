# A clean install of both archives, without the build SDK in the search path.
$ErrorActionPreference = 'Stop'
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
function Test-Engine([string]$Expected, [switch]$Cpu) {
  $arguments = @('--check-engine')
  if (-not $Cpu) { $arguments += 'gpu' }
  $result = & ./test-install/cayenslated.exe @arguments 2> engine.log
  $code = $LASTEXITCODE
  $log = "$(Get-Content -Raw engine.log)"
  Write-Host $result $log
  if ($code -or $log -notmatch $Expected) { throw "expected $Expected, exit $code" }
  return ($result -join "@")
}

Expand-Archive regular.zip test-install
$base = Test-Engine '^(?![\s\S]*ggml-hip)'
Expand-Archive candidate/cayenslate-windows-x86_64-rocm.zip test-install
$missing = Test-Engine 'ggml-hip\.dll" was refused: LoadLibraryExW failed'
# Simulate the driver in this directory only. Never install or ship these DLLs.
Copy-Item driver/*.dll test-install
$loaded = Test-Engine 'ggml-hip\.dll" found no device'
if ($base -cne $missing -or $base -cne $loaded) { throw 'unexpected device list' }
Test-Engine '^(?![\s\S]*ggml-hip)' -Cpu

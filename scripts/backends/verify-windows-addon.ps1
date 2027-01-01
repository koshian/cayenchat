# Checks where the CUDA add-on's ggml-cuda.dll finds its DLLs under the app's
# search restriction (crates/translate/src/modules.rs), on a machine with no
# CUDA installed and no NVIDIA driver. Run after addon-build.sh, in an x64
# Visual Studio developer environment (dumpbin). Each case loads in a
# process of its own: the restriction is process-wide and loaded DLLs stay.
#
# ggml-cuda.dll loads the driver's DLLs by name when CUDA is first used, so
# this checks that the imported DLLs resolve, not that a GPU works.
param(
  # The unpacked regular Cayenslate package.
  [string]$Regular,
  # backends.d/cuda of the add-on.
  [string]$AddOn,
  # CUDA_PATH of the build (install-cuda-windows.sh).
  [string]$Cuda,
  # Used by this script for its child processes.
  [string]$Probe
)
$ErrorActionPreference = 'Stop'

if ($Probe) {
  $case = Get-Content -Raw -LiteralPath $Probe | ConvertFrom-Json
  Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class AddOnLoadCheck {
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern IntPtr LoadLibraryW(string path);
  [DllImport("kernel32", SetLastError = true)]
  public static extern bool SetDefaultDllDirectories(uint flags);
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern IntPtr AddDllDirectory(string path);
}
'@
  # LOAD_LIBRARY_SEARCH_DEFAULT_DIRS. PowerShell is the application here, so
  # the package folder is added in place of the application directory.
  if (-not [AddOnLoadCheck]::SetDefaultDllDirectories(0x1000)) { throw 'could not restrict the DLL search path' }
  foreach ($directory in $case.directories) {
    if ([AddOnLoadCheck]::AddDllDirectory($directory) -eq [IntPtr]::Zero) { throw "could not add $directory" }
  }
  foreach ($library in $case.libraries) {
    if ([AddOnLoadCheck]::LoadLibraryW($library) -eq [IntPtr]::Zero) {
      # Read first: any later command can overwrite it.
      $lastError = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
      Write-Host "LoadLibrary $(Split-Path $library -Leaf): error $lastError"
      exit 3
    }
  }
  exit 0
}

$runtime = @('cublas64_13.dll', 'cublasLt64_13.dll')
$sdkBin = Join-Path (Resolve-Path $Cuda).Path 'bin/x64'
$work = Join-Path (Get-Location) ('target/tmp/addon-load-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $work | Out-Null
foreach ($name in $runtime) {
  Write-Host "$name imports:"
  dumpbin -nologo -dependents (Join-Path $sdkBin $name) | Where-Object { $_ -match '^ {4}\S+\.dll\s*$' } | Out-Host
}

# A fresh copy of the package with the add-on where it is installed.
function New-Install([string]$Name) {
  $root = Join-Path $work $Name
  Copy-Item -LiteralPath (Resolve-Path $Regular).Path -Destination $root -Recurse
  New-Item -ItemType Directory -Force -Path (Join-Path $root 'backends.d') | Out-Null
  Copy-Item -LiteralPath (Resolve-Path $AddOn).Path -Destination (Join-Path $root 'backends.d/cuda') -Recurse
  $root
}

function Test-Case([string]$Name, [string]$Root, [bool]$Loads) {
  $file = Join-Path $work "$Name.json"
  @{
    directories = @($Root, (Join-Path $Root 'backends'))
    libraries = @((Join-Path $Root 'ggml-base.dll'), (Join-Path $Root 'backends.d/cuda/ggml-cuda.dll'))
  } | ConvertTo-Json | Set-Content -LiteralPath $file
  & (Get-Process -Id $PID).Path -NoProfile -File $PSCommandPath -Probe $file
  $code = $LASTEXITCODE
  if ($code -ne 0 -and $code -ne 3) { throw "${Name}: the check itself failed (exit code $code)" }
  if (($code -eq 0) -ne $Loads) { throw "${Name}: ggml-cuda.dll $(if ($Loads) { 'did not load' } else { 'loaded' })" }
  Write-Host "${Name}: $(if ($Loads) { 'loads' } else { 'does not load' })"
}

Test-Case 'no-runtime' (New-Install 'none') $false
$savedPath = $env:PATH
$env:PATH = "$sdkBin;$env:PATH"
Test-Case 'runtime-on-PATH' (New-Install 'path') $false
$env:PATH = $savedPath
$root = New-Install 'beside-module'
foreach ($name in $runtime) { Copy-Item -LiteralPath (Join-Path $sdkBin $name) -Destination (Join-Path $root 'backends.d/cuda') }
Test-Case 'runtime-beside-the-module' $root $false
# Check the actual local candidate after extraction. Keep it out of artifacts.
$root = Join-Path $work 'application'
Copy-Item -LiteralPath $Regular -Destination $root -Recurse
$archive = Join-Path $work 'cayenslate-windows-x86_64-cuda.zip'
& "$PSScriptRoot/pack-windows-cuda.ps1" -AddOn $AddOn -Cuda $Cuda -Archive $archive
Expand-Archive -LiteralPath $archive -DestinationPath $root
Test-Case 'runtime-in-the-application-folder' $root $true

# The package's own daemon with the add-on installed: on this machine (no GPU,
# no driver) it starts and names the same devices as without the add-on. It
# refuses the module without cuBLAS, and with cuBLAS loads it and finds no GPU.
function Invoke-Engine([string]$Name, [string]$Root, [string[]]$Arguments) {
  $errors = Join-Path $work "$Name.stderr"
  $listed = (& (Join-Path $Root 'cayenslated.exe') --check-engine @Arguments 2>$errors) -join "`n"
  $code = $LASTEXITCODE
  $log = "$(Get-Content -Raw -LiteralPath $errors)"
  Write-Host "${Name}: --check-engine $Arguments exit $code"
  Write-Host $listed
  Write-Host $log
  @{ code = $code; listed = $listed; log = $log }
}
$plain = Join-Path $work 'plain'
Copy-Item -LiteralPath (Resolve-Path $Regular).Path -Destination $plain -Recurse
$without = Invoke-Engine 'daemon-without-add-on' $plain @('gpu')
if ($without.code -ne 0) { throw 'the regular package does not start its engine here' }
foreach ($case in @(
    @('daemon-no-runtime', 'none', 'was refused: LoadLibraryExW failed'),
    @('daemon-runtime-no-driver', 'application', 'found no device'))) {
  $with = Invoke-Engine $case[0] (Join-Path $work $case[1]) @('gpu')
  if ($with.code -ne 0 -or $with.listed -cne $without.listed) { throw "$($case[0]): not as without the add-on" }
  if ($with.log -notmatch "ggml-cuda\.dll`" $($case[2])") {
    throw "$($case[0]): the log does not say ggml-cuda.dll $($case[2])"
  }
}
$cpu = Invoke-Engine 'daemon-cpu' (Join-Path $work 'none') @()
if ($cpu.code -ne 0 -or $cpu.log -match 'ggml-cuda') { throw 'a CPU engine reads the add-on' }
Remove-Item -LiteralPath $work -Recurse -Force

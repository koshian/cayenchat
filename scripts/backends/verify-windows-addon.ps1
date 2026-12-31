# Checks where the CUDA add-on's ggml-cuda.dll finds its DLLs under the app's
# search restriction (crates/translate/src/modules.rs), on a machine with no
# CUDA installed and no NVIDIA driver. Run after addon-build.sh, in an x64
# Visual Studio developer environment (dumpbin, cl). Each case loads in a
# process of its own: the restriction is process-wide and loaded DLLs stay.
#
# The driver's nvcuda.dll is stood in for by a stub built from the names
# ggml-cuda.dll imports: this checks that the DLLs resolve, not that a GPU
# works.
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
      Write-Host "LoadLibrary $(Split-Path $library -Leaf): error $([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
      exit 3
    }
  }
  exit 0
}

$runtime = @('cudart64_13.dll', 'cublas64_13.dll', 'cublasLt64_13.dll')
$sdkBin = Join-Path (Resolve-Path $Cuda).Path 'bin/x64'
$work = Join-Path (Get-Location) ('target/tmp/addon-load-' + [guid]::NewGuid().ToString('N'))
$driver = Join-Path $work 'driver'
New-Item -ItemType Directory -Force -Path $driver | Out-Null
$module = Join-Path (Resolve-Path $AddOn).Path 'ggml-cuda.dll'

# The stand-in for the driver.
$imports = @()
$inDriver = $false
foreach ($line in (dumpbin -nologo -imports $module)) {
  if ($line -match '^ {4}(\S+\.dll)\s*$') { $inDriver = $Matches[1] -ieq 'nvcuda.dll'; continue }
  if ($inDriver -and $line -match '^\s+[0-9A-F]+ (cu\w+)\s*$') { $imports += $Matches[1] }
}
if ($imports.Count) {
  $source = Join-Path $driver 'nvcuda.c'
  $imports | ForEach-Object { "__declspec(dllexport) int $_(void) { return 1; }" } | Set-Content $source
  Push-Location $driver
  cl -nologo -LD nvcuda.c -Fe:nvcuda.dll | Out-Host
  if ($LASTEXITCODE -ne 0) { throw 'the driver stub did not build' }
  Pop-Location
}
Write-Host "nvcuda.dll stub: $($imports.Count) functions"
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
    directories = @($Root, (Join-Path $Root 'backends'), $driver)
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
$root = New-Install 'application'
foreach ($name in $runtime) { Copy-Item -LiteralPath (Join-Path $sdkBin $name) -Destination $root }
Test-Case 'runtime-in-the-application-folder' $root $true
Remove-Item -LiteralPath $work -Recurse -Force

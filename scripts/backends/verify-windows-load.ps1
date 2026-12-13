# Loads the DLLs of an unpacked package the way the app does, in a process of
# its own (the search restriction is process-wide and the DLLs stay loaded
# until it exits). Run by verify-windows-package.ps1.
param([Parameter(Mandatory = $true)][string]$Directory)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NativeLibraryCheck {
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern IntPtr LoadLibraryW(string path);
  [DllImport("kernel32", SetLastError = true)]
  public static extern bool SetDefaultDllDirectories(uint flags);
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern IntPtr AddDllDirectory(string path);
  [DllImport("ggml.dll", CallingConvention = CallingConvention.Cdecl)]
  public static extern IntPtr ggml_backend_load([MarshalAs(UnmanagedType.LPStr)] string path);
}
'@

function Open-Library([string]$Path) {
  if ([NativeLibraryCheck]::LoadLibraryW($Path) -eq [IntPtr]::Zero) {
    throw "Windows could not resolve $Path (error $([Runtime.InteropServices.Marshal]::GetLastWin32Error()))"
  }
}

$backends = Join-Path $Directory 'backends'
# LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, as crates/translate/src/modules.rs sets it.
if (-not [NativeLibraryCheck]::SetDefaultDllDirectories(0x1000) -or
    [NativeLibraryCheck]::AddDllDirectory($backends) -eq [IntPtr]::Zero) {
  throw 'could not restrict the DLL search path'
}
foreach ($name in @('ggml-base.dll', 'ggml.dll', 'llama.dll')) { Open-Library (Join-Path $Directory $name) }
$manifest = Get-Content -Raw -LiteralPath (Join-Path $backends 'manifest.json') | ConvertFrom-Json
foreach ($module in $manifest.modules) { Open-Library (Join-Path $backends $module.path) }
# The app's registration: opened by full path above, then handed to ggml by
# its bare name. The x64 variant runs on every x86_64 processor.
if ([NativeLibraryCheck]::ggml_backend_load('ggml-cpu-x64.dll') -eq [IntPtr]::Zero) {
  throw 'ggml could not register ggml-cpu-x64.dll'
}

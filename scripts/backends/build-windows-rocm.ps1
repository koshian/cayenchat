# Build the separate HIP module only. The regular package keeps its MSVC DLLs.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
New-Item -ItemType Directory wheels | Out-Null
foreach ($line in Get-Content "$PSScriptRoot/rocm-windows-packages.txt") {
  $hash, $name, $url = $line.Split(' ', [StringSplitOptions]::RemoveEmptyEntries)
  curl.exe --proto '=https' -fsSL --retry 3 -e https://www.amd.com/ $url -o "wheels/$name"
  if ((Get-FileHash "wheels/$name").Hash -ne $hash) { throw "unexpected $name" }
}
# Only for the private smoke test. No driver files in the add-on.
$src = 'Packages/Drivers/Display/WT6A_INF/amdocl'
7z e -odriver wheels/driver.exe "$src/amdhip64_7.dll" "$src/amd_comgr_3.dll" "$src/rocm_kpack.dll"
Remove-Item -LiteralPath wheels/driver.exe

python -m venv C:\hip-build
& C:\hip-build\Scripts\Activate.ps1
$packages = Get-ChildItem wheels/rocm_sdk_*.whl -Exclude '*device*' | ForEach-Object FullName
python -m pip install --no-deps wheels/rocm-10.0.0.tar.gz @packages
rocm-sdk init
$env:HIP_PATH = (rocm-sdk path --root).Trim()
$env:CMAKE_PREFIX_PATH = (rocm-sdk path --cmake).Trim()
$env:HIP_DEVICE_LIB_PATH = "$env:HIP_PATH\lib\llvm\amdgcn\bitcode"
$env:HIP_PLATFORM = "amd"
$env:LLVM_PATH = "$env:HIP_PATH\lib\llvm"
$env:PATH = "$(rocm-sdk path --bin);$env:PATH"
$clang = "$env:LLVM_PATH/bin/clang"
$version = (& "${clang}++.exe" --version)[0]
Write-Host $version
if ($version -notmatch '^AMD clang version 23\.0\.0git .*8f497e0992fb7513f7f78a6f6b6f1056c375e961') {
  throw 'unverified HIP compiler'
}
cmake -S llama -B C:/b -G "Ninja Multi-Config" -DCMAKE_PREFIX_PATH="$env:HIP_PATH" `
  -DGGML_BACKEND_DL=ON -DGGML_NATIVE=OFF -DGGML_CPU=OFF -DGGML_HIP=ON `
  -DCMAKE_C_COMPILER="${clang}.exe" -DCMAKE_CXX_COMPILER="${clang}++.exe" `
  -DCMAKE_C_FLAGS="-Wno-error=incompatible-pointer-types" -DCMAKE_HIP_COMPILER="${clang}.exe" `
  -DHIP_PATH="$env:HIP_PATH" -DAMDGPU_TARGETS=gfx1100 -DLLAMA_BUILD_COMMON=OFF `
  -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_SERVER=OFF
try { cmake --build C:/b --config Release --parallel 3 --target ggml-hip *> hip.log }
finally { Get-Content hip.log -Tail 20 }

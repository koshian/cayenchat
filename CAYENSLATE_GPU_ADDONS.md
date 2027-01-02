## GPU add-on packages for Cayenslate

An add-on puts one vendor GPU module beside the regular Cayenslate. The regular package already translates on the CPU and through Vulkan; install an add-on only if you need the vendor's own module. Nothing is downloaded or updated automatically.

### What there is

| Add-on | OS / CPU | GPUs | You install | Run on real hardware |
|---|---|---|---|---|
| `cayenslate-rocm` (AMD ROCm/HIP) | Linux x86_64 (`.deb`) | gfx908, gfx90a, gfx942, gfx950, gfx1030, gfx1100, gfx1101, gfx1200, gfx1201 (the GPUs ROCm 7.2.4 officially supports; no integrated GPU such as the Radeon 780M) | ROCm 7.2 runtime and the amdgpu driver | **No** (built and its dependencies checked only) |
| `cayenslate-cuda` (NVIDIA CUDA) | Linux x86_64 (`.deb`) | GeForce RTX 20 / GTX 16 and newer, T4, A100, H100 and the like (not GTX 10, V100 or older) | NVIDIA driver 580.65.06 or newer and the CUDA 13 runtime | **No** (built and its dependencies checked only) |

The regular Windows x64 package supports Vulkan. The beta offers [AMD ROCm](#testing-rocm-on-windows-x64) and [NVIDIA CUDA](#testing-cuda-on-windows-x64) add-ons. There are no Windows ARM64 or macOS add-ons.

The following instructions cover Linux. Use `rocm` for AMD and `cuda` for NVIDIA in place of `<backend>`.

### The vendor's runtime

Neither the runtime nor the driver is in the package.

- **ROCm**: install the amdgpu driver and ROCm by AMD's [ROCm 7.2.4 instructions](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/), then, as their [post-installation steps](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html) say, add `/opt/rocm/lib` to `/etc/ld.so.conf.d/` and run `sudo ldconfig`. Your user must be in the `render` and `video` groups (log in again after adding it).
- **CUDA**: install the driver and CUDA by NVIDIA's [CUDA 13.0 installation guide](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-installation-guide-linux/index.html). The libraries needed are `libcudart.so.13`, `libcublas.so.13` and `libcublasLt.so.13`.

### Choosing and checking the file

Use **Assets on the same page** for the [release or RC](https://github.com/koshian/cayenchat/releases?q=cayenslate-v) or [rolling beta](https://github.com/koshian/cayenchat/releases/tag/cayenslate-beta).

1. Install the base package ending in `-linux-x86_64.deb` first.
2. Download the file ending in `-linux-x86_64-cuda.deb` or `-linux-x86_64-rocm.deb` and its matching `.deb.sha256`. If either is missing, use the base package with CPU or Vulkan.
3. The example below uses the CUDA beta. For a release or RC, use the actual filename including the version.

```sh
sha256sum -c cayenslate-linux-x86_64-cuda.deb.sha256
```

Checksums detect damage. Download only from this repository's Releases. For standalone test packages (`cayenslate-addon-*`), check the target and `match` command on that page and use its filename and `sha256sum --ignore-missing -c SHA256SUMS`.

### Install

```sh
sudo apt install ./cayenslate-linux-x86_64-cuda.deb
```

It puts read-only files owned by root (the module, `manifest.json`, licence notices) under `/usr/lib/cayenslate/backends.d/` (`hip/` for ROCm, `cuda/` for CUDA) and changes no file of the regular package. A copy placed anywhere else is not loaded.

Then stop the running translation daemon (the next translation starts it again), and quit Cayenslate's window.

```sh
pkill -x cayenslated
```

### Check

```sh
/usr/lib/cayenslate/cayenslated --check-engine gpu
```

A line starting with `ROCm:` (`CUDA:` for CUDA) means the module was loaded and found a GPU. Without one, read the reason printed with it (another build, a missing runtime library, no device). The line does not mean translation works, so translate a short text too: set the device to GPU in Cayenslate's settings, download a model there, and run

```sh
echo 'こんにちは、お元気ですか？' | cayenslate --from ja --to en
```

After a translation in the window, the device row of the settings shows whether the GPU or the CPU really ran. A GPU that fails falls back to the CPU, so a translation alone does not show the GPU was used.

### Updates and compatibility

For each versioned release or RC, update the add-on from the same page. The beta reuses add-ons with the same compatibility key. If the add-on's SHA-256 is unchanged, you can keep it installed. Cayenslate ignores incompatible add-ons and continues to offer CPU and Vulkan.

After updating the regular package or the add-on, stop the daemon, which still holds the old module, and then [check](#check) again.

```sh
pkill -x cayenslated
```

### Remove and recover

```sh
sudo apt remove cayenslate-<backend>
pkill -x cayenslated
```

Only the add-on goes; the regular package stays. This also undoes an add-on after which translation stopped working; if that does not help, set the device to CPU. Removing `cayenslate` itself removes its add-ons too.

### Testing ROCm on Windows x64

Use a gfx1100 GPU such as the Radeon RX 7900 XTX. The RDNA driver in [Adrenalin 26.12.1](https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html) provides HIP 7 and KPack. No HIP SDK or manual DLL copying is required. Translation on real GPUs is unverified.

Select `rocm` in the shared steps below. Check for `test\.kpack\blas_lib_gfx1100.kpack` after extraction and look for `ROCm:` with your GPU name. License texts are in `backends.d\hip\`.

### Testing CUDA on Windows x64

Read the [terms for NVIDIA components](scripts/release/CUDA-NOTICE.txt) before testing. The extracted `CUDA-NOTICE.txt` lists the license files and links to the source for this build.

Use a PC that runs the regular package, a supported NVIDIA GPU (SM 75, 80, 86, 89, 90, 120a, PTX 90) and a compatible driver (R620 or newer recommended). The add-on includes cuBLAS. No CUDA Toolkit installation or PATH changes are needed. Translation on real GPUs is unverified.

### Shared Windows x64 steps

Download all three files from the same [beta release](https://github.com/koshian/cayenchat/releases/tag/cayenslate-beta). The add-on builds after the regular ZIP is published. If either extra file is missing, use the regular package with CPU or Vulkan. Keep files from different builds separate. Developers can also [build a local ZIP](spec/windows-gpu-addons.md) (Japanese).

- Regular package `cayenslate-windows-x86_64.zip`
- One add-on, either `cayenslate-windows-x86_64-rocm.zip` or `cayenslate-windows-x86_64-cuda.zip`
- Its matching checksum file (the same name followed by `.sha256`)

1. Close CayenChat and Cayenslate. If Task Manager still shows `cayenslated.exe`, check its location and stop it once translation finishes.
2. Extract the exact regular ZIP used for the build into an empty `test` directory. Check for `test\cayenslated.exe`. Keep your existing installation intact.
3. Place the add-on ZIP and its checksum beside the `test` directory. Run the following in PowerShell from that parent directory. The checksum detects corruption.

```powershell
$backend = "rocm"  # For NVIDIA, use "cuda"
$zip = ".\cayenslate-windows-x86_64-$backend.zip"
$hash = ((Get-Content -Raw "$zip.sha256") -split '\s+')[0]
if ($hash -notmatch '^[a-f0-9]{64}$' -or (Get-FileHash $zip).Hash -ne $hash) { throw 'SHA-256 mismatch' }
Expand-Archive -LiteralPath $zip -DestinationPath .\test
.\test\cayenslated.exe --check-engine gpu
```

Look for `ROCm:` or `CUDA:` and the GPU name. Start `test\cayenslate-gui.exe`, select a downloaded local model and GPU, and translate a short sentence. Enumeration alone cannot verify translation. A translation may use Vulkan or fall back to CPU. [Check which backend ran](spec/windows-gpu-addons.md#実機確認と配布判断).

If loading fails, check the regular version. For AMD, check the driver version and `.kpack`. For NVIDIA, check both cuBLAS DLLs beside `cayenslated.exe`.

**Launch your original copy of Cayenslate once after testing.** Both directories share settings and the daemon location used by CayenChat. Restore any settings you changed, close the programs as above and remove only the test directory. Starting the original Cayenslate restores the daemon location. Use an empty directory for each update.

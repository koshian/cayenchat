## GPU add-on packages for Cayenslate

An add-on puts one vendor GPU module beside the regular Cayenslate. The regular package already translates on the CPU and through Vulkan; install an add-on only if you need the vendor's own module. Nothing is downloaded or updated automatically.

### What there is

| Add-on | OS / CPU | GPUs | You install | Run on real hardware |
|---|---|---|---|---|
| `cayenslate-rocm` (AMD ROCm/HIP) | Linux x86_64 (`.deb`) | gfx908, gfx90a, gfx942, gfx950, gfx1030, gfx1100, gfx1101, gfx1200, gfx1201 (the GPUs ROCm 7.2.4 officially supports; no integrated GPU such as the Radeon 780M) | ROCm 7.2 runtime and the amdgpu driver | **No** (built and its dependencies checked only) |
| `cayenslate-cuda` (NVIDIA CUDA) | Linux x86_64 (`.deb`) | GeForce RTX 20 / GTX 16 and newer, T4, A100, H100 and the like (not GTX 10, V100 or older) | NVIDIA driver 580.65.06 or newer and the CUDA 13 runtime | **No** (built and its dependencies checked only) |

No add-on is published for Windows or macOS. The table at the top of each release is what that release really holds. Below, `<backend>` is `rocm` for `cayenslate-rocm` and `cuda` for `cayenslate-cuda`.

### The vendor's runtime

Neither the runtime nor the driver is in the package.

- **ROCm**: install the amdgpu driver and ROCm by AMD's [ROCm 7.2.4 instructions](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/), then, as their [post-installation steps](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html) say, add `/opt/rocm/lib` to `/etc/ld.so.conf.d/` and run `sudo ldconfig`. Your user must be in the `render` and `video` groups (log in again after adding it).
- **CUDA**: install the driver and CUDA by NVIDIA's [CUDA 13.0 installation guide](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-installation-guide-linux/index.html). The libraries needed are `libcudart.so.13`, `libcublas.so.13` and `libcublasLt.so.13`.

### Choosing and checking the file

The releases are [listed here](https://github.com/koshian/cayenchat/releases?q=cayenslate-addon), named `cayenslate-addon-<backend>-<regular release>-<number>`.

1. Take the one whose "For" row is your Cayenslate, and check that the command at the top of the release (it needs `jq`) prints `match`. If it does not, the add-on would not be loaded.
2. Download its `cayenslate-<backend>_<version>_amd64.deb` and `SHA256SUMS`, and check them in that directory:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

`SHA256SUMS` only detects a damaged file; it says nothing about who made it. Download from this repository's Releases only.

### Install

```sh
sudo apt install ./cayenslate-<backend>_<version>_amd64.deb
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

An add-on is loaded only by the exact build it was made for. After an update of `cayenslate`, one that no longer matches is ignored and the regular CPU and Vulkan translate. Run the `match` command again and install the matching release with `sudo apt install ./<new file>`; if there is none yet, leave the old one or remove it.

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

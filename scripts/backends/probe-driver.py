"""Read-only Windows driver experiment. No driver installation or artifact upload."""
import ctypes as c
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import zipfile

base = Path("base").resolve()
deps = base / "backends"
driver = Path("driver").resolve()
runtime = ("rocm_kpack.dll", "amdhip64_7.dll", "amd_comgr_3.dll")
blas = ("hipblas.dll", "rocblas.dll", "rocsolver.dll", "libhipblaslt.dll", "origami.dll")
module = Path("C:/b/bin/Release/ggml-hip.dll")
archive = ".kpack/blas_lib_gfx1100.kpack"
system = Path(os.environ["SystemRoot"]) / "System32"
assert not any((system / n).exists() for n in runtime)
assert not any(k.startswith("ROCM_KPACK_") for k in os.environ)


def engine(*args):
    proc = subprocess.run([base / "cayenslated.exe", "--check-engine", *args],
                          timeout=60, capture_output=True, text=True, errors="replace")
    print(args, proc.returncode, proc.stdout, proc.stderr)
    proc.check_returncode()
    return proc.stdout, proc.stderr


def isolate():
    os.environ["PATH"] = str(system)
    for name in list(os.environ):
        if name.startswith(("HIP_", "ROCM_", "LLVM_")):
            del os.environ[name]


if len(sys.argv) > 1:
    isolate()
    # ZIP includes no driver, and no SDK runtime. DLLs stay outside the archive.
    package = Path("target/tmp/hip.zip")
    package.parent.mkdir(exist_ok=True, parents=True)
    paths = [deps / n for n in blas] + [base / archive]
    for tree in (base / "backends.d/hip", deps / "rocblas", deps / "hipblaslt"):
        paths.extend(p for p in tree.rglob("*") if p.is_file())
    with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED) as z:
        for p in paths:
            z.write(p, p.relative_to(base))
        assert {Path(s).name for s in z.namelist() if s.endswith(".dll")} == set(blas) | {module.name}
    print("test ZIP", len(paths), package.stat().st_size)
    base = Path("restored").resolve()
    with zipfile.ZipFile("beta.zip") as z:
        z.extractall(base)
    listed, log = engine("gpu")
    with zipfile.ZipFile(package) as z:
        z.extractall(base)
    missing, log = engine("gpu")
    assert missing == listed and 'ggml-hip.dll" was refused: LoadLibraryExW failed' in log
    # Private stand-in for OS-provided files for this subprocess test only.
    # Do not touch System32, do not change DLL search policy.
    for n in runtime:
        shutil.copyfile(driver / n, base / n)
    loaded, log = engine("gpu")
    assert loaded == listed and 'ggml-hip.dll" found no device' in log
    assert "ggml-hip" not in engine()[1]
    for n in runtime:
        (base / n).unlink()
    assert "was refused" in engine("gpu")[1]
    sys.exit(0)

sdk = Path(os.environ["HIP_PATH"])
files = {p.name.lower(): p for p in sdk.rglob("*.dll")}
for n in blas:
    shutil.copyfile(files[n], deps / n)
for p in [module] + [deps / n for n in blas] + [driver / n for n in runtime]:
    subprocess.run(["dumpbin", "-nologo", "-dependents", p], check=True)

data = Path("wheels/_rocm_sdk_libraries")
(base / ".kpack").mkdir()
shutil.copyfile(data / archive, base / archive)
for family in ("rocblas", "hipblaslt"):
    shutil.copytree(data / "bin" / family / "library", deps / family / "library")
isolate()
kernel = c.WinDLL("kernel32", use_last_error=True)
assert kernel.SetDefaultDllDirectories(0x1000)
dirs = [os.add_dll_directory(str(d)) for d in (base, deps, driver)]
gg = c.CDLL(str(base / "ggml-base.dll"), winmode=0x1000)
front = c.CDLL(str(base / "ggml.dll"), winmode=0x1000)
dll = c.CDLL(str(module), winmode=0x1000)
kernel.GetModuleHandleW.restype = c.c_void_p
for name in runtime + blas:
    handle = kernel.GetModuleHandleW(name)
    if not handle and name == "amd_comgr_3.dll":
        print(name, "not loaded")
        continue
    assert handle, name
    buf = c.create_unicode_buffer(1024)
    assert kernel.GetModuleFileNameW(c.c_void_p(handle), buf, len(buf))
    print("resolved", buf.value)
    assert Path(buf.value) == (driver if name in runtime else deps) / name
dll.ggml_backend_init.restype = c.c_void_p
reg = dll.ggml_backend_init()
assert reg and c.c_int.from_address(reg).value == 3
front.ggml_backend_load.argtypes = [c.c_char_p]
front.ggml_backend_load.restype = c.c_void_p
gg.ggml_backend_reg_name.argtypes = [c.c_void_p]
gg.ggml_backend_reg_name.restype = c.c_char_p
registered = front.ggml_backend_load(str(module).encode())
assert registered and gg.ggml_backend_reg_name(registered) == b"ROCm"
print("beta ggml_backend_load registered ROCm API 3")
kpack = driver / "rocm_kpack.dll"
lib = c.CDLL(str(kpack), winmode=0x1000)
ptr, size, text = c.c_void_p, c.c_size_t, c.c_char_p
lib.kpack_cache_create.argtypes = [c.POINTER(ptr)]
lib.kpack_cache_destroy.argtypes = [ptr]
lib.kpack_cache_destroy.restype = None
lib.kpack_free_code_object.argtypes = [ptr]
lib.kpack_free_code_object.restype = None
lib.kpack_load_code_object.argtypes = [
    ptr, ptr, text, c.c_uint32, c.POINTER(text), size, c.POINTER(ptr), c.POINTER(size)
]


def metadata(path):
    image = path.read_bytes()
    pe = struct.unpack_from("<I", image, 60)[0]
    assert image[pe:pe+4] == b"PE\x00\x00"
    count, optional = struct.unpack_from("<H12xH", image, pe + 6)
    for i in range(count):
        section = pe + 24 + optional + i * 40
        if image[section:section+8] == b".kpackrf":
            length, _, raw, offset = struct.unpack_from("<4I", image, section + 8)
            assert 0 < length <= raw <= len(image) - offset
            return image[offset:offset+length]
    raise ValueError(path)


def lookup(path):
    meta = c.create_string_buffer(metadata(path))
    cache, obj, length = ptr(), ptr(), size()
    arch = (text * 1)(b"gfx1100")
    assert lib.kpack_cache_create(c.byref(cache)) == 0
    try:
        status = lib.kpack_load_code_object(
            cache, meta, os.fsencode(path), 0, arch, 1, c.byref(obj), c.byref(length)
        )
        print(path, "status", status, "bytes", length.value, flush=True)
        if status == 0:
            assert length.value >= 4 and c.string_at(obj, 4) == b"\x7fELF"
        return status
    finally:
        lib.kpack_free_code_object(obj)
        lib.kpack_cache_destroy(cache)


for name in ("rocblas.dll", "rocsolver.dll", "libhipblaslt.dll"):
    assert lookup(deps / name) == 0

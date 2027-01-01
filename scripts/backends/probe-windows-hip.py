"""Isolated registry probe. No installation, packaging or manifest overrides."""
import ctypes as C
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zipfile

base = Path("base").resolve()
module = base / "backends.d/hip/ggml-hip.dll"
if len(sys.argv) > 1:
    # Use the installed base DLL, never the one built by the HIP compiler.
    assert C.windll.kernel32.SetDefaultDllDirectories(0x1000)
    dirs = [os.add_dll_directory(str(d)) for d in (base, base / "backends")]
    gg = C.CDLL(str(base / "ggml-base.dll"), winmode=0x1000)
    dll = C.CDLL(str(module), winmode=0x1000)
    print("LoadLibrary OK", flush=True)
    dll.ggml_backend_init.restype = C.c_void_p
    reg = dll.ggml_backend_init()
    if not reg:
        sys.exit("no registry")
    version = C.c_int.from_address(reg).value
    print("API", version, flush=True)
    assert version == 3
    gg.ggml_backend_reg_name.argtypes = [C.c_void_p]
    gg.ggml_backend_reg_name.restype = C.c_char_p
    gg.ggml_backend_reg_dev_count.argtypes = [C.c_void_p]
    gg.ggml_backend_reg_dev_count.restype = C.c_size_t
    print("registry", gg.ggml_backend_reg_name(reg), "devices", gg.ggml_backend_reg_dev_count(reg))
    if sys.argv[1] == "restored":
        front = C.CDLL(str(base / "ggml.dll"), winmode=0x1000)
        front.ggml_backend_load.argtypes = [C.c_char_p]
        front.ggml_backend_load.restype = C.c_void_p
        registered = front.ggml_backend_load(module.name.encode())
        assert registered and gg.ggml_backend_reg_name(registered) == b"ROCm"
        print("beta ggml_backend_load registered ROCm", flush=True)
    sys.exit(0)

module.parent.mkdir(parents=True)
shutil.copyfile("C:/b/bin/Release/ggml-hip.dll", module)
root = Path(os.environ["HIP_PATH"])
libs = {p.name.lower(): p for p in root.rglob("*.dll")}
def check(stage):
    r = subprocess.run([sys.executable, __file__, stage], timeout=90)
    print(stage, "exit", r.returncode, flush=True)
    if stage in ("recursive imports", "restored"):
        r.check_returncode()

check("module only")
def copy(name):
    if (base / name).exists() or name not in libs:
        return
    shutil.copyfile(libs[name], base / name)
    pending.append(base / name)

pending = [module]
for name in ("amdhip64_7.dll", "rocm_kpack.dll", "amd_comgr.dll"):
    copy(name)
check("upstream 3 DLLs")
for path in pending:
    output = subprocess.check_output(["dumpbin", "-nologo", "-dependents", str(path)]).decode(errors="replace")
    names = re.findall(r"(?im)^    (\S+\.dll)\s*$", output)
    print(path.name, "imports", names, flush=True)
    for name in names:
        copy(name.lower())
print("minimal candidate", [(p.name, p.stat().st_size) for p in pending], flush=True)
check("recursive imports")

core = {"amdhip64_7.dll", "rocm_kpack.dll", "amd_comgr.dll"}
blas = {"hipblas.dll", "rocblas.dll", "rocsolver.dll", "libhipblaslt.dll", "origami.dll"}
assert {p.name for p in pending} == core | blas | {"ggml-hip.dll"}
data = Path("wheels/_rocm_sdk_libraries")
archive = ".kpack/blas_lib_gfx1100.kpack"
bundle = Path("target/tmp/hip.zip")
bundle.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(bundle, "w", zipfile.ZIP_DEFLATED) as z:
    for p in pending:
        target = Path("backends") / p.name if p.name in blas else p.relative_to(base)
        z.write(p, target)
        p.unlink()
    z.write(data / archive, archive)
    for family in ("rocblas", "hipblaslt"):
        for f in (data / "bin" / family / "library").rglob("*"):
            if f.is_file():
                z.write(f, Path("backends") / f.relative_to(data / "bin"))
    print("combined", len(z.filelist), sum(f.file_size for f in z.filelist))
    assert len(z.filelist) == 258
print("compressed", bundle.stat().st_size, flush=True)
with zipfile.ZipFile(bundle) as z:
    z.extractall(base)
check("restored")

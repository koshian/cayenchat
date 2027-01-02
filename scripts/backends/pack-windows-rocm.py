"""Windows x64 gfx1100 beta. The publisher never extracts paths from the candidate."""
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tarfile
import zipfile

HIP = "backends.d/hip/"
DLL = HIP + "ggml-hip.dll"
MANIFEST = HIP + "manifest.json"
NOTICE = HIP + "LICENSE-ROCm.txt"
# SHA-256 of sorted path and digest pairs for all fixed files (see spec).
FIXED = "05f52f808a723c5555a6a26d739255c29f4897b5bf4bf06d08ee0b6d6754f351"
WHEELS = Path("wheels")
LLVM = "8f497e0992fb7513f7f78a6f6b6f1056c375e961"


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def wheel(name):
    return zipfile.ZipFile(WHEELS / f"rocm_sdk_{name}-10.0.0-py3-none-win_amd64.whl")


def notices():
    # Read only the original, complete license files. Never extract the SDK tar.
    wanted = set("half hipblas hipblas-common hipblaslt hipcub origami rocblas "
                 "rocprim rocsolver rocsparse rocthrust".split())
    texts = {}
    with wheel("devel") as z, z.open("rocm_sdk_devel/_devel.tar") as f, \
            tarfile.open(fileobj=f, mode="r|") as tar:
        for item in tar:
            m = re.fullmatch(r"_rocm_sdk_devel/share/doc/([^/]+)/LICENSE(?:\..*)?", item.name)
            if item.isfile() and m and m[1] in wanted:
                texts[m[1]] = tar.extractfile(item).read()
    require(set(texts) == wanted, "missing ROCm license")
    for name in ("hip", "tensile", "llvm", "device-libs"):
        texts[name] = (WHEELS / (name + ".txt")).read_bytes()
    return b"".join(b"\n=== " + name.encode() + b" ===\n\n" + data + b"\n"
                    for name, data in sorted(texts.items()))


def dependencies():
    root = "_rocm_sdk_libraries/"
    with wheel("libraries") as libs:
        for name in ("hipblas", "rocblas", "rocsolver", "libhipblaslt", "origami"):
            yield f"backends/{name}.dll", libs.read(root + f"bin/{name}.dll")
    with wheel("device_gfx1100") as device:
        pack = ".kpack/blas_lib_gfx1100.kpack"
        yield pack, device.read(root + pack)
        for name in device.namelist():
            path = name.removeprefix(root + "bin/")
            if path.startswith(("rocblas/library/", "hipblaslt/library/gfx1100/")):
                yield "backends/" + path, device.read(name)


def package(base):
    # MSVC identifies the regular build, clang the separate HIP module.
    # Only the runner image date can vary. Check the exact ZIP again at publish.
    with zipfile.ZipFile(base) as z:
        key = json.loads(z.read("backends/manifest.json"))["key"]
    expected = (
        r"schema=1;llama_cpp_rs=8540b18eca093ea9b938ec36b07afffb1857b9e3;"
        r"llama_cpp=1579b02545274244eb159d204218d8dfab37baf0;target=x86_64-pc-windows-msvc;"
        r"image=win25-vs2026-[0-9.]+;cxx=14\.52\.37025;profile=release;"
        r"build=binding-dynamic-backends;ggml_flags=GGML_AVX2_OFF,GGML_AVX_OFF,"
        r"GGML_BMI2_OFF,GGML_F16C_OFF,GGML_FMA_OFF,GGML_SSE42_OFF,;vulkan=1\.4\.370\.0"
    )
    require(re.fullmatch(expected, key), f"unverified regular build: {key}")
    return key, dict(backend="hip", sdk="10.0.0", compiler="AMD clang 23", llvm=LLVM,
                     gpu_arch="gfx1100", driver="26.12.1", source=os.environ["ATTACH_SHA"],
                     build=os.environ["BUILD_URL"], base_sha256=hashlib.sha256(base.read_bytes()).hexdigest())


def write_zip(path, files):
    fixed = hashlib.sha256()
    with zipfile.ZipFile(path, "x") as out:
        for name, data in sorted(files.items()):
            # check-addon.sh compares the original notice byte for byte.
            # Normalize line endings only for the cross-platform fingerprint.
            out.writestr(zipfile.ZipInfo(name), data, compress_type=zipfile.ZIP_DEFLATED)
            if name not in (DLL, MANIFEST):
                if name == HIP + "LICENSE-llama.cpp-MIT.txt":
                    data = data.replace(b"\r\n", b"\n")
                fixed.update(name.encode() + b"\0" + hashlib.sha256(data).digest())
    require(fixed.hexdigest() == FIXED, "unexpected ROCm dependencies or notices: " + fixed.hexdigest())


def main(action, base, archive, candidate=Path("candidate")):
    key, info = package(base)
    if action == "prepare":
        Path("LICENSE-ROCm.txt").write_bytes(notices())
        print(json.dumps(info))
    elif action == "pack":
        files = dict(dependencies())
        files.update((p.as_posix(), p.read_bytes()) for p in Path(HIP).iterdir())
        write_zip(archive, files)
    elif action == "verify":
        # Reconstruct a fresh ZIP. Paths, data and notices are pinned except
        # the module and its manifest, also checked with check-addon.sh.
        with zipfile.ZipFile(candidate / archive) as z:
            require(len(z.filelist) == 258 and sum(i.file_size for i in z.filelist) < 400_000_000,
                    "unexpected ROCm archive size")
            files = {i.filename: z.read(i) for i in z.filelist}
            require(len(files) == len(z.filelist), "duplicate entries")
        manifest = json.loads(files[MANIFEST])
        require(manifest == dict(schema=1, key=key, package=info, verification="build-only",
                                 notices=["LICENSE-llama.cpp-MIT.txt", "LICENSE-ROCm.txt"],
                                 modules=[dict(backend="hip", path="ggml-hip.dll",
                                               sha256=hashlib.sha256(files[DLL]).hexdigest())]),
                "ROCm manifest does not match this beta")
        write_zip(archive, files)
        Path(HIP).mkdir(parents=True)
        for name in (DLL, MANIFEST, NOTICE, HIP + "LICENSE-llama.cpp-MIT.txt"):
            Path(name).write_bytes(files[name])
    else:
        raise SystemExit("expected prepare, pack or verify")


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), *map(Path, sys.argv[4:]))

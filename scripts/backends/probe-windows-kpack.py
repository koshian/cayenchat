"""Check Windows KPACK lookup with real BLAS metadata and no GPU execution."""
import ctypes as c
import hashlib
import os
from pathlib import Path
import shutil
import struct

root = Path("target/tmp/install").resolve()
deps = root / "backends"
deps.mkdir(parents=True)
sdk = Path("wheels/_rocm_sdk_libraries")
archive = ".kpack/blas_lib_gfx1100.kpack"
(root / ".kpack").mkdir()
shutil.copyfile(sdk / archive, root / archive)
kpack = root / "rocm_kpack.dll"
shutil.copyfile("wheels/_rocm_sdk_core/bin/rocm_kpack.dll", kpack)
assert hashlib.sha256(kpack.read_bytes()).hexdigest() == "97b59ca4e7b5edfcda72d66c5b6643f557168b3c60091cf5c6fe9bb226597bf1"
assert not any(key.startswith("ROCM_KPACK_") for key in os.environ)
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
    shutil.copyfile(sdk / "bin" / name, root / name)
    flat = lookup(root / name)
    (root / name).rename(deps / name)
    nested = lookup(deps / name)
    assert flat != 0 and nested == 0

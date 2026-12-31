// SPDX-License-Identifier: MPL-2.0
//! Registers the verified backend modules with ggml (dynamic backends,
//! #1467). The checks are in `backends.rs`; this is the part that calls into
//! the native libraries, so it holds no policy beyond the order.

use std::ffi::{CStr, CString};
use std::mem::ManuallyDrop;
use std::os::raw::c_int;
use std::path::Path;
use std::sync::OnceLock;

use crate::Error;
use crate::backends::{self, Directories, Loader, Module};

/// Registers the CPU module before llama.cpp is initialised. When no backend
/// is registered yet, `llama_backend_init` would load whatever modules it finds
/// in its embedded build path, the executable's directory and the current
/// directory; so this loads a file of the trusted directory that matches its
/// manifest. Without a key, a manifest and a CPU module that works, nothing is
/// loaded and the engine does not start.
pub(crate) fn load_cpu() -> Result<(), Error> {
    // SAFETY: plain query of ggml's registry.
    if unsafe { llama_cpp_sys_2::ggml_backend_reg_count() } > 0 {
        return Ok(());
    }
    let (directories, modules) = verified()?;
    // Before any module is opened: without the restriction a module's
    // dependent DLLs may come from the current directory, so stop here.
    #[cfg(windows)]
    restrict_dll_search(&directories.trusted).map_err(unavailable)?;
    #[cfg(not(windows))]
    let _ = directories;
    backends::register_cpu(&modules, &mut Ggml).map_err(unavailable)
}

/// Registers the GPU modules, once, when a GPU is first asked for: loading one
/// initialises its driver, which may crash, so a process that only translates
/// on the CPU never does. Call after [`load_cpu`] succeeded. The files are
/// checked again, now that they are about to be loaded.
///
/// The modules of the add-on packages (#2110) join the bundled ones here, so a
/// CPU translation never reads them.
pub(crate) fn load_gpus() -> Result<(), Error> {
    static GPUS: OnceLock<Result<(), Error>> = OnceLock::new();
    GPUS.get_or_init(|| {
        let (directories, mut modules) = verified()?;
        if let (Some(root), Some(key)) = (directories.addons, backends::expected_key()) {
            modules.extend(backends::verify_addons(&root, key, &modules));
        }
        backends::register_gpus(&modules, &mut Ggml);
        Ok(())
    })
    .clone()
}

fn unavailable(why: String) -> Error {
    Error::Engine(format!("no backend modules: {why}"))
}

/// The directories and the trusted one's modules that match the manifest.
fn verified() -> Result<(Directories, Vec<Module>), Error> {
    let key =
        backends::expected_key().ok_or_else(|| unavailable("this build has no key".into()))?;
    let directories = backends::directories().map_err(unavailable)?;
    let modules = backends::verify(&directories.trusted, key).map_err(unavailable)?;
    Ok((directories, modules))
}

struct Ggml;

impl Loader for Ggml {
    type Registry = llama_cpp_sys_2::ggml_backend_reg_t;

    fn score(&mut self, module: &Module) -> Option<i32> {
        let library = open(&module.path).ok()?;
        // SAFETY: the module matched its checksum; the symbol has this signature.
        unsafe {
            let score: libloading::Symbol<unsafe extern "C" fn() -> c_int> =
                library.get(b"ggml_backend_score\0").ok()?;
            Some(score())
        }
    }

    fn init(&mut self, module: &Module) -> Result<Self::Registry, String> {
        // Never closed, as ggml never closes the backends it holds at exit:
        // what the initialiser started may still run.
        let library = ManuallyDrop::new(open(&module.path)?);
        // SAFETY: the symbol has this signature.
        let registry = unsafe {
            let init = library
                .get::<unsafe extern "C" fn() -> llama_cpp_sys_2::ggml_backend_reg_t>(
                    b"ggml_backend_init\0",
                )
                .map_err(|error| error.to_string())?;
            init()
        };
        if registry.is_null() {
            return Err("it found no usable driver or device".into());
        }
        Ok(registry)
    }

    fn is_compatible(&mut self, registry: &Self::Registry) -> bool {
        // A registry starts with its `int api_version` in every version. The
        // one to match is the CPU's, which `ggml_backend_load` accepted
        // (`load_cpu` ran first); the bindings lack the constant.
        // SAFETY: registry 0 exists then, and neither pointer is null.
        unsafe {
            let accepted = llama_cpp_sys_2::ggml_backend_reg_get(0);
            *registry.cast::<c_int>() == *accepted.cast::<c_int>()
        }
    }

    fn name(&mut self, registry: &Self::Registry) -> Vec<u8> {
        // SAFETY: a compatible registry, whose name is NUL-terminated.
        unsafe { CStr::from_ptr(llama_cpp_sys_2::ggml_backend_reg_name(*registry)) }
            .to_bytes()
            .to_vec()
    }

    fn register(&mut self, module: &Module) -> bool {
        #[cfg(windows)]
        let (_preloaded, target) = match preload(&module.path) {
            Ok(preloaded) => preloaded,
            Err(why) => {
                log::warn!(
                    "backend module {:?} could not be opened: {why}",
                    module.path
                );
                return false;
            }
        };
        #[cfg(not(windows))]
        let target = module.path.as_path();
        let Some(path) = c_path(target) else {
            log::warn!("backend module {:?} has no usable path", module.path);
            return false;
        };
        // SAFETY: `path` is NUL-terminated and names a file whose SHA-256
        // matched (on Windows, the copy of it opened just above).
        let registered = unsafe { llama_cpp_sys_2::ggml_backend_load(path.as_ptr()) };
        if registered.is_null() {
            let why = load_failure(&module.path);
            log::warn!("backend module {:?} was refused: {why}", module.path);
            return false;
        }
        // A driver or a GPU may be missing though the module loads.
        // SAFETY: a registry that `ggml_backend_load` just returned.
        if unsafe { llama_cpp_sys_2::ggml_backend_reg_dev_count(registered) } == 0 {
            log::warn!("backend module {:?} found no device", module.path);
        }
        true
    }

    fn has_cpu_device(&mut self) -> bool {
        // SAFETY: plain query of ggml's registry.
        !unsafe {
            llama_cpp_sys_2::ggml_backend_dev_by_type(llama_cpp_sys_2::GGML_BACKEND_DEVICE_TYPE_CPU)
        }
        .is_null()
    }
}

/// Opens a verified module as ggml does, with every symbol bound now: a missing
/// one fails here instead of aborting at the call.
fn open(path: &Path) -> Result<libloading::Library, String> {
    // SAFETY: the module matched its checksum; `ggml_backend_load` would run
    // the same initialisers.
    #[cfg(unix)]
    let library = unsafe {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        Library::open(Some(path), RTLD_NOW | RTLD_LOCAL).map(libloading::Library::from)
    };
    // SAFETY: as above.
    #[cfg(not(unix))]
    let library = unsafe { libloading::Library::new(path) };
    library.map_err(|error| error.to_string())
}

/// Why `ggml_backend_load` refused a module, as far as can be told: ggml only
/// logs it, to the log that is off. A missing dependent library shows when the
/// file is opened again.
fn load_failure(path: &Path) -> String {
    // SAFETY: the module matched its checksum; `ggml_backend_load` just ran
    // the same initialisers.
    match unsafe { libloading::Library::new(path) } {
        Err(error) => error.to_string(),
        Ok(_) => "the library opens, but ggml did not accept it \
                  (no usable driver or device, or an incompatible backend)"
            .into(),
    }
}

/// `ggml_backend_load` takes a `const char *` that Windows reads in the ANSI
/// code page, which cannot spell every folder (a Japanese user name on an
/// English system, say). So the module is opened here by its full wide path,
/// and ggml is given the bare file name: Windows answers a name without a path
/// with the module of that name already in the process. The library returned
/// keeps it open until ggml holds its own reference.
#[cfg(windows)]
fn preload(path: &Path) -> Result<(libloading::Library, &Path), String> {
    let name = Path::new(path.file_name().ok_or("no file name")?);
    // SAFETY: the module matched its checksum; `ggml_backend_load` would run
    // the same initialisers.
    let library = unsafe { libloading::Library::new(path) }.map_err(|error| error.to_string())?;
    Ok((library, name))
}

/// The path as `ggml_backend_load` takes it: its bytes on Unix. On Windows
/// only pure ASCII is passed (any code page reads it the same), which the
/// module's file name is (`preload`). `None` also when it holds a NUL.
fn c_path(path: &Path) -> Option<CString> {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = path.to_str().filter(|p| p.is_ascii())?.as_bytes().to_vec();
    CString::new(bytes).ok()
}

/// `LoadLibraryW` of the pinned loader looks for a module's dependent DLLs in
/// the current directory too. Limit the process to its application directory,
/// System32 and the trusted module directory. This is process-wide and lasts
/// until exit (Windows has no way to scope it to one load): it is the cost of
/// the dynamic build, and it applies to the DLLs the app loads later too.
#[cfg(windows)]
fn restrict_dll_search(directory: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        AddDllDirectory, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories,
    };
    let wide: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a NUL-terminated wide string that outlives both calls.
    unsafe {
        if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) == 0 {
            return Err("could not restrict the DLL search path".into());
        }
        if AddDllDirectory(wide.as_ptr()).is_null() {
            return Err("could not add the backend directory to the DLL search path".into());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_is_not_utf8_is_passed_by_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/b\xFFd/lib.so"));
        assert_eq!(c_path(path).unwrap().as_bytes(), b"/b\xFFd/lib.so");
        assert!(c_path(Path::new("/a\0b")).is_none());
    }
}

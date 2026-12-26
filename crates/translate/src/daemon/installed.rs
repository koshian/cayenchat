// SPDX-License-Identifier: MPL-2.0
//! The daemon this program can use, found the same way by CayenChat and
//! Cayenslate: both reach the same one, so a model is downloaded and loaded
//! once.
//!
//! It is looked for beside this program, then where Cayenslate last noted its
//! own ([`record`]), then where the system's packages put Cayenslate. Nothing
//! found is kept for good: Cayenslate can be installed, moved or removed while
//! this program runs.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Client;

/// The daemon's client and the directory of the models it reads.
pub type Daemon = (Arc<Client>, PathBuf);

/// How long [`available`] answers from its last look, so that a view that
/// asks each time it is drawn does not look at files each time.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// The longest record read; longer than any path a system takes.
const MAX_RECORD_BYTES: u64 = 64 * 1024;

/// The file name of the daemon.
fn name() -> String {
    format!("cayenslated{}", std::env::consts::EXE_SUFFIX)
}

/// The daemon's executable as it is now.
fn locate() -> Option<PathBuf> {
    // A test build never uses the installed Cayenslate, whose daemon would
    // open the user's own credential store.
    let standard = (!cayenchat_storage::TEST_BUILD)
        .then(standard_program)
        .flatten();
    find(
        std::env::current_exe().ok(),
        cayenchat_storage::translation_daemon_record_path().ok(),
        standard,
    )
}

fn find(
    executable: Option<PathBuf>,
    record: Option<PathBuf>,
    standard: Option<PathBuf>,
) -> Option<PathBuf> {
    executable
        .and_then(program_beside)
        .or_else(|| record.as_deref().and_then(recorded))
        .or_else(|| standard.filter(|program| program.is_file()))
}

/// Where the system's Cayenslate package keeps the daemon.
fn standard_program() -> Option<PathBuf> {
    let directory = if cfg!(target_os = "linux") {
        "/usr/lib/cayenslate"
    } else if cfg!(target_os = "macos") {
        "/Applications/Cayenslate.app/Contents/MacOS"
    } else if cfg!(target_os = "freebsd") {
        "/usr/local/lib/cayenslate"
    } else {
        return None;
    };
    Some(Path::new(directory).join(name()))
}

/// The daemon beside `executable`, wherever a link to it is (the `cayenslate`
/// of macOS).
fn program_beside(executable: PathBuf) -> Option<PathBuf> {
    // Not on Windows, where it would make a `\\?\` path.
    #[cfg(unix)]
    let executable = executable.canonicalize().unwrap_or(executable);
    let program = executable.parent()?.join(name());
    program.is_file().then_some(program)
}

/// The daemon the record at `record` names: only an absolute path of an
/// existing file with the daemon's name.
fn recorded(record: &Path) -> Option<PathBuf> {
    // Not opened unless it is a file: opening a pipe would wait.
    if !fs::metadata(record).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(record)
        .ok()?
        .take(MAX_RECORD_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    let program = PathBuf::from(text);
    (program.is_absolute()
        && program.file_name().is_some_and(|file| *file == *name())
        && program.is_file())
    .then_some(program)
}

/// Notes the daemon beside this program for the other products. Cayenslate
/// calls it when it starts; without a daemon beside it nothing changes.
pub fn record() {
    let Some(program) = std::env::current_exe().ok().and_then(program_beside) else {
        return;
    };
    let written = cayenchat_storage::translation_daemon_record_path()
        .and_then(|record| write_record(&record, &program));
    if let Err(error) = written {
        log::warn!("translation daemon: {error}");
    }
}

fn write_record(record: &Path, program: &Path) -> Result<(), String> {
    let text = program
        .to_str()
        .ok_or("the daemon's path is not Unicode and was not noted")?;
    if recorded(record).as_deref() == Some(program) {
        return Ok(());
    }
    cayenchat_storage::write_private_file(record, text.as_bytes())
}

/// Whether this program can translate: it finds a daemon. Starts nothing.
pub fn available() -> bool {
    static LOOKED: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut looked = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
    match *looked {
        Some((at, found)) if at.elapsed() < LOOK_AGAIN => found,
        _ => {
            let found = locate().is_some();
            *looked = Some((Instant::now(), found));
            found
        }
    }
}

/// This user's daemon; `None` without its executable or the directories it
/// needs. Starts nothing: the client does that on its first use, with the
/// executable found then.
pub fn daemon() -> Option<Daemon> {
    static DAEMON: OnceLock<Option<Daemon>> = OnceLock::new();
    if !available() {
        return None;
    }
    DAEMON
        .get_or_init(|| {
            client_of(
                locate,
                cayenchat_storage::translation_daemon_path,
                cayenchat_storage::translation_model_directory,
            )
        })
        .clone()
}

fn client_of(
    program: fn() -> Option<PathBuf>,
    endpoint: impl FnOnce() -> Result<PathBuf, String>,
    models: impl FnOnce() -> Result<PathBuf, String>,
) -> Option<Daemon> {
    let endpoint = endpoint()
        .inspect_err(|error| log::warn!("translation daemon: {error}"))
        .ok()?;
    let models = models().ok()?;
    let client = Client::locating(endpoint, program, &models);
    Some((Arc::new(client), models))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory with a daemon in it.
    fn installation(root: &Path, directory: &str) -> PathBuf {
        let directory = root.join(directory);
        fs::create_dir_all(&directory).unwrap();
        let program = directory.join(name());
        fs::write(&program, "").unwrap();
        program
    }

    #[test]
    fn the_daemon_is_the_file_beside_the_executable() {
        let directory = tempfile::tempdir().unwrap();
        // A path that cannot be resolved is used as it is.
        let executable = directory.path().join("missing");
        assert_eq!(program_beside(executable.clone()), None);
        // Not a directory of that name.
        let program = directory.path().join(name());
        fs::create_dir(&program).unwrap();
        assert_eq!(program_beside(executable.clone()), None);
        fs::remove_dir(&program).unwrap();
        fs::write(&program, "").unwrap();
        let found = program_beside(executable).unwrap();
        assert_eq!(found.file_name(), program.file_name());
        assert!(found.is_file());
        assert_eq!(program_beside(PathBuf::new()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_the_executable_is_followed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let (bundle, links) = (root.join("bundle"), root.join("bin"));
        fs::create_dir(&bundle).unwrap();
        fs::create_dir(&links).unwrap();
        fs::write(bundle.join("cayenslate"), "").unwrap();
        fs::write(bundle.join(name()), "").unwrap();
        let link = links.join("cayenslate");
        std::os::unix::fs::symlink(bundle.join("cayenslate"), &link).unwrap();
        assert_eq!(program_beside(link), Some(bundle.join(name())));
    }

    #[test]
    fn the_daemon_is_looked_for_beside_then_recorded_then_standard() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let beside = installation(&root, "beside");
        let noted = installation(&root, "noted");
        let standard = installation(&root, "standard");
        let record = root.join("record");
        write_record(&record, &noted).unwrap();
        let executable = beside.with_file_name("cayenchat");
        let look = || {
            find(
                Some(executable.clone()),
                Some(record.clone()),
                Some(standard.clone()),
            )
        };
        assert_eq!(look(), Some(beside.clone()));
        fs::remove_file(&beside).unwrap();
        assert_eq!(look(), Some(noted.clone()));
        // Cayenslate moved or removed: the old record is passed over.
        fs::remove_file(&noted).unwrap();
        assert_eq!(look(), Some(standard.clone()));
        fs::remove_file(&standard).unwrap();
        assert_eq!(look(), None);
    }

    #[test]
    fn a_record_names_only_an_existing_daemon_by_its_absolute_path() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let program = installation(&root, "install");
        let record = root.join("shared").join("record");
        assert_eq!(recorded(&record), None);
        write_record(&record, &program).unwrap();
        assert_eq!(recorded(&record), Some(program.clone()));
        let other = program.with_file_name("other");
        fs::write(&other, "").unwrap();
        let folder = root.join("folder").join(name());
        fs::create_dir_all(&folder).unwrap();
        let relative = Path::new("install").join(name());
        for wrong in [other, folder, relative, root.join(name()), PathBuf::new()] {
            fs::write(&record, wrong.to_str().unwrap()).unwrap();
            assert_eq!(recorded(&record), None, "{wrong:?}");
        }
        fs::write(&record, vec![b'a'; MAX_RECORD_BYTES as usize + 1]).unwrap();
        assert_eq!(recorded(&record), None);
        fs::write(&record, [0xff, 0xfe]).unwrap();
        assert_eq!(recorded(&record), None);
        // Cayenslate's next start puts it right.
        write_record(&record, &program).unwrap();
        assert_eq!(recorded(&record), Some(program));
        assert_eq!(recorded(&root), None);
    }

    #[test]
    fn the_client_is_given_the_directories() {
        let directory = tempfile::tempdir().unwrap();
        let [endpoint, models] = ["endpoint", "models"].map(|name| directory.path().join(name));
        let (client, directory_of_models) =
            client_of(|| None, || Ok(endpoint.clone()), || Ok(models.clone())).unwrap();
        assert_eq!(client.endpoint, endpoint);
        assert_eq!(client.models, models);
        assert_eq!(directory_of_models, models);
    }

    #[test]
    fn a_directory_that_cannot_be_found_leaves_no_daemon() {
        let found = || Ok(PathBuf::from("found"));
        let lost = || Err("lost".to_owned());
        assert!(client_of(|| None, lost, found).is_none());
        assert!(client_of(|| None, found, lost).is_none());
    }
}

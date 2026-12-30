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
    search().ok()
}

/// The daemon, or what each place had instead, one line each.
fn search() -> Result<PathBuf, Vec<String>> {
    // A test build never uses the installed Cayenslate, whose daemon would
    // open the user's own credential store.
    let standard = (!cayenchat_storage::TEST_BUILD)
        .then(standard_program)
        .flatten();
    find(
        std::env::current_exe(),
        cayenchat_storage::translation_daemon_record_path(),
        standard,
    )
}

fn find(
    executable: std::io::Result<PathBuf>,
    record: Result<PathBuf, String>,
    standard: Option<PathBuf>,
) -> Result<PathBuf, Vec<String>> {
    let beside = match executable {
        Ok(executable) => program_beside(executable),
        Err(error) => Err(error.to_string()),
    };
    let beside = match beside {
        Ok(program) => return Ok(program),
        Err(why) => why,
    };
    let noted = match record.and_then(|record| recorded(&record)) {
        Ok(program) => return Ok(program),
        Err(why) => why,
    };
    let usual = match standard {
        Some(program) => match a_file(&program) {
            Ok(()) => return Ok(program),
            Err(why) => why,
        },
        None => "not looked in".to_owned(),
    };
    Err(vec![
        format!("beside this program: {beside}"),
        format!("Cayenslate's note: {noted}"),
        format!("usual place: {usual}"),
    ])
}

/// Whether there is a file at `path`, or why not. Says no path.
fn a_file(path: &Path) -> Result<(), String> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => Err("not a file".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Whether macOS runs or ran this from a temporary copy of a downloaded app,
/// which is gone once that app quits.
fn translocated(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str() == "AppTranslocation")
}

/// The text a person reports when no daemon is found: what each place had,
/// and how this program was started as far as it matters. It names no path.
/// `None` in a release build where Cayenslate never noted a daemon, which is
/// only that it is not installed.
fn report(places: &[String]) -> Option<String> {
    let test = cayenchat_storage::TEST_BUILD;
    let record = cayenchat_storage::translation_daemon_record_path();
    let noted = record.as_deref().is_ok_and(|record| {
        !matches!(fs::metadata(record), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    });
    if !test && !noted {
        return None;
    }
    let mut lines = vec!["cayenslated not found".to_owned()];
    lines.extend_from_slice(places);
    if std::env::current_exe().is_ok_and(|program| translocated(&program)) {
        lines.push("this program: a translocated copy".to_owned());
    }
    if test {
        // Both products have to be given the same directory, or neither.
        let given =
            std::env::var_os("CAYENCHAT_TEST_DIR").is_some_and(|directory| !directory.is_empty());
        lines.push(format!(
            "test build, CAYENCHAT_TEST_DIR: {}",
            if given { "set" } else { "not set" }
        ));
        if given {
            let other = cayenchat_storage::default_translation_daemon_record_path()
                .and_then(|record| recorded(&record));
            lines.push(format!(
                "note made without CAYENCHAT_TEST_DIR: {}",
                other.map_or_else(|why| why, |_| "found".to_owned())
            ));
        }
    }
    Some(lines.join("\n"))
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
fn program_beside(executable: PathBuf) -> Result<PathBuf, String> {
    // Not on Windows, where it would make a `\\?\` path.
    #[cfg(unix)]
    let executable = executable.canonicalize().unwrap_or(executable);
    let program = executable
        .parent()
        .ok_or("this program's directory is unknown")?
        .join(name());
    a_file(&program).map(|()| program)
}

/// The daemon the record at `record` names: only an absolute path of an
/// existing file with the daemon's name. Or why there is none, naming no path.
fn recorded(record: &Path) -> Result<PathBuf, String> {
    let failed = |error: std::io::Error| error.to_string();
    // Not opened unless it is a file: opening a pipe would wait.
    a_file(record)?;
    let mut text = String::new();
    fs::File::open(record)
        .map_err(failed)?
        .take(MAX_RECORD_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(failed)?;
    if text.len() as u64 > MAX_RECORD_BYTES {
        return Err("too long".to_owned());
    }
    let program = PathBuf::from(text);
    if !program.is_absolute() || program.file_name().is_none_or(|file| *file != *name()) {
        return Err("does not name a daemon".to_owned());
    }
    match a_file(&program) {
        Ok(()) => Ok(program),
        Err(why) => {
            let copy = if translocated(&program) {
                ", in a translocated copy"
            } else {
                ""
            };
            Err(format!("names a daemon that cannot be used: {why}{copy}"))
        }
    }
}

/// Notes the daemon beside this program for the other products. Cayenslate
/// calls it when it starts. The error says why they will not find it, and
/// names no path.
pub fn record() -> Result<(), String> {
    let noted = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(program_beside)
        .map_err(|why| format!("cayenslated beside this program: {why}"))
        .and_then(|program| {
            let record = cayenchat_storage::translation_daemon_record_path()?;
            write_record(&record, &program)
        });
    if let Err(error) = &noted {
        log::warn!("translation daemon: {error}");
    }
    noted
}

fn write_record(record: &Path, program: &Path) -> Result<(), String> {
    let text = program
        .to_str()
        .ok_or("the daemon's path is not Unicode and was not noted")?;
    if recorded(record).is_ok_and(|noted| noted == program) {
        return Ok(());
    }
    cayenchat_storage::write_private_file(record, text.as_bytes())
        .map_err(|error| error.replace(&record.display().to_string(), "the note"))
}

/// Calls `read` with the last look for the daemon, `Err` with the report when
/// none was found.
fn look<T>(read: impl FnOnce(&Result<(), Option<String>>) -> T) -> T {
    type Look = (Instant, Result<(), Option<String>>);
    static LOOKED: Mutex<Option<Look>> = Mutex::new(None);
    let mut looked = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if looked
        .as_ref()
        .is_none_or(|(at, _)| at.elapsed() >= LOOK_AGAIN)
    {
        let found = search().map(drop).map_err(|places| report(&places));
        *looked = Some((Instant::now(), found));
    }
    let (_, found) = looked.as_ref().expect("looked above");
    read(found)
}

/// Whether this program can translate: it finds a daemon. Starts nothing.
pub fn available() -> bool {
    look(Result::is_ok)
}

/// Why [`available`] says no, to show and report; see [`report`].
pub fn missing_report() -> Option<String> {
    look(|found| found.as_ref().err().cloned().flatten())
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
        assert!(program_beside(executable.clone()).is_err());
        // Not a directory of that name.
        let program = directory.path().join(name());
        fs::create_dir(&program).unwrap();
        assert_eq!(program_beside(executable.clone()), Err("not a file".into()));
        fs::remove_dir(&program).unwrap();
        fs::write(&program, "").unwrap();
        let found = program_beside(executable).unwrap();
        assert_eq!(found.file_name(), program.file_name());
        assert!(found.is_file());
        assert!(program_beside(PathBuf::new()).is_err());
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
        assert_eq!(program_beside(link), Ok(bundle.join(name())));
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
                Ok(executable.clone()),
                Ok(record.clone()),
                Some(standard.clone()),
            )
        };
        assert_eq!(look(), Ok(beside.clone()));
        fs::remove_file(&beside).unwrap();
        assert_eq!(look(), Ok(noted.clone()));
        // Cayenslate moved or removed: the old record is passed over.
        fs::remove_file(&noted).unwrap();
        assert_eq!(look(), Ok(standard.clone()));
        fs::remove_file(&standard).unwrap();
        // Each place says what it had, without a path.
        let places = look().unwrap_err();
        let [beside, note, usual] = &places[..] else {
            panic!("{places:?}");
        };
        assert!(beside.starts_with("beside this program: "), "{beside}");
        assert!(
            note.starts_with("Cayenslate's note: names a daemon that cannot be used: "),
            "{note}"
        );
        assert!(usual.starts_with("usual place: "), "{usual}");
        let root = root.to_str().unwrap();
        assert!(places.iter().all(|line| !line.contains(root)), "{places:?}");
    }

    #[test]
    fn a_note_in_a_translocated_copy_is_said_to_be_one() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("AppTranslocation/x")
            .join(name());
        let record = directory.path().join("record");
        fs::write(&record, program.to_str().unwrap()).unwrap();
        let why = recorded(&record).unwrap_err();
        assert!(why.ends_with(", in a translocated copy"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn a_note_that_cannot_be_written_is_said_without_its_path() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let program = installation(&root, "install");
        // The record's directory is a file.
        let record = program.join("record");
        let error = write_record(&record, &program).unwrap_err();
        assert!(error.contains("the note"), "{error}");
        assert!(!error.contains(root.to_str().unwrap()), "{error}");
    }

    #[test]
    fn a_record_names_only_an_existing_daemon_by_its_absolute_path() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let program = installation(&root, "install");
        let record = root.join("shared").join("record");
        assert!(recorded(&record).is_err());
        write_record(&record, &program).unwrap();
        assert_eq!(recorded(&record), Ok(program.clone()));
        let other = program.with_file_name("other");
        fs::write(&other, "").unwrap();
        let folder = root.join("folder").join(name());
        fs::create_dir_all(&folder).unwrap();
        let relative = Path::new("install").join(name());
        for wrong in [other, folder, relative, root.join(name()), PathBuf::new()] {
            fs::write(&record, wrong.to_str().unwrap()).unwrap();
            assert!(recorded(&record).is_err(), "{wrong:?}");
        }
        fs::write(&record, vec![b'a'; MAX_RECORD_BYTES as usize + 1]).unwrap();
        assert_eq!(recorded(&record), Err("too long".into()));
        fs::write(&record, [0xff, 0xfe]).unwrap();
        assert!(recorded(&record).is_err());
        // Cayenslate's next start puts it right.
        write_record(&record, &program).unwrap();
        assert_eq!(recorded(&record), Ok(program));
        assert_eq!(recorded(&root), Err("not a file".into()));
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

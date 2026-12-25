// SPDX-License-Identifier: MPL-2.0
//! This install's daemon, found the same way by CayenChat and Cayenslate:
//! both reach the same one, so a model is downloaded and loaded once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::Client;

/// The daemon's client and the directory of the models it reads.
pub type Daemon = (Arc<Client>, PathBuf);

/// The daemon's executable, looked for once.
fn program() -> Option<&'static Path> {
    static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
    PROGRAM
        .get_or_init(|| program_beside(std::env::current_exe().ok()?))
        .as_deref()
}

/// The daemon beside `executable`, wherever a link to it is (the `cayenslate`
/// of macOS).
fn program_beside(executable: PathBuf) -> Option<PathBuf> {
    // Not on Windows, where it would make a `\\?\` path.
    #[cfg(unix)]
    let executable = executable.canonicalize().unwrap_or(executable);
    let program = executable
        .parent()?
        .join(format!("cayenslated{}", std::env::consts::EXE_SUFFIX));
    program.is_file().then_some(program)
}

/// Whether this install can translate with a local model: it has the daemon.
/// Starts nothing.
pub fn available() -> bool {
    program().is_some()
}

/// This user's daemon; `None` without its executable or the directories it
/// needs. Starts nothing: the client does that on its first use.
pub fn daemon() -> Option<Daemon> {
    static DAEMON: OnceLock<Option<Daemon>> = OnceLock::new();
    DAEMON
        .get_or_init(|| {
            client_of(
                program()?,
                cayenchat_storage::translation_daemon_path,
                cayenchat_storage::translation_model_directory,
            )
        })
        .clone()
}

fn client_of(
    program: &Path,
    endpoint: impl FnOnce() -> Result<PathBuf, String>,
    models: impl FnOnce() -> Result<PathBuf, String>,
) -> Option<Daemon> {
    let endpoint = endpoint()
        .inspect_err(|error| log::warn!("translation daemon: {error}"))
        .ok()?;
    let models = models().ok()?;
    let client = Client::new(endpoint, program, &models);
    Some((Arc::new(client), models))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn name() -> String {
        format!("cayenslated{}", std::env::consts::EXE_SUFFIX)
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
    fn the_client_is_given_the_program_and_the_directories() {
        let directory = tempfile::tempdir().unwrap();
        let [program, endpoint, models] =
            ["program", "endpoint", "models"].map(|name| directory.path().join(name));
        let (client, directory_of_models) =
            client_of(&program, || Ok(endpoint.clone()), || Ok(models.clone())).unwrap();
        assert_eq!(client.program, program);
        assert_eq!(client.endpoint, endpoint);
        assert_eq!(client.models, models);
        assert_eq!(directory_of_models, models);
    }

    #[test]
    fn a_directory_that_cannot_be_found_leaves_no_daemon() {
        let found = || Ok(PathBuf::from("found"));
        let lost = || Err("lost".to_owned());
        assert!(client_of(Path::new("program"), lost, found).is_none());
        assert!(client_of(Path::new("program"), found, lost).is_none());
    }
}

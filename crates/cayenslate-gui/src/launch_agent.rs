// SPDX-License-Identifier: GPL-3.0-only
//! The background copy helper's login registration on macOS (#1695): a launch
//! agent in `~/Library/LaunchAgents` naming this executable, which launchd
//! starts at the next login. `SMAppService` would not register an agent from
//! our ad hoc signed bundle ("Operation not permitted"); the system still lists
//! this one under Login Items, and says when the user turned it off there.

use std::io;
use std::path::Path;

/// The agent's plist: `executable copy-helper --resident`.
fn contents(bundle: &str, executable: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let (bundle, executable) = (escape(bundle), escape(executable));
    let resident = crate::background::RESIDENT_ARG;
    // `AbandonProcessGroup`: a window the helper opened stays when it ends.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{bundle}.copy-helper</string>
  <key>ProgramArguments</key>
  <array>
    <string>{executable}</string>
    <string>copy-helper</string>
    <string>{resident}</string>
  </array>
  <key>AssociatedBundleIdentifiers</key>
  <string>{bundle}</string>
  <key>RunAtLoad</key>
  <true/>
  <key>AbandonProcessGroup</key>
  <true/>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
</dict>
</plist>
"#
    )
}

/// Writes the agent to `path`, leaving one that already says the same alone.
fn write(path: &Path, bundle: &str, executable: &Path) -> Result<(), String> {
    let executable = executable
        .to_str()
        .ok_or("the path of Cayenslate is not text")?;
    // macOS runs a downloaded app that was never moved from a copy which is
    // gone by the next login.
    if executable.contains("/AppTranslocation/") {
        return Err("move Cayenslate to the Applications folder and open it from there".into());
    }
    let contents = contents(bundle, executable);
    if std::fs::read_to_string(path).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    let new = path.with_extension("tmp");
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&new, contents))
        .and_then(|()| std::fs::rename(&new, path))
        .map_err(|error| error.to_string())
}

fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

#[cfg(target_os = "macos")]
pub use system::{register, status, unregister};

#[cfg(target_os = "macos")]
mod system {
    use std::path::PathBuf;

    use cayenchat_ui_common::login_item::{Status, service};
    use objc2::rc::autoreleasepool;
    use objc2_foundation::NSBundle;

    /// A test package is another bundle, so its agent is another registration.
    fn bundle() -> String {
        autoreleasepool(|_| {
            NSBundle::mainBundle().bundleIdentifier().map_or_else(
                || "com.cayenchat.cayenslate".to_owned(),
                |id| id.to_string(),
            )
        })
    }

    fn path() -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        Ok(PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(format!("{}.copy-helper.plist", bundle())))
    }

    pub fn status() -> Result<Status, String> {
        let path = path()?;
        Ok(if !path.exists() {
            Status::Disabled
        } else if service::agent_turned_off(&path) {
            Status::DisabledByUser
        } else {
            Status::Enabled
        })
    }

    pub fn register() -> Result<(), String> {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        // Checked each time, so an app that was moved is found.
        super::write(&path()?, &bundle(), &executable)
    }

    pub fn unregister() -> Result<(), String> {
        super::remove(&path()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_is_written_and_removed() {
        let home = std::env::temp_dir().join(format!("cayenslate-agent-{}", std::process::id()));
        let path = home.join("Library/LaunchAgents/test.plist");
        let executable = Path::new("/Apps/A & B.app/Contents/MacOS/cayenslate-gui");
        write(&path, "com.example.test", executable).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("<string>com.example.test.copy-helper</string>"));
        assert!(
            text.contains("<string>/Apps/A &amp; B.app/Contents/MacOS/cayenslate-gui</string>")
        );
        assert!(text.contains("<string>--resident</string>"));
        #[cfg(target_os = "macos")]
        {
            let lint = std::process::Command::new("plutil")
                .arg("-lint")
                .arg(&path)
                .status()
                .unwrap();
            assert!(lint.success());
            // Nothing turned this one off.
            assert!(!cayenchat_ui_common::login_item::service::agent_turned_off(
                &path
            ));
        }
        let moved = Path::new("/private/var/x/AppTranslocation/1/d/a.app/cayenslate-gui");
        assert!(write(&path, "com.example.test", moved).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        remove(&path).unwrap();
        remove(&path).unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}

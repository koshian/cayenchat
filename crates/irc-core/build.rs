// SPDX-License-Identifier: MPL-2.0
use std::process::Command;

/// Hands the commit and CI build number being built to `build_info`, which
/// both the About window and the detailed CTCP VERSION reply read.
///
/// `CAYENCHAT_COMMIT` in the environment wins over the repository (builds
/// from a source archive have none). The build number is
/// `CAYENCHAT_BUILD_NUMBER`, else `GITHUB_RUN_NUMBER`. What cannot be read is
/// left unset.
fn main() {
    for name in [
        "CAYENCHAT_COMMIT",
        "CAYENCHAT_BUILD_NUMBER",
        "GITHUB_RUN_NUMBER",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let git = |args: &[&str]| {
        let output = Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let text = text.trim();
        (output.status.success() && !text.is_empty()).then(|| text.to_owned())
    };
    // The checked-out ref moves without HEAD changing, so watch it as well.
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(packed) = git(&["rev-parse", "--git-path", "packed-refs"]) {
        println!("cargo:rerun-if-changed={packed}");
    }
    let commit = env("CAYENCHAT_COMMIT").or_else(|| git(&["rev-parse", "--short=12", "HEAD"]));
    if let Some(commit) = commit.filter(|c| c.chars().all(|c| c.is_ascii_alphanumeric())) {
        println!("cargo:rustc-env=CAYENCHAT_COMMIT={commit}");
    }
    let number = env("CAYENCHAT_BUILD_NUMBER").or_else(|| env("GITHUB_RUN_NUMBER"));
    if let Some(number) = number.filter(|n| n.chars().all(|c| c.is_ascii_digit())) {
        println!("cargo:rustc-env=CAYENCHAT_BUILD_NUMBER={number}");
    }
}

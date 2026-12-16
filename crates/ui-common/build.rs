// SPDX-License-Identifier: GPL-3.0-only
fn main() {
    println!("cargo::rustc-check-cfg=cfg(unix_desktop)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(os.as_str(), "linux" | "freebsd") {
        println!("cargo::rustc-cfg=unix_desktop");
    }
}

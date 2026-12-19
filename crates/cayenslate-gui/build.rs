// SPDX-License-Identifier: GPL-3.0-only
//! Embeds the app icon in the Windows executable. GPUI shows resource 1 as the
//! icon of the program's windows.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=resources/windows/cayenslate.rc");
        println!("cargo:rerun-if-changed=resources/windows/cayenslate.ico");
        embed_resource::compile("resources/windows/cayenslate.rc", embed_resource::NONE)
            .manifest_required()
            .expect("could not embed the Cayenslate icon");
    }
}

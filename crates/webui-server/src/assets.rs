// SPDX-License-Identifier: MPL-2.0
//! The browser screen's files, for a host that serves it itself. Only these
//! fixed paths exist: a request never names a file.

use std::{fs, io, path::Path};

use hyper::body::Bytes;

/// Request path, file under the assets directory and content type.
const FILES: [(&str, &str, &str); 3] = [
    ("/", "index.html", "text/html; charset=utf-8"),
    (
        "/pkg/cayenchat_webui.js",
        "pkg/cayenchat_webui.js",
        "text/javascript",
    ),
    (
        "/pkg/cayenchat_webui_bg.wasm",
        "pkg/cayenchat_webui_bg.wasm",
        "application/wasm",
    ),
];

/// The files, read once, so that serving them never touches the disk.
pub struct Assets(Vec<(&'static str, &'static str, Bytes)>);

impl Assets {
    pub fn load(directory: &Path) -> io::Result<Self> {
        FILES
            .iter()
            .map(|&(path, file, content_type)| {
                let file = directory.join(file);
                let bytes = fs::read(&file).map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", file.display()))
                })?;
                Ok((path, content_type, Bytes::from(bytes)))
            })
            .collect::<io::Result<_>>()
            .map(Self)
    }

    pub(crate) fn get(&self, path: &str) -> Option<(&'static str, Bytes)> {
        self.0
            .iter()
            .find(|(known, ..)| *known == path)
            .map(|(_, content_type, bytes)| (*content_type, bytes.clone()))
    }
}

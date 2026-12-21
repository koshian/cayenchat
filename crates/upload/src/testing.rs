// SPDX-License-Identifier: MPL-2.0
//! A scripted uploader for tests; it never touches the network.

use std::{
    io::Read,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use cayenchat_model::attachment::{Attachment, FileAttachment};

use crate::{ExternalUploader, Prepared, ProviderInfo, UploadError, UploadedImage, http};

pub const FAKE_PROVIDER: ProviderInfo = ProviderInfo {
    id: "fake",
    name: "Fake Host",
    setup_url: "https://example.invalid/setup",
    max_bytes: 64,
    public_image_host: false,
};

const FAKE_PUBLIC_PROVIDER: ProviderInfo = ProviderInfo {
    public_image_host: true,
    ..FAKE_PROVIDER
};

const FAKE_ROOMY_PROVIDER: ProviderInfo = ProviderInfo {
    max_bytes: 1 << 20,
    ..FAKE_PUBLIC_PROVIDER
};

/// Returns `result` for every upload and counts the calls.
pub struct FakeUploader {
    provider: &'static ProviderInfo,
    result: Mutex<Result<UploadedImage, UploadError>>,
    calls: AtomicUsize,
    received: Mutex<Vec<Attachment>>,
    bodies: Mutex<Vec<Vec<u8>>>,
    files: Mutex<Vec<(String, Vec<u8>)>>,
    cancelled_calls: AtomicUsize,
}

impl FakeUploader {
    pub fn succeeding(url: &str) -> Self {
        Self::with_result(Ok(UploadedImage { url: url.into() }))
    }

    pub fn failing(error: UploadError) -> Self {
        Self::with_result(Err(error))
    }

    /// A succeeding public image host, which builds the request a real one
    /// would, gate included.
    pub fn public_image_host(url: &str) -> Self {
        Self {
            provider: &FAKE_PUBLIC_PROVIDER,
            ..Self::succeeding(url)
        }
    }

    /// A [`public_image_host`](Self::public_image_host) whose limit real
    /// pictures fit in.
    pub fn roomy_public_image_host(url: &str) -> Self {
        Self {
            provider: &FAKE_ROOMY_PROVIDER,
            ..Self::succeeding(url)
        }
    }

    fn with_result(result: Result<UploadedImage, UploadError>) -> Self {
        Self {
            provider: &FAKE_PROVIDER,
            result: Mutex::new(result),
            calls: AtomicUsize::new(0),
            received: Mutex::new(Vec::new()),
            bodies: Mutex::new(Vec::new()),
            files: Mutex::new(Vec::new()),
            cancelled_calls: AtomicUsize::new(0),
        }
    }

    /// File uploads that found themselves cancelled when they started.
    pub fn cancelled_calls(&self) -> usize {
        self.cancelled_calls.load(Ordering::SeqCst)
    }

    /// Names and content of the files (not images) received, in order.
    pub fn uploaded_files(&self) -> Vec<(String, Vec<u8>)> {
        self.files.lock().unwrap().clone()
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Names of the attachments received, in order.
    pub fn uploaded_names(&self) -> Vec<String> {
        let received = self.received.lock().unwrap();
        received.iter().map(|sent| sent.name.clone()).collect()
    }

    /// Bytes of the attachments received, in order.
    pub fn uploaded_bytes(&self) -> Vec<Arc<[u8]>> {
        let received = self.received.lock().unwrap();
        received.iter().map(|sent| sent.bytes.clone()).collect()
    }

    /// Request bodies of a public image host, in order; none for an upload its
    /// gate refused.
    pub fn sent_bodies(&self) -> Vec<Vec<u8>> {
        self.bodies.lock().unwrap().clone()
    }
}

impl ExternalUploader for FakeUploader {
    fn provider(&self) -> &'static ProviderInfo {
        self.provider
    }

    fn upload(&self, image: &Prepared) -> Result<UploadedImage, UploadError> {
        let attachment = &image.0;
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.received.lock().unwrap().push(attachment.clone());
        if self.provider.public_image_host {
            let (_, body) = http::multipart(self.provider, &[], "image", attachment)?;
            self.bodies.lock().unwrap().push(body);
        }
        self.result.lock().unwrap().clone()
    }

    /// Reads the whole file, as a host would receive it, unless the upload
    /// was cancelled before: then nothing arrives, as when a real one stops.
    fn upload_file(
        &self,
        file: &FileAttachment,
        cancelled: &AtomicBool,
    ) -> Result<UploadedImage, UploadError> {
        if cancelled.load(Ordering::Relaxed) {
            self.cancelled_calls.fetch_add(1, Ordering::SeqCst);
            return Err(UploadError::Network(crate::NETWORK_OTHER.into()));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut content = Vec::new();
        file.reader()
            .and_then(|mut reader| reader.read_to_end(&mut content))
            .expect("the file is readable");
        self.files
            .lock()
            .unwrap()
            .push((file.name.clone(), content));
        self.result.lock().unwrap().clone()
    }
}

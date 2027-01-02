// SPDX-License-Identifier: MPL-2.0
//! `status` (#2135): what a daemon says of itself, and what is said of one
//! that does not answer it.

use super::*;
use crate::daemon::{Memory, RunsOn};
use crate::{Accelerator, GpuUse};

fn status(daemon: &Running) -> Status {
    match daemon.client().status() {
        StatusReply::Answered(status) => *status,
        reply => panic!("{reply:?}"),
    }
}

/// On the GPU it is asked for; the CPU while `broken`.
fn translator(broken: bool) -> Translator {
    struct OnGpu(bool);
    impl crate::worker::Backend for OnGpu {
        fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
            Ok(request.text.clone())
        }

        fn gpu(&self) -> Option<GpuUse> {
            self.0.then(|| GpuUse {
                backends: vec![Accelerator::Vulkan],
                names: vec!["Test GPU".into()],
            })
        }
    }
    let loader: crate::worker::Loader = Box::new(move |_, device, _| {
        let ran = if broken { Device::Cpu } else { device };
        let backend = OnGpu(ran == Device::Gpu);
        Ok((Box::new(backend) as Box<dyn crate::worker::Backend>, ran))
    });
    Translator::with_loader(loader, KEPT)
}

#[test]
fn the_status_follows_what_the_daemon_loaded() {
    for (broken, expected) in [(false, RunsOn::Gpu), (true, RunsOn::CpuFallback)] {
        let daemon = run(translator(broken), KEPT);
        let before = status(&daemon);
        assert_eq!(
            before.memory,
            Memory::Empty,
            "nothing is loaded for the question"
        );
        assert_eq!(before.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(before.commit.as_deref(), cayenchat_build_info::COMMIT);
        daemon
            .client()
            .translate(&request("a"), Device::Gpu, &CancelToken::new())
            .unwrap();
        let Memory::Loaded {
            model,
            runs_on,
            gpu,
        } = status(&daemon).memory
        else {
            panic!("no model after a translation");
        };
        assert_eq!((model, runs_on), (Some(ModelId::default()), Some(expected)));
        assert_eq!(gpu.names.is_empty(), broken);
    }
}

#[test]
fn asking_starts_no_daemon() {
    let directory = tempdir();
    let client = Client::new(
        endpoint(directory.path()),
        "/nonexistent/cayenslated",
        "/nonexistent",
    );
    assert_eq!(client.status(), StatusReply::NotRunning);
}

#[cfg(unix)]
#[test]
fn an_old_and_a_silent_daemon_are_told_apart() {
    let directory = tempdir();
    let old = directory.path().join("old.sock");
    let listener = std::os::unix::net::UnixListener::bind(&old).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 256];
            let _ = io::Read::read(&mut stream, &mut request);
            let _ = io::Write::write_all(&mut stream, b"err bad-input 0\n");
        }
    });
    let client = Client::new(&old, "/nonexistent/cayenslated", "/nonexistent");
    assert_eq!(client.status(), StatusReply::Unsupported);

    let silent = directory.path().join("silent.sock");
    // Never accepts.
    let _listener = std::os::unix::net::UnixListener::bind(&silent).unwrap();
    let client = Client::new(&silent, "/nonexistent/cayenslated", "/nonexistent");
    let started = Instant::now();
    assert_eq!(client.status(), StatusReply::NoResponse);
    assert!(started.elapsed() < STATUS_DEADLINE + Duration::from_secs(5));
}

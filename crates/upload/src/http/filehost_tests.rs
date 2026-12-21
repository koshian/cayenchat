// SPDX-License-Identifier: MPL-2.0
//! FILEHOST uploads against a local HTTPS fixture. The client is the agent
//! `post_filehost` builds, with only the name resolution (to the fixture's
//! loopback port) and the trusted roots (a test CA) swapped in.

use super::*;
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Instant,
};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use ureq::{
    tls::{Certificate, RootCerts},
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::NextTimeout,
    },
};

/// A test CA, and a certificate it issued for `files.example` with its key.
/// They secure nothing but this fixture.
const CA: &[u8] = include_bytes!("../testdata/filehost-ca.der");
const LEAF: &[u8] = include_bytes!("../testdata/filehost-leaf.der");
const LEAF_KEY: &[u8] = include_bytes!("../testdata/filehost-leaf.key.der");

const ENDPOINT: &str = "https://files.example/upload/path";
const DEADLINE: Duration = Duration::from_secs(10);
const HEAD_LIMIT: usize = 64 * 1024;

/// Sends every connection to the fixture, whatever the host.
#[derive(Debug)]
struct Fixture(SocketAddr);

impl Resolver for Fixture {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.empty();
        addresses.push(self.0);
        Ok(addresses)
    }
}

/// One request as the fixture received it.
#[derive(Debug)]
struct Request {
    head: String,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// Serves one connection per reply, in order, over TLS with the test
/// certificate. Each connection yields its request, or the error that ended
/// it before a whole request arrived (such as a refused handshake).
fn serve(replies: &[&'static str]) -> (Fixture, thread::JoinHandle<Vec<Result<Request, String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = tls_config();
    let replies = replies.to_vec();
    let server = thread::spawn(move || {
        replies
            .into_iter()
            .map(|reply| {
                let socket = accept(&listener)?;
                let connection = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut stream = rustls::StreamOwned::new(connection, socket);
                let request = read_request(&mut stream)?;
                stream
                    .write_all(reply.as_bytes())
                    .and_then(|()| stream.flush())
                    .map_err(|error| error.to_string())?;
                stream.conn.send_close_notify();
                let _ = stream.flush();
                Ok(request)
            })
            .collect()
    });
    (Fixture(address), server)
}

/// The fixture's TLS server side, with the test certificate.
fn tls_config() -> Arc<rustls::ServerConfig> {
    Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(LEAF.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(LEAF_KEY.to_vec())),
        )
        .unwrap(),
    )
}

fn accept(listener: &TcpListener) -> Result<TcpStream, String> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                socket.set_read_timeout(Some(DEADLINE)).unwrap();
                socket.set_write_timeout(Some(DEADLINE)).unwrap();
                return Ok(socket);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("no connection: {error}")),
        }
    }
}

/// Reads the head up to the blank line, then as many body bytes as
/// `Content-Length` says. Ends at EOF or the socket's read timeout.
fn read_request(stream: &mut impl Read) -> Result<Request, String> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > HEAD_LIMIT {
            return Err("request head too large".into());
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err("closed before the request ended".into()),
            Ok(_) => head.push(byte[0]),
            Err(error) => return Err(error.to_string()),
        }
    }
    let mut request = Request {
        head: String::from_utf8(head).map_err(|error| error.to_string())?,
        body: Vec::new(),
    };
    let length = request
        .header("Content-Length")
        .map_or(Ok(0), str::parse::<usize>)
        .map_err(|error| error.to_string())?;
    request.body = vec![0; length];
    stream
        .read_exact(&mut request.body)
        .map_err(|error| error.to_string())?;
    Ok(request)
}

fn trusted_agent(fixture: Fixture) -> ureq::Agent {
    filehost_agent(
        fixture,
        RootCerts::new_with_certs(&[Certificate::from_der(CA)]),
    )
}

fn upload(
    agent: &ureq::Agent,
    content_type: &str,
    check_accept_post: bool,
) -> Result<String, UploadError> {
    upload_as(agent, content_type, check_accept_post, None)
}

fn upload_as(
    agent: &ureq::Agent,
    content_type: &str,
    check_accept_post: bool,
    credential: Option<&FileHostCredential>,
) -> Result<String, UploadError> {
    upload_named_as(
        agent,
        content_type,
        check_accept_post,
        credential,
        "a\"b.bin",
    )
}

fn upload_named_as(
    agent: &ureq::Agent,
    content_type: &str,
    check_accept_post: bool,
    credential: Option<&FileHostCredential>,
    filename: &str,
) -> Result<String, UploadError> {
    let body = b"\0raw\xffbody";
    post_filehost_request(
        agent,
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut &body[..], body.len() as u64, None),
        content_type,
        filename,
        check_accept_post,
        credential,
    )
}

fn created(location: &str) -> &'static str {
    format!(
        "HTTP/1.1 201 Created\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .leak()
}

fn requests(server: thread::JoinHandle<Vec<Result<Request, String>>>) -> Vec<Request> {
    server
        .join()
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

/// What a confirmation measured is what the host receives, without another
/// conversion.
#[test]
fn a_prepared_image_is_sent_with_the_length_it_was_described_with() {
    let jpeg = b"\xff\xd8\xff\xe1\x00\x0bExif\0\0GPS\xff\xda\x00\x02\x01\xff\xd9";
    let attachment = Attachment::image(
        Some("photo.jpg"),
        jpeg.to_vec(),
        cayenchat_model::attachment::AttachmentSource::Drop,
    )
    .unwrap();
    let image = crate::prepare(
        &crate::FILEHOST_INFO,
        attachment,
        crate::ImageMetadata::Remove,
    )
    .unwrap();
    let described = image.bytes().len();
    let (fixture, server) = serve(&[created("/f/1")]);
    post_filehost_request(
        &trusted_agent(fixture),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut image.bytes(), described as u64, None),
        image.format().media_type(),
        image.name(),
        false,
        None,
    )
    .unwrap();
    let request = &requests(server)[0];
    assert_eq!(request.body.len(), described);
    assert_eq!(request.body, image.bytes());
}

#[test]
fn filehost_requires_a_public_https_endpoint_before_network_access() {
    for endpoint in [
        "http://files.example/upload",
        "https://localhost/upload",
        "https://user@files.example/upload",
        "https://files.example:8443/upload",
    ] {
        assert!(
            post_filehost(
                endpoint,
                b"raw",
                "application/octet-stream",
                "file.bin",
                false,
                None
            )
            .is_err()
        );
    }
}

/// The body goes byte for byte with its headers and no credential, after
/// an OPTIONS whose `Accept-Post` lines admit the type by a wildcard, and a
/// relative `Location` is resolved against the upload URI.
#[test]
fn raw_post_sends_exact_bytes_and_resolves_a_relative_location() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 204 No Content\r\nAccept-Post: text/plain\r\nAccept-Post: image/*; q=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        created("../files/1?name=a%20b"),
    ]);
    let result = upload(&trusted_agent(fixture), "image/jpeg", true);
    assert_eq!(result.unwrap(), "https://files.example/files/1?name=a%20b");
    let requests = requests(server);
    let [options, post] = &requests[..] else {
        panic!("{requests:?}")
    };
    assert!(
        options
            .head
            .starts_with("OPTIONS /upload/path HTTP/1.1\r\n")
    );
    assert!(post.head.starts_with("POST /upload/path HTTP/1.1\r\n"));
    assert_eq!(post.header("Host"), Some("files.example"));
    assert_eq!(post.header("Content-Type"), Some("image/jpeg"));
    assert_eq!(
        post.header("Content-Disposition"),
        Some("attachment; filename=\"a_b.bin\"; filename*=UTF-8''a%22b.bin")
    );
    assert_eq!(post.header("Content-Length"), Some("9"));
    assert_eq!(post.header("Authorization"), None);
    assert_eq!(post.body, b"\0raw\xffbody");
}

#[test]
fn raw_post_preserves_quoted_and_non_ascii_filename_in_filename_star() {
    let (fixture, server) = serve(&[created("https://cdn.example/f/1")]);
    let result = upload_named_as(
        &trusted_agent(fixture),
        "image/png",
        false,
        None,
        "a\"猫.png",
    );
    assert_eq!(result.unwrap(), "https://cdn.example/f/1");
    let requests = requests(server);
    assert_eq!(
        requests[0].header("Content-Disposition"),
        Some("attachment; filename=\"a__.png\"; filename*=UTF-8''a%22%E7%8C%AB.png")
    );
    assert_eq!(requests[0].body, b"\0raw\xffbody");
}

/// An image read as a file is sent as `FileHostUploader` sends it: the
/// receiver decodes the name it was read with, tab included, and gets the
/// same bytes and type.
#[test]
fn an_attachment_keeps_its_name_type_and_bytes_on_the_wire() {
    use cayenchat_model::attachment::{Attachment, AttachmentSource};
    let name = "a\tb\"猫.png";
    let png = b"\x89PNG\r\n\x1a\n\0rest\xff".to_vec();
    let attachment = Attachment::image(Some(name), png.clone(), AttachmentSource::Drop).unwrap();
    let (fixture, server) = serve(&[created("https://cdn.example/f/1")]);
    let result = post_filehost_request(
        &trusted_agent(fixture),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(
            &mut &attachment.bytes[..],
            attachment.bytes.len() as u64,
            None,
        ),
        attachment.format.media_type(),
        &attachment.name,
        false,
        None,
    );
    assert_eq!(result.unwrap(), "https://cdn.example/f/1");
    let requests = requests(server);
    let disposition = requests[0].header("Content-Disposition").unwrap();
    let encoded = disposition.split("filename*=UTF-8''").nth(1).unwrap();
    let mut decoded = Vec::new();
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
            let hex = std::str::from_utf8(&hex).unwrap();
            decoded.push(u8::from_str_radix(hex, 16).unwrap());
        } else {
            decoded.push(byte);
        }
    }
    assert_eq!(String::from_utf8(decoded).unwrap(), name);
    assert!(!disposition.contains('\t'), "{disposition}");
    assert_eq!(requests[0].header("Content-Type"), Some("image/png"));
    assert_eq!(requests[0].body, png);
}

#[test]
fn an_options_reply_without_accept_post_lets_the_upload_go_ahead() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        created("https://cdn.example/f/1"),
    ]);
    let result = upload(&trusted_agent(fixture), "application/octet-stream", true);
    assert_eq!(result.unwrap(), "https://cdn.example/f/1");
    assert_eq!(requests(server).len(), 2);
}

#[test]
fn a_type_outside_accept_post_is_not_sent() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 204 No Content\r\nAccept-Post: image/*, text/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    assert!(matches!(
        upload(&trusted_agent(fixture), "application/pdf", true),
        Err(UploadError::Rejected(_))
    ));
    let requests = requests(server);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].head.starts_with("OPTIONS "));
}

/// Without the check, only the POST goes; a refusal (here for want of
/// authentication, none being given) is an error.
#[test]
fn without_the_check_only_the_post_goes_and_a_refusal_is_an_error() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"u\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    assert!(matches!(
        upload(&trusted_agent(fixture), "application/octet-stream", false),
        Err(UploadError::Rejected(message)) if message.contains("HTTP 401")
    ));
    let requests = requests(server);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].head.starts_with("POST "));
    assert_eq!(requests[0].header("Authorization"), None);
}

/// A Basic credential goes with the OPTIONS and the POST, encoded as RFC
/// 7617 says, and a refusal does not repeat it in the error.
#[test]
fn basic_credentials_go_with_both_requests_and_stay_out_of_errors() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let credential = FileHostCredential::Basic {
        username: "Aladdin".into(),
        password: Secret::new("open sesame"),
    };
    let error = upload_as(
        &trusted_agent(fixture),
        "application/octet-stream",
        true,
        Some(&credential),
    )
    .unwrap_err();
    for shown in [
        error.to_string(),
        format!("{error:?}"),
        format!("{credential:?}"),
    ] {
        assert!(!shown.contains("open sesame"), "{shown}");
        assert!(!shown.contains("QWxhZGRpbjpvcGVuIHNlc2FtZQ"), "{shown}");
    }
    for request in requests(server) {
        assert_eq!(
            request.header("Authorization"),
            Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
        );
    }
}

#[test]
fn a_bearer_token_is_sent_as_is() {
    let (fixture, server) = serve(&[created("https://cdn.example/f/1")]);
    let credential = FileHostCredential::Bearer(Secret::new("mF_9.B5f-4.1JqM/+~=="));
    let result = upload_as(
        &trusted_agent(fixture),
        "application/octet-stream",
        false,
        Some(&credential),
    );
    assert_eq!(result.unwrap(), "https://cdn.example/f/1");
    let requests = requests(server);
    assert_eq!(
        requests[0].header("Authorization"),
        Some("Bearer mF_9.B5f-4.1JqM/+~==")
    );
}

/// What cannot be one header value is turned away before any connection,
/// without naming it.
#[test]
fn credentials_that_could_split_the_header_are_not_sent() {
    let bad = [
        FileHostCredential::Basic {
            username: "a:b".into(),
            password: Secret::new("p"),
        },
        FileHostCredential::Basic {
            username: "a".into(),
            password: Secret::new("p\r\nX-Evil: 1"),
        },
        FileHostCredential::Bearer(Secret::new("tok en")),
        FileHostCredential::Bearer(Secret::new("tok\r\nX-Evil: 1")),
        FileHostCredential::Bearer(Secret::new("=")),
        FileHostCredential::Bearer(Secret::new("")),
    ];
    // No fixture is listening: a request would fail as a network error.
    let agent = filehost_agent(PublicResolver, RootCerts::WebPki);
    for credential in &bad {
        let error =
            upload_as(&agent, "application/octet-stream", true, Some(credential)).unwrap_err();
        assert!(
            matches!(&error, UploadError::Rejected(message) if message == "invalid upload credentials"),
            "{error:?}"
        );
    }
}

/// A file that is not an image is streamed from its reader as it is, larger
/// than one read, named as it was read and typed as bytes, and only the
/// length it was opened with goes.
#[test]
fn a_file_is_streamed_with_its_name_and_length() {
    let content: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let mut source = std::io::Cursor::new([&content[..], b"grown later"].concat());
    let mut reader = (&mut source).take(content.len() as u64);
    let (fixture, server) = serve(&[created("/f/1")]);
    let cancelled = AtomicBool::new(false);
    let result = post_filehost_request(
        &trusted_agent(fixture),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut reader, content.len() as u64, Some(&cancelled)),
        FILE_MEDIA_TYPE,
        "議事録 2026.tar.gz",
        false,
        None,
    );
    assert_eq!(result.unwrap(), "https://files.example/f/1");
    let requests = requests(server);
    assert_eq!(
        requests[0].header("Content-Type"),
        Some("application/octet-stream")
    );
    assert_eq!(
        requests[0].header("Content-Length"),
        Some(&*content.len().to_string())
    );
    assert!(
        requests[0]
            .header("Content-Disposition")
            .unwrap()
            .ends_with("filename*=UTF-8''%E8%AD%B0%E4%BA%8B%E9%8C%B2%202026.tar.gz"),
        "{:?}",
        requests[0].header("Content-Disposition")
    );
    assert!(requests[0].body == content, "the bytes arrive unchanged");
}

/// A host may reject the declared size before reading any of the body. The
/// client waits for that final response instead of writing into a closed TLS
/// stream and reporting a broken pipe.
#[test]
fn early_413_is_reported_without_sending_the_file_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let config = tls_config();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut stream =
            rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), socket);
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        stream
            .write_all(
                b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
        head
    });
    let fixture = Fixture(address);
    let cancelled = AtomicBool::new(false);
    let mut body = std::io::Cursor::new(vec![b'x'; 64 * 1024 * 1024]);
    let result = post_filehost_request(
        &trusted_agent(fixture),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut body, 64 * 1024 * 1024, Some(&cancelled)),
        FILE_MEDIA_TYPE,
        "large.bin",
        false,
        None,
    );
    let head = server.join().unwrap();
    assert!(
        head.to_ascii_lowercase().contains("expect: 100-continue"),
        "{head}"
    );
    assert!(
        head.to_ascii_lowercase()
            .contains("content-length: 67108864"),
        "{head}"
    );
    let error = result.unwrap_err();
    assert!(
        matches!(&error, UploadError::Rejected(message) if message == REJECTED_TOO_LARGE),
        "{error:?}"
    );
}

/// A host that stops reading for a few seconds, as a network switch or
/// retransmissions can make it, then reads on, gets the whole file: the body
/// is larger than the socket buffers, so the client's write blocks for most
/// of the pause (loopback buffers absorb about four seconds of it; a
/// two-second per-write limit fails here), and only a stall of
/// `FILE_WRITE_STALL` ends the upload.
#[test]
fn a_file_survives_a_host_pausing_for_a_few_seconds() {
    const LEN: usize = 32 * 1024 * 1024;
    const PAUSE: Duration = Duration::from_secs(8);
    assert!(PAUSE < FILE_WRITE_STALL);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let config = tls_config();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(DEADLINE)).unwrap();
        let mut stream =
            rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), socket);
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
        stream.flush().unwrap();
        let mut body = vec![0; LEN];
        stream.read_exact(&mut body[..1024 * 1024]).unwrap();
        thread::sleep(PAUSE);
        stream.read_exact(&mut body[1024 * 1024..]).unwrap();
        stream.write_all(created("/f/1").as_bytes()).unwrap();
        stream.flush().unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
        body
    });
    let content: Vec<u8> = (0..LEN).map(|n| (n % 251) as u8).collect();
    let cancelled = AtomicBool::new(false);
    let result = post_filehost_request(
        &trusted_agent(Fixture(address)),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut &content[..], LEN as u64, Some(&cancelled)),
        FILE_MEDIA_TYPE,
        "paused.bin",
        false,
        None,
    );
    assert_eq!(result.unwrap(), "https://files.example/f/1");
    assert!(
        server.join().unwrap() == content,
        "the bytes arrive unchanged"
    );
}

/// A cancelled upload stops sending its body, and the host gets no whole
/// request.
#[test]
fn a_cancelled_file_stops_sending() {
    let (fixture, server) = serve(&[created("/f/1")]);
    let cancelled = AtomicBool::new(true);
    let content = vec![7u8; 100_000];
    let result = post_filehost_request(
        &trusted_agent(fixture),
        &url::Url::parse(ENDPOINT).unwrap(),
        Body::new(&mut &content[..], content.len() as u64, Some(&cancelled)),
        FILE_MEDIA_TYPE,
        "big.bin",
        false,
        None,
    );
    assert!(matches!(result, Err(UploadError::Network(_))), "{result:?}");
    let served = server.join().unwrap();
    assert!(matches!(&served[..], [Err(_)]), "{served:?}");
}

/// 413 says the host refuses the size, which is told as such.
#[test]
fn a_host_refusing_the_size_says_so() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 413 Content Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    assert_eq!(
        upload(&trusted_agent(fixture), "application/octet-stream", false),
        Err(UploadError::Rejected(crate::REJECTED_TOO_LARGE.into()))
    );
    assert_eq!(requests(server).len(), 1);
}

/// A file over the local limit is refused before any connection.
#[test]
fn a_file_over_the_limit_is_not_sent() {
    let result = post_filehost_file(
        "https://files.example/upload",
        &mut std::io::empty(),
        MAX_FILE_BYTES + 1,
        "huge.iso",
        None,
        &AtomicBool::new(false),
    );
    assert!(matches!(result, Err(UploadError::TooLarge { .. })));
}

#[test]
fn redirects_are_not_followed() {
    let (fixture, server) = serve(&[
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    assert!(matches!(
        upload(&trusted_agent(fixture), "application/octet-stream", false),
        Err(UploadError::Rejected(message)) if message.contains("HTTP 307")
    ));
    assert_eq!(requests(server).len(), 1);
}

/// A missing, empty, malformed or unpublishable `Location` is no link, even
/// though `Url::join` would make one of each.
#[test]
fn a_bad_location_is_an_error() {
    let replies = [
        "HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        created(""),
        created("https://files.example/bad path"),
        created("https://files.example/bad%zz"),
        created("https://127.0.0.1/file"),
        // Each would be repaired into a working link by `Url::join`.
        created("https:/file"),
        created("https:///cdn.example/f"),
        created("/file#one#two"),
        "HTTP/1.1 201 Created\r\nLocation: /a\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ];
    let (fixture, server) = serve(&replies);
    let agent = trusted_agent(fixture);
    for reply in replies {
        assert!(
            matches!(
                upload(&agent, "application/octet-stream", false),
                Err(UploadError::Rejected(_))
            ),
            "{reply:?}"
        );
    }
    assert_eq!(requests(server).len(), replies.len());
}

/// With the production roots the test certificate is untrusted: the
/// handshake fails and the body is never sent.
#[test]
fn an_untrusted_certificate_stops_the_upload_before_the_request() {
    let (fixture, server) = serve(&["HTTP/1.1 201 Created\r\n\r\n"]);
    let agent = filehost_agent(fixture, RootCerts::WebPki);
    assert!(matches!(
        upload(&agent, "application/octet-stream", false),
        Err(UploadError::Network(_))
    ));
    let served = server.join().unwrap();
    assert!(matches!(&served[..], [Err(_)]), "{served:?}");
}

/// Parameters a range names must match, and a comma inside a quoted value
/// separates nothing: only the OPTIONS is sent.
#[test]
fn accept_post_parameters_and_quoted_values_are_respected() {
    let cases = [
        ("text/plain; charset=US-ASCII", "text/plain; charset=UTF-16"),
        (
            "application/example; profile=\"https://example.com/profile,image/png,text\"",
            "image/png",
        ),
    ];
    for (range, content_type) in cases {
        let reply: &'static str = format!(
            "HTTP/1.1 204 No Content\r\nAccept-Post: {range}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .leak();
        let (fixture, server) = serve(&[reply]);
        assert!(
            matches!(
                upload(&trusted_agent(fixture), content_type, true),
                Err(UploadError::Rejected(_))
            ),
            "{range:?}"
        );
        let requests = requests(server);
        assert_eq!(requests.len(), 1);
        assert!(requests[0].head.starts_with("OPTIONS "));
    }
}

#[test]
fn accept_post_ranges() {
    let accepts = |header: &str, content_type: &str| {
        accepts_media_type(
            [ureq::http::HeaderValue::from_str(header).unwrap()].iter(),
            content_type,
        )
    };
    assert!(accepts("*/*", "application/pdf"));
    assert!(accepts("Image/*", "image/png; charset=binary"));
    assert!(accepts("text/plain;charset=utf-8, image/png", "IMAGE/PNG"));
    assert!(!accepts("image/*", "imagex/png"));
    assert!(!accepts("", "image/png"));
    assert!(accepts(
        "text/plain; charset=utf-8",
        "text/plain;charset=\"UTF-8\""
    ));
    assert!(accepts("text/plain;q=0.5;charset=x", "text/plain"));
    assert!(accepts("*/*;", "image/png"));
    let quoted = "application/x; p=\"a,b\\\"c\"";
    assert!(accepts(quoted, quoted));
    assert!(!accepts(quoted, "application/x; p=a; other=1"));
    assert!(accepts(&format!("{quoted}, image/png"), "image/png"));
    assert!(!accepts("application/x; p=Abc", "application/x; p=abc"));
    // Malformed: admits nothing, even with a matching range beside it.
    for bad in ["image/png, text", "image/png; p=\"open", "image/png; =x"] {
        assert!(!accepts(bad, "image/png"), "{bad:?}");
    }
    assert!(!accepts("*/*", "not a type"));
}

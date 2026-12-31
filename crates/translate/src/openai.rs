// SPDX-License-Identifier: MPL-2.0
//! OpenAI chat-completions backend for servers such as llama-server.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request as HttpRequest;
use hyper::header::HeaderValue;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};

use crate::{CancelToken, Error, MAX_INPUT_BYTES, MAX_OUTPUT_TOKENS, Request};

const RESPONSE_LIMIT: usize = 64 * 1024;
/// The whole exchange: connecting, waiting for the reply and reading it.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The whole response body once its headers have arrived.
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const NEXT_PFML_TOKEN: &str = "<|plamo:";
type HttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// A configured OpenAI-compatible chat-completions backend.
///
/// `server_url` is the server root or its `/v1` API root, `https` or `http`
/// to this computer only ([`check_server_url`]); any other address fails every
/// request with [`Error::Server`] without sending anything. The optional API
/// key is sent only as a bearer authorization header and is never included in
/// errors. This type intentionally has no `Debug` implementation.
pub struct OpenAiBackend {
    endpoint: Option<String>,
    model: String,
    api_key: Option<String>,
    client: Option<HttpClient>,
    timeout: Duration,
}

impl OpenAiBackend {
    /// Configure a server and model ID. Errors from transport and server
    /// responses are reduced to fixed messages so credentials and URLs cannot
    /// leak through the translation error path.
    pub fn new(
        server_url: impl AsRef<str>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self::with_timeout(server_url.as_ref(), model.into(), api_key, REQUEST_TIMEOUT)
    }

    fn with_timeout(
        server_url: &str,
        model: String,
        api_key: Option<String>,
        timeout: Duration,
    ) -> Self {
        let url = server_url_of(server_url).ok();
        let client = url.as_ref().and_then(client);
        let endpoint = url.map(|mut url| {
            let path = url.path().trim_end_matches('/');
            let path = if path == "/v1" || path.ends_with("/v1") {
                format!("{path}/chat/completions")
            } else {
                format!("{path}/v1/chat/completions")
            };
            url.set_path(&path);
            url.to_string()
        });
        Self {
            endpoint,
            model,
            api_key,
            client,
            timeout,
        }
    }

    /// Translate one request through `/v1/chat/completions`.
    ///
    /// Blocks until the server answers or the request deadline passes. It may
    /// be called from any thread, including a task of a Tokio runtime, which it
    /// blocks for that time.
    pub fn translate(&self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let endpoint = self.endpoint.as_deref().ok_or(Error::Server)?;
        validate(request)?;
        let client = self.client.as_ref().ok_or_else(unreachable)?;

        let mut body = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": request.text}],
            "max_tokens": MAX_OUTPUT_TOKENS,
            "temperature": 0,
            "top_k": 1,
            "top_p": 1,
            "repeat_penalty": 1,
            "stop": ["<|plamo:tag|>"]
        });
        let kwargs = body.as_object_mut().expect("request body is an object");
        let mut template = serde_json::Map::new();
        if let Some(source) = request.source {
            template.insert("source_lang".into(), json!(source.code()));
        }
        if let Some(target) = request.target {
            template.insert("target_lang".into(), json!(target.code()));
        }
        if !template.is_empty() {
            kwargs.insert("chat_template_kwargs".into(), Value::Object(template));
        }

        let mut http_request = HttpRequest::post(endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header(
                "User-Agent",
                concat!("CayenChat/", env!("CARGO_PKG_VERSION")),
            );
        if let Some(api_key) = self.api_key.as_deref() {
            let mut value =
                HeaderValue::from_str(&format!("Bearer {api_key}")).map_err(|_| Error::BadInput)?;
            value.set_sensitive(true);
            http_request = http_request.header("Authorization", value);
        }
        let request_body = serde_json::to_vec(&body)
            .map_err(|_| Error::Engine("could not encode translation request".into()))?;
        let http_request = http_request
            .body(Full::new(Bytes::from(request_body)))
            .map_err(|_| Error::BadInput)?;

        let value = exchange(client, http_request, self.timeout);
        // Whatever the transport, the body read or the parser saw, a request the
        // caller cancelled while it was in flight ends as a cancellation.
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let value = value?;

        let response_model = value
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(invalid_response)?;
        if response_model != self.model {
            return Err(Error::ModelMismatch);
        }
        let choice = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .ok_or_else(invalid_response)?;
        if choice.get("finish_reason").and_then(Value::as_str) != Some("stop") {
            return Err(invalid_response());
        }
        let message = choice.get("message").ok_or_else(invalid_response)?;
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return Err(invalid_response());
        }
        let text = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(invalid_response)?
            .trim();
        if text.is_empty() || text.len() > MAX_INPUT_BYTES * 4 {
            return Err(invalid_response());
        }
        Ok(text.to_owned())
    }
}

/// Build the HTTP client for `url` with an explicit TLS provider, since the
/// workspace enables more than one and the process default is not set.
/// Plain HTTP does not load the system CA store, so it works without one.
fn client(url: &url::Url) -> Option<HttpClient> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = HttpsConnectorBuilder::new();
    let tls = if url.scheme() == "https" {
        tls.with_provider_and_native_roots(provider).ok()?
    } else {
        tls.with_tls_config(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
        )
    };
    let mut http = HttpConnector::new();
    http.enforce_http(false);
    http.set_connect_timeout(Some(CONNECT_TIMEOUT));
    let connector = tls.https_or_http().enable_http1().wrap_connector(http);
    Some(
        Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(0)
            .build(connector),
    )
}

/// Send one request and parse its JSON reply within `timeout`.
///
/// The runtime lives on a thread of its own, so the synchronous API also
/// works when the caller is itself inside a Tokio runtime.
fn exchange(
    client: &HttpClient,
    request: HttpRequest<Full<Bytes>>,
    timeout: Duration,
) -> Result<Value, Error> {
    thread::scope(|scope| {
        scope
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| unreachable())?;
                runtime.block_on(async {
                    tokio::time::timeout(timeout, async {
                        let response = client.request(request).await.map_err(|_| unreachable())?;
                        if !response.status().is_success() {
                            return Err(Error::Server);
                        }
                        let body = Limited::new(response.into_body(), RESPONSE_LIMIT).collect();
                        let body = tokio::time::timeout(BODY_TIMEOUT, body)
                            .await
                            .map_err(|_| Error::Server)?
                            .map_err(|_| Error::Server)?
                            .to_bytes();
                        serde_json::from_slice(&body).map_err(|_| invalid_response())
                    })
                    .await
                    .map_err(|_| unreachable())?
                })
            })
            .join()
            .unwrap_or_else(|_| Err(unreachable()))
    })
}

fn validate(request: &Request) -> Result<(), Error> {
    if request.text.trim().is_empty()
        || request.text.len() > MAX_INPUT_BYTES
        || (request.source.is_some() && request.target.is_none())
        || request.text.contains(NEXT_PFML_TOKEN)
    {
        return Err(Error::BadInput);
    }
    Ok(())
}

fn invalid_response() -> Error {
    Error::Engine("translation server returned an invalid response".into())
}

fn unreachable() -> Error {
    Error::Server
}

impl crate::worker::Backend for OpenAiBackend {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        OpenAiBackend::translate(self, request, cancel)
    }
}

/// Why a server address cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerUrlError {
    /// Not an `http` or `https` address of a host, or it has a query, a
    /// fragment or a user name or password (which would be kept in the
    /// settings file in the clear).
    Invalid,
    /// Plain `http` to a host other than this computer: the text and the API
    /// key would cross the network unencrypted.
    Insecure,
}

/// Checks a server address as [`OpenAiBackend`] uses it: `https`, or `http`
/// only to a loopback IP literal (`127.0.0.0/8`, `::1`). The backend
/// refuses any other address itself; this lets a caller say why first.
pub fn check_server_url(server_url: &str) -> Result<(), ServerUrlError> {
    server_url_of(server_url).map(drop)
}

/// The destination `server_url` names, written one way: what the address
/// checks of [`check_server_url`] accept, as the URL parser spells it (host
/// and scheme in lower case, default port left out). Two addresses are the
/// same destination when this gives the same text; a product's permission to
/// send there, and the address a key was saved for, are compared so.
pub fn destination(server_url: &str) -> Result<String, ServerUrlError> {
    server_url_of(server_url).map(String::from)
}

fn server_url_of(server_url: &str) -> Result<url::Url, ServerUrlError> {
    let url = url::Url::parse(server_url.trim()).map_err(|_| ServerUrlError::Invalid)?;
    let host = url.host().ok_or(ServerUrlError::Invalid)?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ServerUrlError::Invalid);
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            let local = match host {
                // Host names are intentionally excluded: DNS can resolve
                // `localhost` to a non-loopback address.
                url::Host::Domain(_) => false,
                url::Host::Ipv4(address) => address.is_loopback(),
                url::Host::Ipv6(address) => address.is_loopback(),
            };
            if local {
                Ok(url)
            } else {
                Err(ServerUrlError::Insecure)
            }
        }
        _ => Err(ServerUrlError::Invalid),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fmt::Write as _;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    use super::*;
    use crate::Language;

    /// Everything the `log` and `tracing` facades emit while tests run.
    pub(crate) static CAPTURED: Mutex<String> = Mutex::new(String::new());

    struct LogCapture;

    impl log::Log for LogCapture {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            let mut output = CAPTURED.lock().unwrap();
            let _ = writeln!(output, "{}: {}", record.target(), record.args());
        }

        fn flush(&self) {}
    }

    struct FieldWriter<'a>(&'a mut String);

    impl tracing::field::Visit for FieldWriter<'_> {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    struct TracingCapture;

    impl tracing::Subscriber for TracingCapture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            let mut output = CAPTURED.lock().unwrap();
            let _ = write!(
                output,
                "{}: span {}",
                span.metadata().target(),
                span.metadata().name()
            );
            span.record(&mut FieldWriter(&mut output));
            output.push('\n');
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
            let mut output = CAPTURED.lock().unwrap();
            values.record(&mut FieldWriter(&mut output));
            output.push('\n');
        }

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut output = CAPTURED.lock().unwrap();
            let _ = write!(output, "{}:", event.metadata().target());
            event.record(&mut FieldWriter(&mut output));
            output.push('\n');
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }

    static LOG_CAPTURE: LogCapture = LogCapture;

    /// Install both captures at trace level and prove they record.
    pub(crate) fn capture_logs() {
        static INSTALLED: OnceLock<()> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            log::set_logger(&LOG_CAPTURE).expect("no other logger in this test binary");
            log::set_max_level(log::LevelFilter::Trace);
            tracing::subscriber::set_global_default(TracingCapture)
                .expect("no other subscriber in this test binary");
        });
        log::trace!(target: "capture_probe", "log-capture-works");
        tracing::trace!(target: "capture_probe", "tracing-capture-works");
        let output = CAPTURED.lock().unwrap();
        assert!(output.contains("log-capture-works"));
        assert!(output.contains("tracing-capture-works"));
    }

    /// Whether `output` reveals any six-byte run of `secret`, as text or as hex.
    /// Wire dumps split the data into rows, so the whole secret need not appear
    /// in one piece; whitespace between hex groups is ignored.
    fn reveals(output: &str, secret: &str) -> bool {
        let compact: String = output
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        secret.as_bytes().windows(6).any(|run| {
            let text = String::from_utf8_lossy(run).to_ascii_lowercase();
            let hex: String = run.iter().map(|byte| format!("{byte:02x}")).collect();
            compact.contains(&text) || compact.contains(&hex)
        })
    }

    /// A random key: no run of it occurs in ordinary log text by chance.
    const SECRET: &str = "Zq7vK2xW9pLm4Rt8Ny3Hc6Bd";

    #[test]
    fn leak_check_detects_a_wire_dump_split_into_rows() {
        // The format ureq-proto 0.7 traced request bytes in: 16 bytes per row,
        // hex in two-byte groups, then the printable characters.
        let wire = format!("POST / HTTP/1.1\r\nAuthorization: Bearer {SECRET}\r\n\r\n");
        let mut dump = String::new();
        for row in wire.as_bytes().chunks(16) {
            dump.push_str("ureq_proto::util: ");
            for (index, byte) in row.iter().enumerate() {
                let _ = write!(dump, "{byte:02x}");
                if index % 2 == 1 {
                    dump.push(' ');
                }
            }
            dump.push(' ');
            for byte in row {
                let printable = byte.is_ascii_alphanumeric() || byte.is_ascii_punctuation();
                dump.push(if printable { *byte as char } else { '.' });
            }
            dump.push('\n');
        }
        assert!(!dump.contains(SECRET));
        assert!(reveals(&dump, SECRET));
        let hex_only: String = dump
            .lines()
            .map(|line| line.rsplit_once(' ').unwrap().0)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(reveals(&hex_only, SECRET));
        assert!(!reveals(
            "POST / HTTP/1.1 authorization: <redacted>",
            SECRET
        ));
    }

    fn request() -> Request {
        Request {
            text: "Hello".into(),
            source: Some(Language::English),
            target: Some(Language::Japanese),
            model: None,
        }
    }

    fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
        let mut bytes = Vec::new();
        let mut buffer = [0; 1024];
        let header_end = loop {
            let count = stream.read(&mut buffer).unwrap();
            assert_ne!(count, 0);
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).to_string();
        let length = headers
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        while bytes.len() - header_end < length {
            let count = stream.read(&mut buffer).unwrap();
            assert_ne!(count, 0);
            bytes.extend_from_slice(&buffer[..count]);
        }
        (headers, bytes[header_end..header_end + length].to_vec())
    }

    fn serve(
        status: &'static str,
        response: String,
    ) -> (String, thread::JoinHandle<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let join = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(), response
            )
            .unwrap();
            request
        });
        (format!("http://{address}"), join)
    }

    fn reply(model: &str, content: &str) -> String {
        json!({"model": model, "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": "stop"}]})
            .to_string()
    }

    /// Answer with headers and the first part of a body, hand control to the
    /// test through `partial`, and send `rest` once the test says `go`.
    fn serve_in_two_parts(
        length: usize,
        first: &'static [u8],
        rest: &'static [u8],
    ) -> (
        String,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (partial_tx, partial_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.write_all(first).unwrap();
            stream.flush().unwrap();
            partial_tx.send(()).unwrap();
            let _ = go_rx.recv_timeout(Duration::from_secs(5));
            let _ = stream.write_all(rest);
        });
        (format!("http://{address}"), partial_rx, go_tx, server)
    }

    #[test]
    fn sends_chat_template_fields_and_reads_assistant_translation() {
        let (url, server) = serve("200 OK", reply("plamo-translate", "こんにちは"));
        let backend = OpenAiBackend::new(url, "plamo-translate", None);
        assert_eq!(
            backend.translate(&request(), &CancelToken::new()).unwrap(),
            "こんにちは"
        );
        let (_, body) = server.join().unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["messages"][0]["content"], "Hello");
        assert_eq!(body["chat_template_kwargs"]["source_lang"], "en");
        assert_eq!(body["chat_template_kwargs"]["target_lang"], "ja");
        assert_eq!(body["max_tokens"], MAX_OUTPUT_TOKENS);
    }

    #[test]
    fn sends_credentials_without_exposing_them_in_errors_or_logs() {
        capture_logs();
        let (url, server) = serve("401 Unauthorized", "{}".into());
        let backend = OpenAiBackend::new(url, "plamo-translate", Some(SECRET.into()));
        let error = backend
            .translate(&request(), &CancelToken::new())
            .unwrap_err();
        let (headers, _) = server.join().unwrap();
        assert!(headers.contains(&format!("Bearer {SECRET}")));
        assert!(matches!(error, Error::Server));
        assert!(!reveals(&error.to_string(), SECRET));
        assert!(!reveals(&format!("{error:?}"), SECRET));
        assert!(!reveals(&CAPTURED.lock().unwrap(), SECRET));
    }

    #[test]
    fn rejects_model_mismatch_and_reserved_tokens() {
        let (url, server) = serve("200 OK", reply("other-model", "こんにちは"));
        let backend = OpenAiBackend::new(url, "plamo-translate", None);
        assert_eq!(
            backend.translate(&request(), &CancelToken::new()),
            Err(Error::ModelMismatch)
        );
        server.join().unwrap();

        let backend = OpenAiBackend::new("http://127.0.0.1:1", "model", None);
        let mut bad = request();
        bad.text = "<|plamo:tag|>".into();
        assert_eq!(
            backend.translate(&bad, &CancelToken::new()),
            Err(Error::BadInput)
        );
    }

    #[test]
    fn maps_timeout_and_connection_failure_to_sanitized_engine_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(100));
        });
        let backend = OpenAiBackend::with_timeout(
            &format!("http://{address}"),
            "model".into(),
            Some("secret".into()),
            Duration::from_millis(20),
        );
        let error = backend
            .translate(&request(), &CancelToken::new())
            .unwrap_err();
        assert!(matches!(error, Error::Server));
        assert!(!error.to_string().contains("secret"));
        server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let backend = OpenAiBackend::new(format!("http://{address}"), "model", None);
        assert!(matches!(
            backend.translate(&request(), &CancelToken::new()),
            Err(Error::Server)
        ));
    }

    #[test]
    fn the_request_deadline_also_covers_the_body() {
        let (url, partial, go, server) = serve_in_two_parts(100, b"{", b"");
        let backend =
            OpenAiBackend::with_timeout(&url, "model".into(), None, Duration::from_millis(300));
        let started = Instant::now();
        let client = thread::spawn(move || backend.translate(&request(), &CancelToken::new()));
        partial.recv().unwrap();
        let result = client.join().unwrap();
        let elapsed = started.elapsed();
        go.send(()).unwrap();
        server.join().unwrap();
        assert!(matches!(result, Err(Error::Server)));
        assert!(elapsed < Duration::from_secs(3), "took {elapsed:?}");
    }

    #[test]
    fn works_when_called_from_inside_a_tokio_runtime() {
        let (url, server) = serve("200 OK", reply("model", "訳"));
        let backend = OpenAiBackend::new(url, "model", None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(async { backend.translate(&request(), &CancelToken::new()) });
        assert_eq!(result.as_deref(), Ok("訳"));
        server.join().unwrap();
    }

    #[test]
    fn cancellation_before_request_uses_the_existing_cancel_error() {
        let backend = OpenAiBackend::new("http://127.0.0.1:1", "model", None);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            backend.translate(&request(), &cancel),
            Err(Error::Cancelled)
        );
    }

    #[test]
    fn cancellation_while_the_server_is_working_wins_over_its_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            let response = reply("model", "translation");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(), response
            )
            .unwrap();
        });
        let backend = OpenAiBackend::new(format!("http://{address}"), "model", None);
        let cancel = CancelToken::new();
        let cancelling = cancel.clone();
        let client = thread::spawn(move || backend.translate(&request(), &cancel));
        started_rx.recv().unwrap();
        cancelling.cancel();
        go_tx.send(()).unwrap();
        assert_eq!(client.join().unwrap(), Err(Error::Cancelled));
        server.join().unwrap();
    }

    /// Cancel after part of the body arrived, then let the server end the body
    /// with `rest`; the result is a cancellation whatever `rest` breaks.
    fn cancel_during_body(length: usize, rest: &'static [u8]) {
        let (url, partial, go, server) = serve_in_two_parts(length, b"{\"model\":\"", rest);
        let backend = OpenAiBackend::new(url, "model", None);
        let cancel = CancelToken::new();
        let cancelling = cancel.clone();
        let client = thread::spawn(move || backend.translate(&request(), &cancel));
        partial.recv().unwrap();
        cancelling.cancel();
        go.send(()).unwrap();
        assert_eq!(client.join().unwrap(), Err(Error::Cancelled));
        server.join().unwrap();
    }

    #[test]
    fn cancellation_during_a_truncated_response_wins_over_the_read_error() {
        cancel_during_body(100, b"");
    }

    #[test]
    fn cancellation_during_a_response_with_invalid_utf8_wins_over_the_parse_error() {
        cancel_during_body(13, b"\xff\"}");
    }

    #[test]
    fn joins_api_path_without_touching_host_or_query_components() {
        let host_named_v1 = OpenAiBackend::new("https://v1", "model", None);
        assert_eq!(
            host_named_v1.endpoint.as_deref(),
            Some("https://v1/v1/chat/completions")
        );

        let existing_v1 = OpenAiBackend::new("https://example.test/proxy/v1/", "model", None);
        assert_eq!(
            existing_v1.endpoint.as_deref(),
            Some("https://example.test/proxy/v1/chat/completions")
        );

        for rejected in [
            "https://example.test?probe=1",
            "ftp://example.test",
            "http://example.test",
        ] {
            let backend = OpenAiBackend::new(rejected, "model", None);
            assert_eq!(backend.endpoint, None);
            assert_eq!(
                backend.translate(&request(), &CancelToken::new()),
                Err(Error::Server)
            );
        }
    }

    #[test]
    fn an_external_translator_sends_every_model_to_its_server() {
        use crate::{ModelId, Translator};

        let (url, server) = serve("200 OK", reply("model", "訳 &amp; 文"));
        let connects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = connects.clone();
        let translator = Translator::external(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(OpenAiBackend::new(&url, "model", None))
        });
        // No file of this model is there, and losing it touches nothing.
        let mut asked = request();
        asked.model = Some(ModelId::Plamo31b);
        let (tx, rx) = mpsc::channel();
        translator
            .submit(asked, CancelToken::new(), move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        let (released_tx, released_rx) = mpsc::channel();
        translator.release_then(ModelId::Plamo31b, move || {
            let _ = released_tx.send(());
        });
        released_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // The shared clean-up of a result applies as for the local model.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap().as_deref(),
            Ok("訳 & 文")
        );
        server.join().unwrap();
        assert_eq!(connects.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn plain_http_is_only_for_this_computer() {
        for local in [
            "http://127.0.0.1:8080",
            "http://127.1.2.3/v1",
            "http://[::1]:8080",
            "https://translate.example",
            "https://192.0.2.1:8443/v1",
        ] {
            assert_eq!(check_server_url(local), Ok(()), "{local}");
        }
        for remote in [
            "http://translate.example",
            "http://192.168.1.10:8080",
            "http://[2001:db8::1]",
            "http://localhost.example",
            "http://localhost:8080",
            "http://LOCALHOST",
        ] {
            assert_eq!(
                check_server_url(remote),
                Err(ServerUrlError::Insecure),
                "{remote}"
            );
        }
        for invalid in [
            "",
            "127.0.0.1:8080",
            "file:///tmp/server",
            "https://user:pass@translate.example",
            "https://key@translate.example",
            "https://translate.example/#x",
            "https://translate.example/?x=1",
        ] {
            assert_eq!(
                check_server_url(invalid),
                Err(ServerUrlError::Invalid),
                "{invalid}"
            );
        }
    }
}

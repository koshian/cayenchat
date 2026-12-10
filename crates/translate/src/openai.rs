// SPDX-License-Identifier: MPL-2.0
//! OpenAI chat-completions backend for servers such as llama-server.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request as HttpRequest;
use hyper::body::Incoming;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};

use crate::{CancelToken, Error, MAX_INPUT_BYTES, MAX_OUTPUT_TOKENS, Request};

const RESPONSE_LIMIT: u64 = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const NEXT_PFML_TOKEN: &str = "<|plamo:";
type HttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// A configured OpenAI-compatible chat-completions backend.
///
/// `server_url` is the server root or its `/v1` API root. The optional API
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
        let endpoint = url::Url::parse(server_url.trim())
            .ok()
            .filter(|url| url.query().is_none() && url.fragment().is_none())
            .map(|mut url| {
                let path = url.path().trim_end_matches('/');
                let path = if path == "/v1" || path.ends_with("/v1") {
                    format!("{path}/chat/completions")
                } else {
                    format!("{path}/v1/chat/completions")
                };
                url.set_path(&path);
                url.to_string()
            });
        let client = HttpsConnectorBuilder::new()
            .with_native_roots()
            .ok()
            .map(|builder| {
                let connector = builder.https_or_http().enable_http1().build();
                Client::builder(TokioExecutor::new())
                    .pool_max_idle_per_host(0)
                    .build(connector)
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
    pub fn translate(&self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let endpoint = self.endpoint.as_deref().ok_or(Error::BadInput)?;
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| Error::Engine("could not reach the translation server".into()))?;
        validate(request)?;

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
            http_request = http_request.header("Authorization", format!("Bearer {api_key}"));
        }
        let request_body = serde_json::to_vec(&body)
            .map_err(|_| Error::Engine("could not encode translation request".into()))?;
        let http_request = http_request
            .body(Full::new(Bytes::from(request_body)))
            .map_err(|_| Error::BadInput)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Engine("could not reach the translation server".into()))?;
        let response = runtime
            .block_on(async {
                tokio::time::timeout(self.timeout, client.request(http_request)).await
            })
            .map_err(|_| transport_error(cancel))?
            .map_err(|_| transport_error(cancel))?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !response.status().is_success() {
            return Err(Error::Engine(
                "translation server rejected the request".into(),
            ));
        }
        let body = runtime.block_on(read_body(response.into_body(), RESPONSE_LIMIT));
        let body = match body {
            Ok(body) => body,
            Err(_) if cancel.is_cancelled() => return Err(Error::Cancelled),
            Err(_) => return Err(invalid_response()),
        };
        let body = String::from_utf8(body).map_err(|_| invalid_response())?;
        let value: Value = match serde_json::from_str(&body) {
            Ok(value) => value,
            Err(_) if cancel.is_cancelled() => return Err(Error::Cancelled),
            Err(_) => return Err(invalid_response()),
        };
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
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

fn transport_error(cancel: &CancelToken) -> Error {
    if cancel.is_cancelled() {
        Error::Cancelled
    } else {
        Error::Engine("could not reach the translation server".into())
    }
}

async fn read_body(mut body: Incoming, limit: u64) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    while let Some(frame) = tokio::time::timeout(BODY_TIMEOUT, body.frame())
        .await
        .map_err(|_| ())?
    {
        let frame = frame.map_err(|_| ())?;
        if let Ok(data) = frame.into_data() {
            if bytes.len() as u64 + data.len() as u64 > limit {
                return Err(());
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::*;
    use crate::Language;

    struct TraceCapture;

    static TRACE_OUTPUT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    static TRACE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl log::Log for TraceCapture {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Trace
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                use std::fmt::Write as _;
                let mut output = TRACE_OUTPUT.lock().unwrap();
                let _ = writeln!(output, "{}: {}", record.target(), record.args());
            }
        }

        fn flush(&self) {}
    }

    static TRACE_CAPTURE: TraceCapture = TraceCapture;

    fn capture_trace() -> std::sync::MutexGuard<'static, ()> {
        let guard = TRACE_TEST_LOCK.lock().unwrap();
        let _ = log::set_logger(&TRACE_CAPTURE);
        log::set_max_level(log::LevelFilter::Trace);
        TRACE_OUTPUT.lock().unwrap().clear();
        guard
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

    fn serve(response: &'static str) -> (String, thread::JoinHandle<(String, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let join = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (headers, body) = read_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(), response
            )
            .unwrap();
            (headers, serde_json::from_slice(&body).unwrap())
        });
        (format!("http://{address}"), join)
    }

    fn reply(model: &str, content: &str) -> String {
        json!({"model": model, "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": "stop"}]})
            .to_string()
    }

    #[test]
    fn sends_chat_template_fields_and_reads_assistant_translation() {
        let response = reply("plamo-translate", "こんにちは");
        let (url, server) = serve(Box::leak(response.into_boxed_str()));
        let backend = OpenAiBackend::new(url, "plamo-translate", None);
        assert_eq!(
            backend.translate(&request(), &CancelToken::new()).unwrap(),
            "こんにちは"
        );
        let (_, body) = server.join().unwrap();
        assert_eq!(body["messages"][0]["content"], "Hello");
        assert_eq!(body["chat_template_kwargs"]["source_lang"], "en");
        assert_eq!(body["chat_template_kwargs"]["target_lang"], "ja");
        assert_eq!(body["max_tokens"], MAX_OUTPUT_TOKENS);
    }

    #[test]
    fn sends_optional_credentials_without_exposing_them_in_errors() {
        let _trace_guard = capture_trace();
        let (url, server) = serve("not-json");
        let secret = "private-test-key";
        let backend = OpenAiBackend::new(url, "plamo-translate", Some(secret.into()));
        let error = backend
            .translate(&request(), &CancelToken::new())
            .unwrap_err();
        let (headers, _) = server.join().unwrap();
        assert!(headers.contains(&format!("Bearer {secret}")));
        assert!(!error.to_string().contains(secret));
        assert!(!TRACE_OUTPUT.lock().unwrap().contains(secret));
    }

    #[test]
    fn rejects_model_mismatch_and_reserved_tokens() {
        let response = reply("other-model", "こんにちは");
        let (url, server) = serve(Box::leak(response.into_boxed_str()));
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
        assert!(matches!(error, Error::Engine(_)));
        assert!(!error.to_string().contains("secret"));
        server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let backend = OpenAiBackend::new(format!("http://{address}"), "model", None);
        assert!(matches!(
            backend.translate(&request(), &CancelToken::new()),
            Err(Error::Engine(_))
        ));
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
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            started_tx.send(()).unwrap();
            thread::sleep(Duration::from_millis(50));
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
        assert_eq!(client.join().unwrap(), Err(Error::Cancelled));
        server.join().unwrap();
    }

    #[test]
    fn cancellation_during_a_truncated_response_wins_over_the_read_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (partial_tx, partial_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{")
                .unwrap();
            partial_tx.send(()).unwrap();
            thread::sleep(Duration::from_millis(50));
        });
        let backend = OpenAiBackend::new(format!("http://{address}"), "model", None);
        let cancel = CancelToken::new();
        let cancelling = cancel.clone();
        let client = thread::spawn(move || backend.translate(&request(), &cancel));
        partial_rx.recv().unwrap();
        cancelling.cancel();
        assert_eq!(client.join().unwrap(), Err(Error::Cancelled));
        server.join().unwrap();
    }

    #[test]
    fn joins_api_path_without_touching_host_or_query_components() {
        let host_named_v1 = OpenAiBackend::new("http://v1", "model", None);
        assert_eq!(
            host_named_v1.endpoint.as_deref(),
            Some("http://v1/v1/chat/completions")
        );

        let existing_v1 = OpenAiBackend::new("http://example.test/proxy/v1/", "model", None);
        assert_eq!(
            existing_v1.endpoint.as_deref(),
            Some("http://example.test/proxy/v1/chat/completions")
        );

        let with_query = OpenAiBackend::new("http://example.test?probe=1", "model", None);
        assert_eq!(
            with_query.translate(&request(), &CancelToken::new()),
            Err(Error::BadInput)
        );
    }
}

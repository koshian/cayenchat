// SPDX-License-Identifier: MPL-2.0
//! OpenAI chat-completions backend for servers such as llama-server.

use std::time::Duration;

use serde_json::{Value, json};

use crate::{CancelToken, Error, MAX_INPUT_BYTES, MAX_OUTPUT_TOKENS, Request};

const RESPONSE_LIMIT: u64 = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const NEXT_PFML_TOKEN: &str = "<|plamo:";

/// A configured OpenAI-compatible chat-completions backend.
///
/// `server_url` is the server root or its `/v1` API root. The optional API
/// key is sent only as a bearer authorization header and is never included in
/// errors. This type intentionally has no `Debug` implementation.
pub struct OpenAiBackend {
    endpoint: Option<String>,
    model: String,
    api_key: Option<String>,
    agent: ureq::Agent,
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
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(timeout))
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(concat!("CayenChat/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            endpoint,
            model,
            api_key,
            agent,
        }
    }

    /// Translate one request through `/v1/chat/completions`.
    pub fn translate(&self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let endpoint = self.endpoint.as_deref().ok_or(Error::BadInput)?;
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

        let mut call = self
            .agent
            .post(endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(api_key) = self.api_key.as_deref() {
            call = call.header("Authorization", &format!("Bearer {api_key}"));
        }
        let request_body = serde_json::to_vec(&body)
            .map_err(|_| Error::Engine("could not encode translation request".into()))?;
        let response = call
            .send(&request_body[..])
            .map_err(|error| transport_error(&error, cancel))?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !response.status().is_success() {
            return Err(Error::Engine(
                "translation server rejected the request".into(),
            ));
        }
        let body = response
            .into_body()
            .with_config()
            .limit(RESPONSE_LIMIT)
            .read_to_string();
        let body = match body {
            Ok(body) => body,
            Err(_) if cancel.is_cancelled() => return Err(Error::Cancelled),
            Err(_) => {
                return Err(Error::Engine(
                    "translation server returned an invalid response".into(),
                ));
            }
        };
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

fn transport_error(_: &ureq::Error, cancel: &CancelToken) -> Error {
    if cancel.is_cancelled() {
        Error::Cancelled
    } else {
        Error::Engine("could not reach the translation server".into())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::*;
    use crate::Language;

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
        let (url, server) = serve("not-json");
        let secret = "private-test-key";
        let backend = OpenAiBackend::new(url, "plamo-translate", Some(secret.into()));
        let error = backend
            .translate(&request(), &CancelToken::new())
            .unwrap_err();
        let (headers, _) = server.join().unwrap();
        assert!(headers.contains(&format!("Bearer {secret}")));
        assert!(!error.to_string().contains(secret));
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

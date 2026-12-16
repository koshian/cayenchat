// SPDX-License-Identifier: MPL-2.0
//! Local-only read API for the browser frontend.

use std::{
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock, mpsc as std_mpsc},
    thread::{self, JoinHandle},
};

use cayenchat_app::{AppState, ConnectionStatus};
use cayenchat_model::ConversationKind;
use http::{HeaderMap, Method, StatusCode, header};
use hyper::{Request, Response, service::service_fn};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc, oneshot},
};

const SNAPSHOT_PATH: &str = "/api/snapshot";
const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_NETWORKS: usize = 128;
const MAX_CONVERSATIONS: usize = 512;
const MAX_MEMBERS_PER_CONVERSATION: usize = 100;
const MAX_MEMBERS_TOTAL: usize = 2_048;
const MAX_MESSAGES_TOTAL: usize = 2_000;
const MAX_FIELD_BYTES: usize = 1_024;
const MAX_PROXY_ORIGINS: usize = 32;
const MAX_PROXY_ORIGINS_BYTES: usize = 8 * 1024;
const MAX_PROXY_ORIGIN_BYTES: usize = 256;
const SNAPSHOT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// A deliberately small projection of the shared application state.
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    networks: Vec<NetworkView>,
    conversations: Vec<ConversationView>,
}

#[derive(Clone, Debug, Serialize)]
struct NetworkView {
    id: u32,
    name: String,
    status: Option<StatusView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
enum StatusView {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

#[derive(Clone, Debug, Serialize)]
struct ConversationView {
    id: u32,
    network: u32,
    kind: &'static str,
    name: String,
    topic: String,
    members: Vec<String>,
    messages: Vec<MessageView>,
}

#[derive(Clone, Debug, Serialize)]
struct MessageView {
    time: String,
    sender: String,
    text: String,
    activity: bool,
    notice: bool,
    action: bool,
}

impl Snapshot {
    /// Copies display data only; credentials, paths, account metadata, native
    /// state, and protocol types have no representation in this projection.
    pub fn from_state(state: &AppState) -> Self {
        let networks = state
            .networks()
            .iter()
            .take(MAX_NETWORKS)
            .map(|network| NetworkView {
                id: network.id.0,
                name: bounded(&network.name),
                status: state.status(network.id).map(|status| match status {
                    ConnectionStatus::Connecting => StatusView::Connecting,
                    ConnectionStatus::SigningIn => StatusView::SigningIn,
                    ConnectionStatus::Online => StatusView::Online,
                    ConnectionStatus::Disconnected(reason) => {
                        StatusView::Disconnected(bounded(reason))
                    }
                }),
            })
            .collect();
        let mut remaining_messages = MAX_MESSAGES_TOTAL;
        let mut remaining_members = MAX_MEMBERS_TOTAL;
        let conversations = state
            .conversations()
            .iter()
            .take(MAX_CONVERSATIONS)
            .map(|conversation| {
                let messages = conversation
                    .messages
                    .iter()
                    .rev()
                    .take(remaining_messages)
                    .collect::<Vec<_>>();
                remaining_messages -= messages.len();
                let messages = messages
                    .into_iter()
                    .rev()
                    .map(|message| MessageView {
                        time: message.time.to_string(),
                        sender: bounded(&message.sender),
                        text: bounded(&message.text),
                        activity: message.activity,
                        notice: message.notice,
                        action: message.action,
                    })
                    .collect::<Vec<_>>();
                let member_count = MAX_MEMBERS_PER_CONVERSATION.min(remaining_members);
                remaining_members -= member_count;
                ConversationView {
                    id: conversation.id.0,
                    network: conversation.network.0,
                    kind: match &conversation.kind {
                        ConversationKind::Channel => "channel",
                        ConversationKind::Private { .. } => "private",
                    },
                    name: bounded(&conversation.name),
                    topic: bounded(&conversation.topic),
                    members: conversation
                        .members
                        .iter()
                        .take(member_count)
                        .map(|member| bounded(&member.label()))
                        .collect(),
                    messages,
                }
            })
            .collect();
        Self {
            networks,
            conversations,
        }
    }

    /// Encodes within the HTTP response size cap.
    pub fn encode(&self) -> Result<Arc<[u8]>, serde_json::Error> {
        let mut writer = BoundedWriter(Vec::new());
        serde_json::to_writer(&mut writer, self)?;
        Ok(writer.0.into())
    }
}

fn bounded(value: &str) -> String {
    if value.len() <= MAX_FIELD_BYTES {
        return value.to_owned();
    }
    let mut end = MAX_FIELD_BYTES - '…'.len_utf8();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &value[..end])
}

/// The UI-side receiver for on-demand snapshot requests.
pub struct SnapshotRequests(mpsc::Receiver<SnapshotReply>);

impl SnapshotRequests {
    pub async fn recv(&mut self) -> Option<SnapshotReply> {
        self.0.recv().await
    }
}

pub type SnapshotReply = oneshot::Sender<Result<Arc<[u8]>, ()>>;

/// A source for snapshots. Production asks the UI for each HTTP GET, while
/// tests can use a fixed snapshot without a GPUI executor.
#[derive(Clone, Default)]
pub struct SnapshotStore {
    latest: Arc<RwLock<Option<Arc<[u8]>>>>,
    requests: Option<mpsc::Sender<SnapshotReply>>,
}

impl SnapshotStore {
    pub fn requesting() -> (Self, SnapshotRequests) {
        let (sender, receiver) = mpsc::channel(4);
        (
            Self {
                latest: Arc::default(),
                requests: Some(sender),
            },
            SnapshotRequests(receiver),
        )
    }

    pub fn replace(&self, state: &AppState) -> Result<(), serde_json::Error> {
        let encoded = match Snapshot::from_state(state).encode() {
            Ok(encoded) => encoded,
            Err(error) => {
                *self
                    .latest
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                return Err(error);
            }
        };
        *self
            .latest
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(encoded);
        Ok(())
    }

    async fn get(&self) -> Option<Arc<[u8]>> {
        let Some(requests) = &self.requests else {
            return self
                .latest
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
        };
        let (reply, response) = oneshot::channel();
        tokio::time::timeout(SNAPSHOT_REQUEST_TIMEOUT, requests.send(reply))
            .await
            .ok()?
            .ok()?;
        tokio::time::timeout(SNAPSHOT_REQUEST_TIMEOUT, response)
            .await
            .ok()?
            .ok()?
            .ok()
    }
}

struct BoundedWriter(Vec<u8>);

impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::other("snapshot exceeds the response size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Runs an IPv4 loopback HTTP listener. Each allowlist entry is an exact
/// `http://host:port` origin configured by the user for a reverse proxy.
pub struct Server {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn bind(port: u16, store: SnapshotStore, allowed_origins: Vec<String>) -> io::Result<Self> {
        if allowed_origins.len() > MAX_PROXY_ORIGINS
            || allowed_origins
                .iter()
                .any(|origin| origin.len() > MAX_PROXY_ORIGIN_BYTES || !valid_proxy_origin(origin))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reverse proxy origins must be exact HTTP(S) origins",
            ));
        }
        let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
        let (stop_tx, stop_rx) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("cayenchat-webui-http".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Err(error) => {
                        let _ = ready_tx.send(Err(io::Error::other(error)));
                    }
                    Ok(runtime) => runtime.block_on(async move {
                        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
                        let listener = match TcpListener::bind(addr).await {
                            Ok(listener) => listener,
                            Err(error) => {
                                let _ = ready_tx.send(Err(error));
                                return;
                            }
                        };
                        let address = match listener.local_addr() {
                            Ok(address) => address,
                            Err(error) => {
                                let _ = ready_tx.send(Err(error));
                                return;
                            }
                        };
                        let _ = ready_tx.send(Ok(address));
                        let _ = accept_loop(listener, store, allowed_origins, stop_rx).await;
                    }),
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(address)) => Ok(Self {
                address,
                stop: Some(stop_tx),
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("HTTP listener stopped before binding"))
            }
        }
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn accept_loop(
    listener: TcpListener,
    store: SnapshotStore,
    allowed_origins: Vec<String>,
    mut stop: oneshot::Receiver<()>,
) -> io::Result<()> {
    let endpoint = listener.local_addr()?;
    let endpoint_host = endpoint.to_string();
    let endpoint_origin = format!("http://{endpoint_host}");
    let connections = Arc::new(Semaphore::new(16));
    loop {
        tokio::select! {
            _ = &mut stop => return Ok(()),
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let store = store.clone();
                let endpoint_host = endpoint_host.clone();
                let endpoint_origin = endpoint_origin.clone();
                let allowed_origins = allowed_origins.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let service = service_fn(move |request| {
                        let store = store.clone();
                        let endpoint_host = endpoint_host.clone();
                        let endpoint_origin = endpoint_origin.clone();
                        let allowed_origins = allowed_origins.clone();
                        async move {
                            Ok::<_, std::convert::Infallible>(
                                handle_request(
                                    request,
                                    &store,
                                    &endpoint_host,
                                    &endpoint_origin,
                                    &allowed_origins,
                                )
                                .await,
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
}

async fn handle_request<B>(
    request: Request<B>,
    store: &SnapshotStore,
    endpoint_host: &str,
    endpoint_origin: &str,
    allowed_origins: &[String],
) -> Response<http_body_util::Full<hyper::body::Bytes>> {
    let headers = request.headers();
    let host = exact_single_header(headers, header::HOST);
    let origin_headers = headers.get_all(header::ORIGIN);
    let origin_values: Vec<_> = origin_headers.iter().collect();
    let host_origin_ok = if origin_values.len() > 1 {
        false
    } else if let Some(origin) = origin_values.first().and_then(|value| value.to_str().ok()) {
        if origin == endpoint_origin {
            host == Some(endpoint_host)
        } else {
            allowed_origins
                .iter()
                .any(|allowed| allowed == origin && origin_authority(allowed) == host)
        }
    } else {
        host.is_some_and(|host| {
            host == endpoint_host
                || allowed_origins
                    .iter()
                    .any(|origin| origin_authority(origin) == Some(host))
        })
    };

    let (status, body) = if !host_origin_ok {
        (StatusCode::FORBIDDEN, "forbidden".as_bytes().to_vec())
    } else if request.method() != Method::GET {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            b"method not allowed".to_vec(),
        )
    } else if request.uri().path() != SNAPSHOT_PATH || request.uri().query().is_some() {
        (StatusCode::NOT_FOUND, b"not found".to_vec())
    } else {
        match store.get().await {
            Some(snapshot) => (StatusCode::OK, snapshot.to_vec()),
            None => (
                StatusCode::SERVICE_UNAVAILABLE,
                b"snapshot unavailable".to_vec(),
            ),
        }
    };

    let mut response = Response::new(http_body_util::Full::new(body.into()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        http::HeaderValue::from_static("nosniff"),
    );
    if status == StatusCode::OK {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json; charset=utf-8"),
        );
    }
    response
}

fn exact_single_header(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let values: Vec<_> = headers.get_all(name).iter().collect();
    (values.len() == 1)
        .then(|| values[0].to_str().ok())
        .flatten()
}

fn origin_authority(origin: &str) -> Option<&str> {
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))?;
    if authority.is_empty()
        || authority
            .chars()
            .any(|character| matches!(character, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    Some(authority)
}

/// Whether `origin` is an exact HTTP(S) origin with a host and no path,
/// query, fragment, or user information.
pub fn valid_proxy_origin(origin: &str) -> bool {
    let Some(authority) = origin_authority(origin) else {
        return false;
    };
    let Ok(authority) = authority.parse::<http::uri::Authority>() else {
        return false;
    };
    !authority.host().is_empty() && !authority.as_str().ends_with(':')
}

/// Parses and bounds the comma-separated reverse-proxy origin preference.
pub fn parse_proxy_origins(value: &str) -> Result<Vec<String>, String> {
    if value.len() > MAX_PROXY_ORIGINS_BYTES {
        return Err("reverse proxy origin list is too long".into());
    }
    let origins = value
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if origins.len() > MAX_PROXY_ORIGINS
        || origins
            .iter()
            .any(|origin| origin.len() > MAX_PROXY_ORIGIN_BYTES || !valid_proxy_origin(origin))
    {
        return Err("reverse proxy origins must be at most 32 exact HTTP(S) origins".into());
    }
    Ok(origins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_app::{Kind, NetworkConfig};
    use cayenchat_model::NetworkId;

    fn store() -> SnapshotStore {
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: NetworkId(1),
            name: "local test".into(),
            channels: vec!["#test".into()],
            name_rule: Default::default(),
        }]);
        state.append_channel_message(
            NetworkId(1),
            "#test",
            "alice",
            "hello",
            Kind::Message,
            cayenchat_model::Provenance::Live,
        );
        let store = SnapshotStore::default();
        store.replace(&state).unwrap();
        store
    }

    fn request(method: Method, host: &str, origin: Option<&str>, path: &str) -> Request<()> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        builder.body(()).unwrap()
    }

    fn run_request<B>(
        request: Request<B>,
        store: &SnapshotStore,
        endpoint_host: &str,
        endpoint_origin: &str,
        allowed_origins: &[String],
    ) -> Response<http_body_util::Full<hyper::body::Bytes>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handle_request(
                request,
                store,
                endpoint_host,
                endpoint_origin,
                allowed_origins,
            ))
    }

    #[test]
    fn accepted_snapshot_is_no_store_and_contains_only_the_projection() {
        let response = run_request(
            request(
                Method::GET,
                "127.0.0.1:1234",
                Some("http://127.0.0.1:1234"),
                SNAPSHOT_PATH,
            ),
            &store(),
            "127.0.0.1:1234",
            "http://127.0.0.1:1234",
            &[],
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[test]
    fn requesting_store_fetches_a_snapshot_on_demand() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (store, mut requests) = SnapshotStore::requesting();
            let responder = tokio::spawn(async move {
                let reply = requests.recv().await.unwrap();
                reply.send(Ok(Arc::from(&b"snapshot"[..]))).unwrap();
            });
            assert_eq!(&*store.get().await.unwrap(), b"snapshot");
            responder.await.unwrap();
        });
    }

    #[test]
    fn rejects_bad_hosts_origins_methods_and_paths() {
        let store = store();
        let call = |request| {
            run_request(
                request,
                &store,
                "127.0.0.1:1234",
                "http://127.0.0.1:1234",
                &[],
            )
        };
        assert_eq!(
            call(request(Method::GET, "example.test", None, SNAPSHOT_PATH)).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(request(
                Method::GET,
                "127.0.0.1:1234",
                Some("http://example.test"),
                SNAPSHOT_PATH
            ))
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(request(
                Method::GET,
                "127.0.0.1:1234",
                Some("http://proxy.example:8080"),
                SNAPSHOT_PATH
            ))
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(request(Method::POST, "127.0.0.1:1234", None, SNAPSHOT_PATH)).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            call(request(Method::GET, "127.0.0.1:1234", None, "/write")).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn only_explicit_reverse_proxy_origins_are_accepted() {
        let allowlist = vec!["http://chat.example.test:8080".to_owned()];
        let response = run_request(
            request(
                Method::GET,
                "chat.example.test:8080",
                Some("http://chat.example.test:8080"),
                SNAPSHOT_PATH,
            ),
            &store(),
            "127.0.0.1:1234",
            "http://127.0.0.1:1234",
            &allowlist,
        );
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn host_and_origin_must_match_each_other() {
        let allowlist = vec!["https://chat.example.test".to_owned()];
        let call = |host, origin| {
            run_request(
                request(Method::GET, host, Some(origin), SNAPSHOT_PATH),
                &store(),
                "127.0.0.1:1234",
                "http://127.0.0.1:1234",
                &allowlist,
            )
        };
        assert_eq!(
            call("127.0.0.1:1234", "https://chat.example.test").status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call("chat.example.test", "http://127.0.0.1:1234").status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call("chat.example.test", "https://chat.example.test").status(),
            StatusCode::OK
        );
    }

    #[test]
    fn proxy_origin_configuration_is_strict() {
        assert!(valid_proxy_origin("http://proxy.example:8080"));
        assert!(valid_proxy_origin("https://proxy.example"));
        assert!(!valid_proxy_origin("http://user@proxy.example:8080"));
        assert!(!valid_proxy_origin("http://proxy.example:"));
        assert!(!valid_proxy_origin("http://proxy.example:8080/path"));
        assert_eq!(
            parse_proxy_origins(" http://one.example:8080, https://two.example ").unwrap(),
            ["http://one.example:8080", "https://two.example"]
        );
        assert!(parse_proxy_origins(&"x".repeat(MAX_PROXY_ORIGINS_BYTES + 1)).is_err());
        let too_many = (0..=MAX_PROXY_ORIGINS)
            .map(|number| format!("http://proxy{number}.example"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_proxy_origins(&too_many).is_err());
    }

    #[test]
    fn server_binds_only_to_loopback() {
        let server = Server::bind(0, store(), vec![]).unwrap();
        assert!(server.address().ip().is_loopback());
        assert_ne!(server.address().port(), 0);
    }

    #[test]
    fn loopback_listener_serves_snapshot_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Duration;

        let server = Server::bind(0, store(), vec![]).unwrap();
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            stream,
            "GET {SNAPSHOT_PATH} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            server.address()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(
            response
                .to_ascii_lowercase()
                .contains("cache-control: no-store")
        );
        assert!(response.contains("hello"));
    }

    #[test]
    fn projection_does_not_serialize_server_configuration_or_credentials() {
        let json =
            String::from_utf8(store().latest.read().unwrap().clone().unwrap().to_vec()).unwrap();
        assert!(json.contains("hello"));
        assert!(!json.contains("password"));
        assert!(!json.contains("credential"));
        assert!(!json.contains("path"));
    }
}

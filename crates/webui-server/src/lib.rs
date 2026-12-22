// SPDX-License-Identifier: MPL-2.0
//! Local-only read API for the browser frontend: a snapshot and live
//! updates of the common stream.

mod assets;
mod deadline;
mod events;
mod origin;
mod snapshot;

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc,
    },
    thread::{self, JoinHandle},
};

use http::{HeaderMap, Method, StatusCode, header};
use hyper::{Request, Response, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc, oneshot},
};

use deadline::WriteDeadline;

pub use assets::Assets;
pub use events::{Batch, EventClient, EventFeed, EventOpen, EventRequests, event_channel};
pub use origin::{Origin, parse_proxy_origins};
pub use snapshot::{Capture, Selected, capture, poll, subscribe};

const SNAPSHOT_PATH: &str = "/api/snapshot";
const EVENTS_PATH: &str = "/api/events";
const SNAPSHOT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Live updates are batched: what arrives within this time of the first change
/// goes out together.
pub const UPDATE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// The UI-side receiver for snapshot requests, one per HTTP GET.
pub struct SnapshotRequests(mpsc::Receiver<SnapshotReply>);

impl SnapshotRequests {
    pub async fn recv(&mut self) -> Option<SnapshotReply> {
        self.0.recv().await
    }
}

pub type SnapshotReply = oneshot::Sender<Result<Arc<[u8]>, ()>>;
pub type ServerFailure = oneshot::Receiver<String>;

/// How the server asks the host for a snapshot; the host answers on the
/// thread that owns the state (see [`capture`]).
#[derive(Clone)]
pub struct SnapshotClient(mpsc::Sender<SnapshotReply>);

pub fn snapshot_channel() -> (SnapshotClient, SnapshotRequests) {
    let (sender, receiver) = mpsc::channel(4);
    (SnapshotClient(sender), SnapshotRequests(receiver))
}

impl SnapshotClient {
    async fn get(&self) -> Option<Arc<[u8]>> {
        let (reply, response) = oneshot::channel();
        tokio::time::timeout(SNAPSHOT_REQUEST_TIMEOUT, self.0.send(reply))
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

/// Runs HTTP listeners on the available loopback protocols. Besides those
/// endpoints it accepts `localhost` and configured reverse proxy origins.
pub struct Server {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    failure: Option<oneshot::Receiver<String>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Starts the service for the settings: the nonzero port, the reverse
    /// proxy origins (comma-separated) and, for a host that serves the browser
    /// screen itself, its files. The returned channels are the host's to
    /// answer.
    pub fn start(
        port: u16,
        proxy_origins: &str,
        assets: Option<Assets>,
    ) -> Result<(Self, SnapshotRequests, EventRequests), String> {
        if port == 0 {
            return Err("HTTP port must be between 1 and 65535".into());
        }
        let proxy_origins = parse_proxy_origins(proxy_origins)?;
        let (snapshots, snapshot_requests) = snapshot_channel();
        let (events, event_requests) = event_channel();
        let server = Self::listen(port, snapshots, events, proxy_origins, assets)
            .map_err(|error| error.to_string())?;
        Ok((server, snapshot_requests, event_requests))
    }

    pub fn bind(
        port: u16,
        snapshots: SnapshotClient,
        events: EventClient,
        proxy_origins: Vec<Origin>,
    ) -> io::Result<Self> {
        Self::listen(port, snapshots, events, proxy_origins, None)
    }

    fn listen(
        port: u16,
        snapshots: SnapshotClient,
        events: EventClient,
        proxy_origins: Vec<Origin>,
        assets: Option<Assets>,
    ) -> io::Result<Self> {
        let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
        let (stop_tx, stop_rx) = oneshot::channel();
        let (failure_tx, failure_rx) = oneshot::channel();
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
                        let (listeners, address) = match bind_loopbacks(port).await {
                            Ok(bound) => bound,
                            Err(error) => {
                                let _ = ready_tx.send(Err(error));
                                return;
                            }
                        };
                        let _ = ready_tx.send(Ok(address));
                        if let Err(error) = accept_loop(
                            listeners,
                            snapshots,
                            events,
                            proxy_origins,
                            assets.map(Arc::new),
                            stop_rx,
                        )
                        .await
                        {
                            let _ = failure_tx.send(error.to_string());
                        }
                    }),
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(address)) => Ok(Self {
                address,
                stop: Some(stop_tx),
                failure: Some(failure_rx),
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

    pub fn take_failure_receiver(&mut self) -> Option<ServerFailure> {
        self.failure.take()
    }
}

/// Binds both loopback addresses to one port. An address in use means a
/// different process may receive requests sent to that protocol, so it is a
/// startup error even when the other protocol was already bound. Only errors
/// identifying an unavailable address family are treated as unavailable.
async fn bind_loopbacks(port: u16) -> io::Result<(Vec<TcpListener>, SocketAddr)> {
    bind_loopbacks_with(port, TcpListener::bind).await
}

async fn bind_loopbacks_with<F, Fut>(
    port: u16,
    bind: F,
) -> io::Result<(Vec<TcpListener>, SocketAddr)>
where
    F: Fn(SocketAddr) -> Fut,
    Fut: std::future::Future<Output = io::Result<TcpListener>>,
{
    let mut listeners = Vec::with_capacity(2);
    let mut bound_port = port;
    let mut last_unavailable = None;
    let mut address = None;
    for ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        match bind(SocketAddr::new(ip, bound_port)).await {
            Ok(listener) => {
                let local_addr = listener.local_addr()?;
                bound_port = local_addr.port();
                address.get_or_insert(local_addr);
                listeners.push(listener);
            }
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
            Err(error) if protocol_unavailable(&error) => last_unavailable = Some(error),
            Err(error) => return Err(error),
        }
    }

    if listeners.is_empty() {
        Err(last_unavailable.unwrap_or_else(|| io::Error::other("no loopback listener bound")))
    } else {
        let address =
            address.ok_or_else(|| io::Error::other("bound listener has no local address"))?;
        Ok((listeners, address))
    }
}

fn protocol_unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
    ) || error.raw_os_error() == Some(address_family_not_supported_code())
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "solaris",
    target_os = "illumos"
))]
const fn address_family_not_supported_code() -> i32 {
    97
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
const fn address_family_not_supported_code() -> i32 {
    47
}

#[cfg(windows)]
const fn address_family_not_supported_code() -> i32 {
    10047
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "solaris",
    target_os = "illumos",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    windows
)))]
const fn address_family_not_supported_code() -> i32 {
    -1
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
    listeners: Vec<TcpListener>,
    snapshots: SnapshotClient,
    events: EventClient,
    proxy_origins: Vec<Origin>,
    assets: Option<Arc<Assets>>,
    mut stop: oneshot::Receiver<()>,
) -> io::Result<()> {
    let port = listeners[0].local_addr()?.port();
    let mut allowed = vec![
        Origin::parse(&format!("http://localhost:{port}"))
            .ok_or_else(|| io::Error::other("localhost has no origin"))?,
    ];
    for listener in &listeners {
        let endpoint = listener.local_addr()?;
        allowed.push(
            Origin::parse(&format!("http://{endpoint}"))
                .ok_or_else(|| io::Error::other("the loopback endpoint has no origin"))?,
        );
    }
    let allowed: Arc<[Origin]> = allowed.into_iter().chain(proxy_origins).collect();
    let connections = Arc::new(Semaphore::new(16));
    loop {
        tokio::select! {
            _ = &mut stop => return Ok(()),
            accepted = accept_from_any(&listeners) => {
                let (stream, _) = accepted?;
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let snapshots = snapshots.clone();
                let events = events.clone();
                let assets = assets.clone();
                let allowed = allowed.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    // Set once the connection carries a live stream, which
                    // has no deadline of its own (it ends with its peer).
                    let streaming = Arc::new(AtomicBool::new(false));
                    let service = service_fn({
                        let streaming = streaming.clone();
                        move |request| {
                            let snapshots = snapshots.clone();
                            let events = events.clone();
                            let assets = assets.clone();
                            let allowed = allowed.clone();
                            let streaming = streaming.clone();
                            async move {
                                let response =
                                    handle_request(
                                        request,
                                        &snapshots,
                                        &events,
                                        &allowed,
                                        assets.as_deref(),
                                    )
                                        .await;
                                // Streams, and files sent with `Connection: close`.
                                if response.headers().contains_key(header::CONNECTION)
                                    || response.headers().get(header::CONTENT_TYPE).is_some_and(
                                    |value| value == events::CONTENT_TYPE,
                                    )
                                {
                                    streaming.store(true, Ordering::Release);
                                }
                                Ok::<_, std::convert::Infallible>(response)
                            }
                        }
                    });
                    let mut builder = hyper::server::conn::http1::Builder::new();
                    builder
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(HEADER_READ_TIMEOUT);
                    // A peer that stops reading fails the write (deadline),
                    // so a stream ends with its peer or when it stalls.
                    let connection = builder
                        .serve_connection(TokioIo::new(WriteDeadline::new(stream)), service);
                    let mut connection = std::pin::pin!(connection);
                    tokio::select! {
                        _ = &mut connection => {}
                        _ = tokio::time::sleep(CONNECTION_TIMEOUT) => {
                            if streaming.load(Ordering::Acquire) {
                                let _ = connection.await;
                            }
                        }
                    }
                });
            }
        }
    }
}

async fn accept_from_any(
    listeners: &[TcpListener],
) -> io::Result<(tokio::net::TcpStream, SocketAddr)> {
    match listeners {
        [first] => first.accept().await,
        [first, second, ..] => tokio::select! {
            accepted = first.accept() => accepted,
            accepted = second.accept() => accepted,
        },
        [] => Err(io::Error::other("no loopback listener is bound")),
    }
}

/// Whether `Host`, an `Origin` if present, and the scheme and authority of an
/// absolute-form target (if the request has one) all name one allowed origin.
fn from_allowed_origin<B>(request: &Request<B>, allowed: &[Origin]) -> bool {
    let headers = request.headers();
    let Some(host) = exact_single_header(headers, header::HOST) else {
        return false;
    };
    let origin = match headers.get_all(header::ORIGIN).iter().collect::<Vec<_>>()[..] {
        [] => None,
        [value] => match value.to_str().ok().and_then(Origin::parse) {
            Some(origin) => Some(origin),
            None => return false,
        },
        _ => return false,
    };
    let target = match (request.uri().scheme_str(), request.uri().authority()) {
        (None, None) => None,
        (Some(scheme), Some(authority)) => {
            match Origin::from_scheme_and_authority(scheme, authority.as_str()) {
                Some(target) => Some(target),
                None => return false,
            }
        }
        _ => return false,
    };
    allowed.iter().any(|allowed| {
        allowed.same_scheme_authority(host).as_ref() == Some(allowed)
            && origin.as_ref().is_none_or(|origin| origin == allowed)
            && target.as_ref().is_none_or(|target| target == allowed)
    })
}

type Body = http_body_util::combinators::BoxBody<hyper::body::Bytes, std::convert::Infallible>;

async fn handle_request<B>(
    request: Request<B>,
    snapshots: &SnapshotClient,
    events: &EventClient,
    allowed: &[Origin],
    assets: Option<&Assets>,
) -> Response<Body> {
    let (status, body) = if !from_allowed_origin(&request, allowed) {
        (StatusCode::FORBIDDEN, "forbidden".as_bytes().to_vec())
    } else if request.method() != Method::GET {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            b"method not allowed".to_vec(),
        )
    } else if let Some((content_type, bytes)) = assets
        .filter(|_| request.uri().query().is_none())
        .and_then(|assets| assets.get(request.uri().path()))
    {
        let mut response = finish(StatusCode::OK, Some(content_type), full(bytes));
        // A large file may take longer than a request is allowed to; the
        // connection ends with it, so no idle peer keeps its slot.
        response
            .headers_mut()
            .insert(header::CONNECTION, http::HeaderValue::from_static("close"));
        return response;
    } else if request.uri().path() == EVENTS_PATH
        // Only the live stream takes a query, and only a well-formed one.
        && let selected = request.uri().query().map(Selected::from_query)
        && selected != Some(None)
    {
        return match events.open(selected.flatten()).await {
            Some(stream) => finish(
                StatusCode::OK,
                Some(events::CONTENT_TYPE),
                http_body_util::BodyExt::boxed(stream),
            ),
            None => finish(
                StatusCode::SERVICE_UNAVAILABLE,
                None,
                full(b"live updates unavailable".to_vec()),
            ),
        };
    } else if request.uri().path() == SNAPSHOT_PATH && request.uri().query().is_none() {
        match snapshots.get().await {
            Some(snapshot) => (StatusCode::OK, snapshot.to_vec()),
            None => (
                StatusCode::SERVICE_UNAVAILABLE,
                b"snapshot unavailable".to_vec(),
            ),
        }
    } else {
        (StatusCode::NOT_FOUND, b"not found".to_vec())
    };

    let content_type = (status == StatusCode::OK).then_some("application/json; charset=utf-8");
    finish(status, content_type, full(body))
}

fn full(body: impl Into<hyper::body::Bytes>) -> Body {
    http_body_util::BodyExt::boxed(http_body_util::Full::new(body.into()))
}

fn finish(status: StatusCode, content_type: Option<&'static str>, body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        http::HeaderValue::from_static("nosniff"),
    );
    if let Some(content_type) = content_type {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            http::HeaderValue::from_static(content_type),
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

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_app::{AppState, Kind, NetworkConfig};
    use cayenchat_model::{Member, NetworkId, Provenance};

    const ENDPOINT: &str = "127.0.0.1:1234";
    const LABEL: &str = "Public label";

    fn state() -> AppState {
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: NetworkId(1),
            name: "private.server.invalid".into(),
            channels: vec!["#test".into()],
            name_rule: Default::default(),
        }]);
        state.append_channel_message(
            NetworkId(1),
            "#test",
            "alice",
            "hello",
            Kind::Message,
            Provenance::Live,
        );
        state
    }

    /// Answers requests the way the host does: capture on the state's own
    /// thread, encode elsewhere.
    fn client(mut state: AppState) -> SnapshotClient {
        let (client, mut requests) = snapshot_channel();
        thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async move {
                    while let Some(reply) = requests.recv().await {
                        let encoded = capture(&mut state, |_| LABEL.to_owned())
                            .map(|capture| capture.encode().map_err(|_| ()))
                            .unwrap_or(Err(()));
                        let _ = reply.send(encoded);
                    }
                })
        });
        client
    }

    fn allowed(proxies: &[&str]) -> Vec<Origin> {
        std::iter::once(Origin::parse(&format!("http://{ENDPOINT}")).unwrap())
            .chain(proxies.iter().map(|origin| Origin::parse(origin).unwrap()))
            .collect()
    }

    fn request(method: Method, host: &str, origin: Option<&str>, uri: &str) -> Request<()> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, host);
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        builder.body(()).unwrap()
    }

    fn status(request: Request<()>, proxies: &[&str]) -> StatusCode {
        run(request, &client(state()), proxies).status()
    }

    fn run(request: Request<()>, client: &SnapshotClient, proxies: &[&str]) -> Response<Body> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handle_request(
                request,
                client,
                &event_channel().0,
                &allowed(proxies),
                None,
            ))
    }

    fn get(host: &str, origin: Option<&str>) -> Request<()> {
        request(Method::GET, host, origin, SNAPSHOT_PATH)
    }

    #[test]
    fn accepted_snapshot_is_no_store_without_cors() {
        let response = run(
            get(ENDPOINT, Some("http://127.0.0.1:1234")),
            &client(state()),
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
    fn rejects_bad_hosts_origins_methods_and_paths() {
        assert_eq!(
            status(get("example.test", None), &[]),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(get(ENDPOINT, Some("http://example.test")), &[]),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(get(ENDPOINT, Some("http://proxy.example:8080")), &[]),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(get(ENDPOINT, Some("null")), &[]),
            StatusCode::FORBIDDEN
        );
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert_eq!(
                status(request(method.clone(), ENDPOINT, None, SNAPSHOT_PATH), &[]),
                StatusCode::METHOD_NOT_ALLOWED
            );
            assert_eq!(
                status(request(method, ENDPOINT, None, EVENTS_PATH), &[]),
                StatusCode::METHOD_NOT_ALLOWED
            );
        }
        assert_eq!(
            status(request(Method::GET, ENDPOINT, None, "/write"), &[]),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn host_origin_and_absolute_target_must_name_one_allowed_origin() {
        let proxies = [
            "https://chat.example.test",
            "http://other.example.test:8080",
        ];
        // (host, origin, target, allowed)
        let cases: &[(&str, Option<&str>, &str, bool)] = &[
            (ENDPOINT, None, SNAPSHOT_PATH, true),
            (ENDPOINT, Some("http://127.0.0.1:1234"), SNAPSHOT_PATH, true),
            ("chat.example.test", None, SNAPSHOT_PATH, true),
            (
                "CHAT.example.test:443",
                Some("https://chat.example.test"),
                SNAPSHOT_PATH,
                true,
            ),
            (
                "other.example.test:8080",
                Some("http://other.example.test:8080"),
                SNAPSHOT_PATH,
                true,
            ),
            // Host and Origin name different allowed origins.
            (
                ENDPOINT,
                Some("https://chat.example.test"),
                SNAPSHOT_PATH,
                false,
            ),
            (
                "chat.example.test",
                Some("http://127.0.0.1:1234"),
                SNAPSHOT_PATH,
                false,
            ),
            // The same host and port under another scheme.
            (
                "chat.example.test",
                Some("http://chat.example.test"),
                SNAPSHOT_PATH,
                false,
            ),
            ("chat.example.test:80", None, SNAPSHOT_PATH, false),
            // Absolute-form targets.
            (ENDPOINT, None, "http://127.0.0.1:1234/api/snapshot", true),
            (
                "chat.example.test",
                Some("https://chat.example.test"),
                "https://chat.example.test/api/snapshot",
                true,
            ),
            (
                "chat.example.test",
                Some("https://chat.example.test"),
                "http://chat.example.test/api/snapshot",
                false,
            ),
            (
                "chat.example.test",
                None,
                "https://chat.example.test:8443/api/snapshot",
                false,
            ),
            (ENDPOINT, None, "http://other.example/api/snapshot", false),
            // Malformed authorities, wherever they are.
            ("user@127.0.0.1:1234", None, SNAPSHOT_PATH, false),
            ("127.0.0.1:bad", None, SNAPSHOT_PATH, false),
            ("127.0.0.1:+1234", None, SNAPSHOT_PATH, false),
            ("127.0.0.1:", None, SNAPSHOT_PATH, false),
            (
                ENDPOINT,
                None,
                "http://user@127.0.0.1:1234/api/snapshot",
                false,
            ),
            (
                ENDPOINT,
                Some("http://user@127.0.0.1:1234"),
                SNAPSHOT_PATH,
                false,
            ),
        ];
        for (host, origin, target, expected) in cases {
            let got =
                status(request(Method::GET, host, *origin, target), &proxies) == StatusCode::OK;
            assert_eq!(got, *expected, "{host} {origin:?} {target}");
        }
    }

    #[test]
    fn localhost_and_loopback_addresses_are_separate_origins() {
        let allowed = [
            Origin::parse("http://localhost:1234").unwrap(),
            Origin::parse("http://127.0.0.1:1234").unwrap(),
            Origin::parse("http://[::1]:1234").unwrap(),
        ];
        for host in ["localhost:1234", "127.0.0.1:1234", "[::1]:1234"] {
            let origin = format!("http://{}", host);
            assert!(
                from_allowed_origin(&get(host, Some(&origin)), &allowed),
                "{host}"
            );
        }
        assert!(!from_allowed_origin(
            &get("localhost:1234", Some("http://127.0.0.1:1234")),
            &allowed
        ));
    }

    #[test]
    fn default_ports_may_be_omitted() {
        let call = |host, origin, port: &str| {
            let allowed = vec![Origin::parse(&format!("http://127.0.0.1{port}")).unwrap()];
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(handle_request(
                    get(host, Some(origin)),
                    &client(state()),
                    &event_channel().0,
                    &allowed,
                    None,
                ))
                .status()
        };
        for port in ["", ":80"] {
            assert_eq!(call("127.0.0.1", "http://127.0.0.1", port), StatusCode::OK);
            assert_eq!(
                call("127.0.0.1:80", "http://127.0.0.1:80", port),
                StatusCode::OK
            );
        }
    }

    #[test]
    fn duplicate_and_unreadable_headers_are_refused() {
        let mut duplicate = get(ENDPOINT, Some("http://127.0.0.1:1234"));
        duplicate.headers_mut().append(
            header::ORIGIN,
            http::HeaderValue::from_static("http://127.0.0.1:1234"),
        );
        assert_eq!(status(duplicate, &[]), StatusCode::FORBIDDEN);

        let mut unreadable = get(ENDPOINT, None);
        unreadable.headers_mut().append(
            header::ORIGIN,
            http::HeaderValue::from_bytes(b"http://bad\xff").unwrap(),
        );
        assert_eq!(status(unreadable, &[]), StatusCode::FORBIDDEN);

        let mut two_hosts = get(ENDPOINT, None);
        two_hosts
            .headers_mut()
            .append(header::HOST, http::HeaderValue::from_static(ENDPOINT));
        assert_eq!(status(two_hosts, &[]), StatusCode::FORBIDDEN);
    }

    #[test]
    fn server_binds_only_to_loopback() {
        let server = Server::bind(0, client(state()), event_channel().0, vec![]).unwrap();
        assert!(server.address().ip().is_loopback());
        assert_ne!(server.address().port(), 0);
        let port = server.address().port();
        if std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            assert!(std::net::TcpStream::connect((Ipv6Addr::LOCALHOST, port)).is_ok());
        }
    }

    #[test]
    fn address_family_not_supported_is_the_only_uncategorized_error_skipped() {
        let error = io::Error::from_raw_os_error(address_family_not_supported_code());
        assert!(protocol_unavailable(&error));
        assert!(!protocol_unavailable(&io::Error::from(
            io::ErrorKind::AddrInUse
        )));
        assert!(!protocol_unavailable(&io::Error::from_raw_os_error(
            address_family_not_supported_code() + 1
        )));
    }

    #[test]
    fn binding_continues_when_one_loopback_family_is_not_supported() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut verified = 0;
        for unavailable in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            let result = runtime.block_on(bind_loopbacks_with(0, move |address| async move {
                if address.ip() == unavailable {
                    Err(io::Error::from_raw_os_error(
                        address_family_not_supported_code(),
                    ))
                } else {
                    TcpListener::bind(address).await
                }
            }));
            let (listeners, address) = match result {
                Ok(bound) => bound,
                Err(error) if protocol_unavailable(&error) => {
                    // Some CI hosts disable the family that this case needs to keep.
                    continue;
                }
                Err(error) => panic!("unexpected bind error: {error}"),
            };
            assert_eq!(listeners.len(), 1);
            assert_ne!(address.ip(), unavailable);
            assert!(std::net::TcpStream::connect(address).is_ok());
            verified += 1;
        }
        assert!(
            verified > 0,
            "no loopback protocol was available for the test"
        );
    }

    #[test]
    fn binding_fails_when_both_loopback_families_are_not_supported() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(bind_loopbacks_with(0, |_| async {
            Err(io::Error::from_raw_os_error(
                address_family_not_supported_code(),
            ))
        }));
        assert!(result.is_err());
    }

    #[test]
    fn an_ipv6_conflict_fails_and_releases_the_ipv4_listener() {
        let Ok(ipv6) = std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) else {
            return;
        };
        let port = ipv6.local_addr().unwrap().port();
        let Ok(ipv4_probe) = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)) else {
            return;
        };
        drop(ipv4_probe);
        assert!(Server::bind(port, client(state()), event_channel().0, vec![]).is_err());
        assert!(std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }

    #[test]
    fn loopback_listener_serves_snapshot_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Duration;

        let server = Server::bind(0, client(state()), event_channel().0, vec![]).unwrap();
        let port = server.address().port();
        let endpoint = if server.address().ip().is_ipv4() {
            format!("127.0.0.1:{port}")
        } else {
            format!("[::1]:{port}")
        };
        let mut addresses = vec![
            (server.address(), endpoint),
            (server.address(), format!("localhost:{port}")),
        ];
        if server.address().ip().is_ipv4()
            && std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok()
        {
            addresses.push((
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
                format!("[::1]:{port}"),
            ));
        } else if server.address().ip().is_ipv6()
            && std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).is_ok()
        {
            addresses.push((
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
                format!("127.0.0.1:{port}"),
            ));
        }
        for (address, host) in addresses {
            let mut stream = TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            write!(
                stream,
                "GET {SNAPSHOT_PATH} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200 OK"), "{host}");
            assert!(
                response
                    .to_ascii_lowercase()
                    .contains("cache-control: no-store")
            );
            assert!(response.contains("hello"));
        }
    }

    #[test]
    fn incomplete_headers_release_the_connection_slot_after_the_read_deadline() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Duration;

        let server = Server::bind(0, client(state()), event_channel().0, vec![]).unwrap();
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream
            .set_read_timeout(Some(HEADER_READ_TIMEOUT + Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "GET {SNAPSHOT_PATH} HTTP/1.1\r\nHost: {}\r\nX-Incomplete: ",
            server.address()
        )
        .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(!response.starts_with(b"HTTP/1.1 200 OK"));
    }

    fn body(state: AppState) -> serde_json::Value {
        let response = run(get(ENDPOINT, None), &client(state), &[]);
        let bytes = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(http_body_util::BodyExt::collect(response.into_body()))
            .unwrap()
            .to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn body_is_the_subscription_sync_with_a_public_network_name() {
        let mut state = state();
        state.set_members(NetworkId(1), "#test", vec![Member::plain("visible")]);
        let json = body(state);
        assert_eq!(json["networks"][0]["name"], LABEL);
        assert_eq!(json["conversations"][0]["name"], "#test");
        assert_eq!(
            json["conversations"][0]["members"][0]["nickname"],
            "visible"
        );
        assert_eq!(json["conversations"][0]["messages"][0]["text"], "hello");
        assert_eq!(json["omitted"]["conversations"], 0);
        let text = json.to_string();
        assert!(!text.contains("private.server.invalid"));
        for secret in ["password", "credential", "path"] {
            assert!(!text.contains(secret), "{secret}");
        }
    }

    #[test]
    fn every_conversation_has_its_network_in_the_body() {
        let networks: Vec<_> = (1..=150)
            .map(|id| NetworkConfig {
                id: NetworkId(id),
                name: format!("host{id}.invalid"),
                channels: vec![format!("#c{id}")],
                name_rule: Default::default(),
            })
            .collect();
        let json = body(AppState::with_networks(networks));
        let ids: Vec<_> = json["networks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|network| network["id"].clone())
            .collect();
        let conversations = json["conversations"].as_array().unwrap();
        assert_eq!(conversations.len(), 150);
        assert!(
            conversations
                .iter()
                .all(|conversation| ids.contains(&conversation["network"]))
        );
    }

    #[test]
    fn only_the_first_conversations_carry_members_and_lines() {
        let channels: Vec<_> = (0..20).map(|index| format!("#{index}")).collect();
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: NetworkId(1),
            name: "x.invalid".into(),
            channels,
            name_rule: Default::default(),
        }]);
        for channel in ["#0", "#19"] {
            state.append_channel_message(
                NetworkId(1),
                channel,
                "sender",
                "row",
                Kind::Message,
                Provenance::Live,
            );
        }
        let json = body(state);
        let conversations = json["conversations"].as_array().unwrap();
        let with_lines = |name: &str| {
            conversations
                .iter()
                .find(|conversation| conversation["name"] == name)
                .unwrap()["messages"]
                .clone()
        };
        assert_eq!(with_lines("#0").as_array().unwrap().len(), 1);
        assert!(with_lines("#19").is_null());
        assert_eq!(json["omitted"]["detail"], 0);
    }
}

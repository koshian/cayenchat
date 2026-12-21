// SPDX-License-Identifier: MPL-2.0
//! One connection carries one ordered subscription. Only the receiving
//! screen applies the records. The HTTP thread has no chat state.

use std::{convert::Infallible, pin::Pin, sync::Arc, task::Poll, time::Duration};

use cayenchat_app::stream::{Item, MAX_SYNC_BYTES, SubscriptionId, Wake, wire};
use hyper::body::{Body, Bytes, Frame};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use crate::snapshot::Selected;

/// Live streams open at once. The state allows eight subscriptions in all;
/// the rest stay free for `GET /api/snapshot`.
const MAX_STREAMS: usize = 4;
/// Batches the host may have waiting for the HTTP thread.
const FEED_BATCHES: usize = 4;
/// Frames waiting for the socket.
const OUTPUT_FRAMES: usize = 2;
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const KEEP_ALIVE: Duration = Duration::from_secs(20);
pub(crate) const CONTENT_TYPE: &str = "application/octet-stream";

/// What one poll of a subscription gave: its items, oldest first.
pub struct Batch {
    pub subscription: SubscriptionId,
    pub items: Vec<Item>,
}

/// The host's end of one connection. Dropping it closes the connection;
/// the connection closing is seen by [`EventFeed::news`] and
/// [`EventFeed::send`].
pub struct EventFeed {
    batches: mpsc::Sender<Batch>,
    news: Arc<Notify>,
}

impl EventFeed {
    /// For `AppState::watch_subscription`: signals [`EventFeed::news`].
    pub fn waker(&self) -> Wake {
        let news = self.news.clone();
        Arc::new(move || news.notify_one())
    }

    /// Waits until the subscription has news (or the connection is gone,
    /// `false`). Several signals count as one.
    pub async fn news(&self) -> bool {
        tokio::select! {
            _ = self.news.notified() => true,
            _ = self.batches.closed() => false,
        }
    }

    /// Hands over items, in order. `false` when the connection is gone.
    /// A peer that stops reading loses its connection after the write
    /// timeout, which fails a send that waits for it. This uses
    /// no timer, so the host may run it outside a Tokio runtime.
    pub async fn send(&self, batch: Batch) -> bool {
        self.batches.send(batch).await.is_ok()
    }
}

/// A request to open a subscription: the host answers whether it did.
pub struct EventOpen {
    selected: Option<Selected>,
    feed: EventFeed,
    reply: oneshot::Sender<bool>,
}

impl EventOpen {
    pub fn feed(&self) -> &EventFeed {
        &self.feed
    }

    /// For [`subscribe`](crate::subscribe).
    pub fn selected(&self) -> Option<&Selected> {
        self.selected.as_ref()
    }

    /// Accepts the connection (its first batch is already in the feed) or
    /// refuses it.
    pub fn respond(self, opened: bool) -> EventFeed {
        let _ = self.reply.send(opened);
        self.feed
    }
}

pub struct EventRequests(mpsc::Receiver<EventOpen>);

impl EventRequests {
    pub async fn recv(&mut self) -> Option<EventOpen> {
        self.0.recv().await
    }
}

/// How the server asks the host for a live subscription.
#[derive(Clone)]
pub struct EventClient {
    requests: mpsc::Sender<EventOpen>,
    slots: Arc<Semaphore>,
}

pub fn event_channel() -> (EventClient, EventRequests) {
    let (sender, receiver) = mpsc::channel(4);
    (
        EventClient {
            requests: sender,
            slots: Arc::new(Semaphore::new(MAX_STREAMS)),
        },
        EventRequests(receiver),
    )
}

impl EventClient {
    /// The body of a new stream, or `None` when all slots are taken or the
    /// host did not open a subscription in time.
    pub(crate) async fn open(&self, selected: Option<Selected>) -> Option<EventBody> {
        let slot = self.slots.clone().try_acquire_owned().ok()?;
        let (batches, feed) = mpsc::channel(FEED_BATCHES);
        let (reply, response) = oneshot::channel();
        let open = EventOpen {
            selected,
            feed: EventFeed {
                batches,
                news: Arc::new(Notify::new()),
            },
            reply,
        };
        tokio::time::timeout(OPEN_TIMEOUT, self.requests.send(open))
            .await
            .ok()?
            .ok()?;
        tokio::time::timeout(OPEN_TIMEOUT, response)
            .await
            .ok()?
            .ok()
            .filter(|opened| *opened)?;
        let (frames, body) = mpsc::channel(OUTPUT_FRAMES);
        tokio::spawn(pump(feed, frames, slot));
        Some(EventBody(body))
    }
}

/// The response body: frames as the pump writes them. Dropped with the
/// connection, which ends the pump.
pub(crate) struct EventBody(mpsc::Receiver<Bytes>);

impl Body for EventBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|frame| frame.map(|bytes| Ok(Frame::data(bytes))))
    }
}

/// Queues a frame for the socket. A peer that stops reading ends its
/// connection (`WriteDeadline`), which closes the queue and fails this.
async fn write(frames: &mpsc::Sender<Bytes>, bytes: Bytes) -> bool {
    frames.send(bytes).await.is_ok()
}

/// A frame contains whole CBOR records, independent of HTTP chunks.
/// Zero is a keep-alive. A permanently unencodable item ends the stream
/// with an explicit error instead of triggering an endless reconnect.
async fn pump(
    mut feed: mpsc::Receiver<Batch>,
    frames: mpsc::Sender<Bytes>,
    _slot: OwnedSemaphorePermit,
) {
    let mut subscription = None;
    let mut keep_alive = tokio::time::interval(KEEP_ALIVE);
    keep_alive.tick().await;
    loop {
        tokio::select! {
            batch = feed.recv() => {
                let Some(batch) = batch else { return };
                if *subscription.get_or_insert(batch.subscription) != batch.subscription {
                    return;
                }
                if !send_batch(&frames, batch, MAX_SYNC_BYTES).await { return; }
            }
            _ = keep_alive.tick() => {
                if !write(&frames, Bytes::from_static(&[0; 4])).await { return; }
            }
            _ = frames.closed() => return,
        }
    }
}

async fn send_batch(frames: &mpsc::Sender<Bytes>, batch: Batch, limit: usize) -> bool {
    let mut frame = vec![0; 4];
    for item in batch.items {
        if matches!(&item, Item::SyncBegin(id) if *id != batch.subscription) {
            return false;
        }
        let start = frame.len();
        if wire::append(&item, &mut frame).is_err() || frame.len() - start > limit {
            write(frames, Bytes::from_static(&[255; 4])).await;
            return false;
        }
        if frame.len() - 4 > limit {
            let mut next = vec![0; 4];
            next.extend_from_slice(&frame[start..]);
            frame.truncate(start);
            if !send_frame(frames, frame).await {
                return false;
            }
            frame = next;
        }
    }
    frame.len() == 4 || send_frame(frames, frame).await
}

async fn send_frame(frames: &mpsc::Sender<Bytes>, mut frame: Vec<u8>) -> bool {
    let size = (frame.len() - 4) as u32;
    frame[..4].copy_from_slice(&size.to_be_bytes());
    write(frames, frame.into()).await
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };

    use cayenchat_app::{
        AppState, ChatState, ConnectionStatus, Kind, MessageMeta, NetworkConfig, Unread,
        stream::ChatStateSync,
        stream::{MAX_DETAIL_CONVERSATIONS, MAX_QUEUED_CHANGES},
    };
    use cayenchat_model::{
        ConversationId, NativeMessageId, NetworkId, Provenance, ServicesAccount,
    };

    use super::*;
    use crate::{Server, poll, snapshot_channel, subscribe};

    const NETWORK: NetworkId = NetworkId(1);
    const LABEL: &str = "Public label";

    type Job = Box<dyn FnOnce(&mut AppState) + Send>;

    /// The host side the way the desktop runs it: the state on one thread,
    /// one task per live connection that waits for news, polls and hands
    /// the items over, and ends the subscription when the connection goes.
    struct Host {
        jobs: mpsc::UnboundedSender<Job>,
        open: Arc<AtomicUsize>,
    }

    impl Host {
        fn start(state: AppState) -> (Self, EventClient) {
            let (client, mut requests) = event_channel();
            let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
            let open = Arc::new(AtomicUsize::new(0));
            let counted = open.clone();
            thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let local = tokio::task::LocalSet::new();
                local.block_on(&runtime, async move {
                    let state = Rc::new(RefCell::new(state));
                    let mut serving = true;
                    loop {
                        tokio::select! {
                            request = requests.recv(), if serving => {
                                // The server may stop while connections are
                                // still being cleaned up here.
                                let Some(request) = request else {
                                    serving = false;
                                    continue;
                                };
                                tokio::task::spawn_local(serve(
                                    state.clone(),
                                    request,
                                    counted.clone(),
                                ));
                            }
                            job = queue.recv() => {
                                let Some(job) = job else { break };
                                job(&mut state.borrow_mut());
                            }
                        }
                    }
                });
            });
            (Self { jobs, open }, client)
        }

        fn run(&self, job: impl FnOnce(&mut AppState) + Send + 'static) {
            self.jobs.send(Box::new(job)).unwrap();
        }
    }

    async fn serve(state: Rc<RefCell<AppState>>, request: EventOpen, open: Arc<AtomicUsize>) {
        let label = |_| LABEL.to_owned();
        let subscription = {
            let mut state = state.borrow_mut();
            let Some(id) = subscribe(&mut state, request.selected()) else {
                request.respond(false);
                return;
            };
            state.watch_subscription(id, request.feed().waker());
            id
        };
        let items = poll(&mut state.borrow_mut(), subscription, label).unwrap();
        request
            .feed()
            .send(Batch {
                subscription,
                items,
            })
            .await;
        let feed = request.respond(true);
        open.fetch_add(1, Ordering::SeqCst);
        while feed.news().await {
            let Some(items) = poll(&mut state.borrow_mut(), subscription, label) else {
                break;
            };
            if !items.is_empty()
                && !feed
                    .send(Batch {
                        subscription,
                        items,
                    })
                    .await
            {
                break;
            }
        }
        state.borrow_mut().unsubscribe(subscription);
        open.fetch_sub(1, Ordering::SeqCst);
    }

    fn state() -> AppState {
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: NETWORK,
            name: "private.server.invalid".into(),
            channels: vec!["#test".into()],
            name_rule: Default::default(),
        }]);
        say(&mut state, "hello");
        state
    }

    fn say(state: &mut AppState, text: &str) {
        state.append_channel_message(
            NETWORK,
            "#test",
            "alice",
            text,
            Kind::Message,
            Provenance::Live,
        );
    }

    struct Stream {
        reader: BufReader<TcpStream>,
        chat: ChatState,
        sync: ChatStateSync,
        headers_read: bool,
        payload: Vec<u8>,
    }

    impl Stream {
        fn connect(server: &Server) -> Self {
            Self::get(server, "/api/events")
        }

        fn get(server: &Server, target: &str) -> Self {
            let stream = TcpStream::connect(server.address()).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut stream = Self {
                reader: BufReader::new(stream),
                chat: ChatState::default(),
                sync: ChatStateSync::default(),
                headers_read: false,
                payload: Vec::new(),
            };
            write!(
                stream.reader.get_mut(),
                "GET {target} HTTP/1.0\r\nHost: {}\r\n\r\n",
                server.address()
            )
            .unwrap();
            stream
        }

        /// The status line, with the headers read.
        fn status(&mut self) -> String {
            self.headers_read = true;
            let mut status = String::new();
            self.reader.read_line(&mut status).unwrap();
            loop {
                let mut line = String::new();
                assert_ne!(self.reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    return status;
                }
            }
        }

        // Apply the actual frames on the receiving side. Compare the public
        // values with the JSON export independently of its byte limit.
        fn next(&mut self) -> Option<serde_json::Value> {
            if !self.headers_read && !self.status().contains("200") {
                return None;
            }
            loop {
                let mut size = [0; 4];
                self.reader.read_exact(&mut size).ok()?;
                let len = u32::from_be_bytes(size) as usize;
                assert!(len <= MAX_SYNC_BYTES);
                if len == 0 {
                    continue;
                }
                self.payload.resize(len, 0);
                self.reader.read_exact(&mut self.payload).unwrap();
                self.sync.feed_frame(&mut self.chat, &self.payload).unwrap();
                if self.sync.is_ready() {
                    return Some(
                        serde_json::to_value(crate::snapshot::Snapshot::of(&self.chat, &self.sync))
                            .unwrap(),
                    );
                }
            }
        }
    }

    fn texts(json: &serde_json::Value) -> Vec<String> {
        json["conversations"][0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["text"].as_str().unwrap().to_owned())
            .collect()
    }

    #[track_caller]
    fn wait_until(condition: impl Fn() -> bool) {
        for _ in 0..100 {
            if condition() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "the condition did not come true at {}",
            std::panic::Location::caller()
        );
    }

    fn server(state: AppState) -> (Host, Server) {
        let (host, events) = Host::start(state);
        let server = Server::bind(0, snapshot_channel().0, events, vec![]).unwrap();
        (host, server)
    }

    #[test]
    fn the_first_event_is_the_sync_and_changes_follow_without_gaps_or_repeats() {
        let (host, server) = server(state());
        let mut stream = Stream::connect(&server);
        assert!(stream.status().contains("200"));
        let first = stream.next().unwrap();
        assert_eq!(first["networks"][0]["name"], LABEL);
        assert_eq!(first["networks"][0]["status"]["state"], "disconnected");
        assert_eq!(texts(&first), ["hello"]);
        assert!(!first.to_string().contains("private.server.invalid"));

        host.run(|state| {
            for text in ["one", "two", "three"] {
                say(state, text);
            }
            state.set_status(NETWORK, ConnectionStatus::Online);
        });
        let mut last = first;
        // Changes may arrive in one event or several; the last one holds
        // them all, once and in order.
        while last["networks"][0]["status"]["state"] != "online" {
            last = stream.next().unwrap();
        }
        assert_eq!(texts(&last), ["hello", "one", "two", "three"]);

        host.run(|state| {
            state.set_topic_for(NETWORK, state.conversations()[0].id, "new topic");
            state.set_members(
                NETWORK,
                "#test",
                vec![cayenchat_model::Member::plain("bob")],
            );
        });
        while last["conversations"][0]["topic"] != "new topic" {
            last = stream.next().unwrap();
        }
        while last["conversations"][0]["members"][0]["nickname"] != "bob" {
            last = stream.next().unwrap();
        }
        assert_eq!(texts(&last), ["hello", "one", "two", "three"]);
    }

    #[test]
    fn a_stream_event_and_the_snapshot_body_publish_the_same_public_fields() {
        let secrets = || {
            let mut state = state();
            let room = ConversationId(900);
            state.private_conversation_with_id(NETWORK, "peer-secret", "carol", room);
            let meta = MessageMeta {
                native_id: NativeMessageId::new("native-secret"),
                account: ServicesAccount::new("account-secret"),
                ..MessageMeta::live()
            };
            state.append_conversation_message(
                room,
                "carol",
                "hi",
                Kind::Message,
                meta,
                Unread::Leave,
            );
            state
        };
        let body = crate::capture(&mut secrets(), |_| LABEL.to_owned())
            .unwrap()
            .encode()
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let (_host, server) = server(secrets());
        let mut connection = Stream::connect(&server);
        let event = connection.next().unwrap();
        for secret in ["secret", "private.server.invalid", "peer_key", "account"] {
            assert!(
                !connection
                    .payload
                    .windows(secret.len())
                    .any(|s| s == secret.as_bytes())
            );
        }
        // Each host numbers its lines and times them itself.
        let public = |mut json: serde_json::Value| {
            assert!(json.as_object_mut().unwrap().remove("id_space").is_some());
            for conversation in json["conversations"].as_array_mut().unwrap() {
                for message in conversation["messages"].as_array_mut().unwrap() {
                    let message = message.as_object_mut().unwrap();
                    for own in ["sequence", "time", "ordered_at"] {
                        assert!(message.remove(own).is_some(), "{own}");
                    }
                }
            }
            json.to_string()
        };
        let event = public(event);
        assert_eq!(event, public(body));
        assert!(event.contains("carol"));
        for secret in ["secret", "private.server.invalid", "peer_key", "account"] {
            assert!(!event.contains(secret), "{secret}");
        }
    }

    #[test]
    fn the_body_every_stream_and_a_reconnect_name_the_hosts_id_space() {
        fn body(state: &mut AppState) -> serde_json::Value {
            let body = crate::capture(state, |_| LABEL.to_owned())
                .unwrap()
                .encode()
                .unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let mut first = state();
        let id_space = body(&mut first)["id_space"].clone();
        assert_eq!(id_space.as_str().unwrap().len(), 16);
        assert_eq!(body(&mut first)["id_space"], id_space);
        let (host, first_server) = server(first);
        let mut one = Stream::connect(&first_server);
        let mut two = Stream::connect(&first_server);
        assert_eq!(one.next().unwrap()["id_space"], id_space);
        assert_eq!(two.next().unwrap()["id_space"], id_space);
        drop(one);
        wait_until(|| host.open.load(Ordering::SeqCst) == 1);
        let mut again = Stream::connect(&first_server);
        assert_eq!(again.next().unwrap()["id_space"], id_space);

        // A host built anew hands out the same numbers for its own things.
        let mut second = state();
        let remade = body(&mut second);
        assert_ne!(remade["id_space"], id_space);
        assert_eq!(
            remade["conversations"][0]["id"],
            body(&mut state())["conversations"][0]["id"]
        );
        let (_host, second_server) = server(second);
        let event = Stream::connect(&second_server).next().unwrap();
        assert_eq!(event["id_space"], remade["id_space"]);
    }

    #[test]
    fn a_sync_splits_only_between_records_and_a_single_oversize_record_stops_it() {
        let mut host = state();
        let mut batch = || {
            let subscription = subscribe(&mut host, None).unwrap();
            let items = poll(&mut host, subscription, |_| LABEL.into()).unwrap();
            Batch {
                subscription,
                items,
            }
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (frames, mut reader) = mpsc::channel(16);
        let initial = batch();
        let mut record = Vec::new();
        let limit = initial
            .items
            .iter()
            .map(|item| {
                record.clear();
                wire::append(item, &mut record).unwrap();
                record.len()
            })
            .max()
            .unwrap();
        assert!(runtime.block_on(send_batch(&frames, initial, limit)));
        assert!(reader.len() > 1);
        let mut chat = ChatState::default();
        let mut sync = ChatStateSync::default();
        while let Ok(frame) = reader.try_recv() {
            let length = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
            assert_eq!(length, frame.len() - 4);
            assert!(length <= limit);
            sync.feed_frame(&mut chat, &frame[4..]).unwrap();
        }
        assert!(sync.is_ready());
        assert_eq!(chat.conversations().len(), 1);
        assert!(!runtime.block_on(send_batch(&frames, batch(), 1)));
        assert_eq!(reader.try_recv().unwrap().as_ref(), &[255; 4]);
    }

    #[test]
    fn control_characters_beyond_the_json_cap_sync_and_then_send_only_the_change() {
        let mut state = state();
        // Control characters take six bytes each in JSON, in both of the
        // sync's detail conversations.
        let line = "\u{1}".repeat(1_024);
        for _ in 0..500 {
            say(&mut state, &line);
        }
        state.joined_channel(NETWORK, "#more");
        for _ in 0..500 {
            state.append_channel_message(
                NETWORK,
                "#more",
                &line,
                &line,
                Kind::Message,
                Provenance::Live,
            );
        }
        let (host, server) = server(state);
        let mut stream = Stream::connect(&server);
        let json = stream.next().unwrap();
        assert_eq!(json["omitted"]["detail"], 0);
        assert_eq!(texts(&json).len(), 500);
        assert_eq!(texts(&json)[499], line);
        host.run(|state| say(state, "later"));
        let json = stream.next().unwrap();
        assert_eq!(texts(&json).last().unwrap(), "later");
        assert!(stream.payload.len() < 512);
    }

    #[test]
    fn a_selection_over_the_json_cap_keeps_all_subscribed_details() {
        for members in [1, 1_400] {
            let mut state = state();
            // Control characters take six bytes each in JSON.
            let long = format!("x{}", "\u{7}".repeat(410));
            for number in 2..=17 {
                let name = format!("#room{number}");
                state.joined_channel(NETWORK, &name);
                let lines = if number <= 7 || number == 17 { 500 } else { 1 };
                for _ in 0..lines {
                    state.append_channel_message(
                        NETWORK,
                        &name,
                        "bob",
                        &long,
                        Kind::Message,
                        Provenance::Live,
                    );
                }
            }
            let nickname = "\u{7}".repeat(1_024);
            state.set_members(
                NETWORK,
                "#room17",
                vec![cayenchat_model::Member::plain(&nickname); members],
            );
            let chosen = state.conversations()[16].id;
            let (host, server) = server(state);
            let first = Stream::connect(&server).next().unwrap();
            assert_eq!(first["omitted"]["detail"], 0);
            let id_space = first["id_space"].as_str().unwrap();
            let mut screen = Stream::get(
                &server,
                &format!("/api/events?id_space={id_space}&conversation={}", chosen.0),
            );
            let json = screen.next().unwrap();
            assert!(detailed(&json).contains(&"#room17".to_owned()));
            assert_eq!(names(&json), names(&first));
            // Of the 16 in scope, the omitted are counted.
            let omitted = json["omitted"]["detail"].as_u64().unwrap();
            assert_eq!(omitted, 16 - detailed(&json).len() as u64);
            assert_eq!(omitted, 0);
            // The same stream goes on, for a conversation held before.
            assert!(detailed(&json).contains(&"#test".to_owned()));
            host.run(|state| say(state, "later"));
            let json = screen.next().unwrap();
            assert_eq!(texts(&json), ["hello", "later"]);
        }
    }

    #[test]
    fn closing_the_connection_ends_the_subscription() {
        let (host, server) = server(state());
        let mut stream = Stream::connect(&server);
        stream.next().unwrap();
        wait_until(|| host.open.load(Ordering::SeqCst) == 1);
        drop(stream);
        wait_until(|| host.open.load(Ordering::SeqCst) == 0);
        // The slot and the subscription are free again.
        let mut again = Stream::connect(&server);
        assert_eq!(texts(&again.next().unwrap()), ["hello"]);
    }

    #[test]
    fn multiple_connections_sync_independently_and_survive_each_others_disconnects() {
        let (host, server) = server(state());
        let (selection_sender, selection_receiver) = std::sync::mpsc::channel();
        host.run(move |state| selection_sender.send(state.selection()).unwrap());
        let selection = selection_receiver.recv().unwrap();
        let mut first = Stream::connect(&server);
        let mut second = Stream::connect(&server);
        assert!(first.status().contains("200"));
        assert!(second.status().contains("200"));
        assert_eq!(texts(&first.next().unwrap()), ["hello"]);
        assert_eq!(texts(&second.next().unwrap()), ["hello"]);

        drop(first);
        wait_until(|| host.open.load(Ordering::SeqCst) == 1);
        host.run(|state| say(state, "still connected"));

        let update = second.next().unwrap();
        assert_eq!(texts(&update), ["hello", "still connected"]);
        assert_eq!(host.open.load(Ordering::SeqCst), 1);
        let (selection_sender, selection_receiver) = std::sync::mpsc::channel();
        host.run(move |state| selection_sender.send(state.selection()).unwrap());
        assert_eq!(selection_receiver.recv().unwrap(), selection);
    }

    #[test]
    fn stopping_the_server_ends_every_subscription() {
        let (host, server) = server(state());
        let mut streams: Vec<_> = (0..2).map(|_| Stream::connect(&server)).collect();
        for stream in &mut streams {
            stream.next().unwrap();
        }
        wait_until(|| host.open.load(Ordering::SeqCst) == 2);
        drop(server);
        wait_until(|| host.open.load(Ordering::SeqCst) == 0);
    }

    #[test]
    fn live_streams_are_limited_and_free_their_slot() {
        let (host, server) = server(state());
        let mut streams: Vec<_> = (0..MAX_STREAMS).map(|_| Stream::connect(&server)).collect();
        for stream in &mut streams {
            stream.next().unwrap();
        }
        let mut refused = Stream::connect(&server);
        assert!(refused.status().contains("503"));
        drop(streams.pop());
        wait_until(|| host.open.load(Ordering::SeqCst) == MAX_STREAMS - 1);
        let mut accepted = Stream::connect(&server);
        assert!(accepted.status().contains("200"));
    }

    #[test]
    fn a_subscriber_that_falls_behind_is_cut_off_and_its_connection_ends() {
        let (host, server) = server(state());
        let mut stream = Stream::connect(&server);
        stream.next().unwrap();
        // One job makes more changes than a queue holds before the
        // subscription is polled again.
        host.run(|state| {
            let id = state.conversations()[0].id;
            for index in 0..=MAX_QUEUED_CHANGES {
                state.set_topic_for(NETWORK, id, &format!("topic {index}"));
            }
        });
        assert!(stream.next().is_none());
        wait_until(|| host.open.load(Ordering::SeqCst) == 0);
        // A new connection syncs again from the current values.
        let mut again = Stream::connect(&server);
        let json = again.next().unwrap();
        assert_eq!(
            json["conversations"][0]["topic"],
            format!("topic {MAX_QUEUED_CHANGES}")
        );
    }

    #[test]
    fn the_host_needs_no_tokio_runtime_to_hand_over_items() {
        let id = subscribe(&mut state(), None).unwrap();
        let (batches, mut received) = mpsc::channel(1);
        let feed = EventFeed {
            batches,
            news: Arc::new(Notify::new()),
        };
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        (feed.waker())();
        assert_eq!(
            std::pin::pin!(feed.news()).poll(&mut context),
            Poll::Ready(true)
        );
        let batch = Batch {
            subscription: id,
            items: Vec::new(),
        };
        assert_eq!(
            std::pin::pin!(feed.send(batch)).poll(&mut context),
            Poll::Ready(true)
        );
        assert!(received.try_recv().is_ok());
        drop(received);
        let batch = Batch {
            subscription: id,
            items: Vec::new(),
        };
        assert_eq!(
            std::pin::pin!(feed.send(batch)).poll(&mut context),
            Poll::Ready(false)
        );
    }

    #[test]
    fn a_conversation_that_appears_later_is_delivered_with_its_members_and_lines() {
        let (host, server) = server(state());
        let mut stream = Stream::connect(&server);
        stream.next().unwrap();
        host.run(|state| {
            state.joined_channel(NETWORK, "#late");
            state.set_members(
                NETWORK,
                "#late",
                vec![cayenchat_model::Member::plain("bob")],
            );
            state.append_channel_message(
                NETWORK,
                "#late",
                "bob",
                "first",
                Kind::Message,
                Provenance::Live,
            );
        });
        let late_lines = |json: &serde_json::Value| {
            json["conversations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|conversation| conversation["name"] == "#late")
                .and_then(|conversation| conversation["messages"].as_array().cloned())
                .unwrap_or_default()
        };
        let mut json = stream.next().unwrap();
        while late_lines(&json).is_empty() {
            json = stream.next().unwrap();
        }
        let late = json["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|conversation| conversation["name"] == "#late")
            .unwrap();
        assert_eq!(late["name"], "#late");
        assert_eq!(late["members"][0]["nickname"], "bob");
        assert_eq!(late["messages"].as_array().unwrap().len(), 1);
        host.run(|state| {
            state.append_channel_message(
                NETWORK,
                "#late",
                "bob",
                "second",
                Kind::Message,
                Provenance::Live,
            );
        });
        while late_lines(&json).len() < 2 {
            json = stream.next().unwrap();
        }
        let lines = late_lines(&json);
        let texts: Vec<_> = lines
            .iter()
            .map(|message| message["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn a_peer_that_stops_reading_does_not_keep_its_connection_slot() {
        let (host, server) = server(state());
        // More stalled peers than the server has connection slots (16),
        // a few live streams at a time. Each is given up after the write
        // timeout; if their sockets stayed open they would hold every slot.
        let mut stalled = Vec::new();
        for _ in 0..4 {
            let round: Vec<_> = (0..MAX_STREAMS)
                .map(|_| {
                    // The slot of an earlier round may still be closing.
                    for _ in 0..100 {
                        let mut stream = Stream::connect(&server);
                        if stream.next().is_some() {
                            return stream;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    panic!("no live stream was given");
                })
                .collect();
            // Large changes that nobody reads fill every buffer on the way.
            let line = "x".repeat(1_024);
            for _ in 0..80 {
                if host.open.load(Ordering::SeqCst) == 0 {
                    break;
                }
                let line = line.clone();
                host.run(move |state| {
                    for _ in 0..200 {
                        say(state, &line);
                    }
                });
                thread::sleep(Duration::from_millis(20));
            }
            wait_until(|| host.open.load(Ordering::SeqCst) == 0);
            stalled.extend(round);
        }
        // A request is still answered (the test host serves no snapshots,
        // so with a free slot it is a 503, and with none the connection is
        // closed unanswered).
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "GET /api/snapshot HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            server.address()
        )
        .unwrap();
        let mut response = String::new();
        let _ = std::io::Read::read_to_string(&mut stream, &mut response);
        assert!(response.starts_with("HTTP/1.1 503"), "{response:?}");
    }

    #[test]
    fn other_paths_and_a_missing_host_do_not_open_a_subscription() {
        let (host, server) = server(state());
        for target in [
            "/api/events?x=1",
            "/api/events?",
            "/api/events?conversation=1&id_space=0123456789abcdef",
            "/api/events?id_space=0123456789abcdef",
            "/api/events?id_space=0123456789ABCDEF&conversation=1",
            "/api/events?id_space=0123456789abcde&conversation=1",
            "/api/events?id_space=0123456789abcdef&conversation=",
            "/api/events?id_space=0123456789abcdef&conversation=+1",
            "/api/events?id_space=0123456789abcdef&conversation=4294967296",
            "/api/events?id_space=0123456789abcdef&conversation=1&x=1",
            "/api/snapshot?id_space=0123456789abcdef&conversation=1",
        ]
        .map(String::from)
        .into_iter()
        .chain(
            [
                "",
                "1",
                "1.",
                ".1",
                "1.+1",
                "1.1,",
                "1.1,1.2",
                "1.18446744073709551616",
                &resume_points(MAX_DETAIL_CONVERSATIONS + 1),
            ]
            .map(|resume| {
                format!("/api/events?id_space=0123456789abcdef&conversation=1&resume={resume}")
            }),
        ) {
            assert!(
                Stream::get(&server, &target).status().contains("404"),
                "{target}"
            );
        }
        assert_eq!(host.open.load(Ordering::SeqCst), 0);
        // As many points as there are detail conversations, at full width.
        let most = format!(
            "/api/events?id_space=0123456789abcdef&conversation=1&resume={}",
            resume_points(MAX_DETAIL_CONVERSATIONS)
        );
        assert!(Stream::get(&server, &most).status().contains("200"));
    }

    fn resume_points(count: usize) -> String {
        (1..=count)
            .map(|id| format!("{id}.{}", u64::MAX))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The public conversations of `json` that carry members and lines.
    fn detailed(json: &serde_json::Value) -> Vec<String> {
        json["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| !c["members"].is_null() && !c["messages"].is_null())
            .map(|c| c["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn names(json: &serde_json::Value) -> Vec<String> {
        json["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_selection_past_the_detail_limit_changes_only_its_own_subscription() {
        let mut state = state();
        for number in 2..=18 {
            let name = format!("#room{number}");
            state.joined_channel(NETWORK, &name);
            state.set_members(NETWORK, &name, vec![cayenchat_model::Member::plain("bob")]);
            state.append_channel_message(
                NETWORK,
                &name,
                "bob",
                &format!("log {number}"),
                Kind::Message,
                Provenance::Live,
            );
        }
        let chosen = state.conversations()[16].id;
        let selection = state.selection();
        let (host, server) = server(state);
        let mut other = Stream::connect(&server);
        let before = other.next().unwrap();
        assert_eq!(detailed(&before).len(), 16);
        assert!(!detailed(&before).contains(&"#room17".to_owned()));
        let id_space = before["id_space"].as_str().unwrap();

        let mut screen = Stream::get(
            &server,
            &format!("/api/events?id_space={id_space}&conversation={}", chosen.0),
        );
        let json = screen.next().unwrap();
        assert_eq!(detailed(&json).len(), 16);
        assert!(detailed(&json).contains(&"#room17".to_owned()));
        assert!(!detailed(&json).contains(&"#room16".to_owned()));
        // The host's order stays.
        assert_eq!(names(&json), names(&before));
        let room = &json["conversations"][16];
        assert_eq!(room["members"][0]["nickname"], "bob");
        assert_eq!(room["messages"][0]["text"], "log 17");

        // A live line reaches the screen that chose it; the other one keeps
        // its own conversations.
        host.run(|state| {
            for name in ["#room17", "#test"] {
                state.append_channel_message(
                    NETWORK,
                    name,
                    "bob",
                    "later",
                    Kind::Message,
                    Provenance::Live,
                );
            }
        });
        let json = screen.next().unwrap();
        assert_eq!(json["conversations"][16]["messages"][1]["text"], "later");
        let after = other.next().unwrap();
        assert_eq!(detailed(&after), detailed(&before));
        let (sender, receiver) = std::sync::mpsc::channel();
        host.run(move |state| sender.send(state.selection()).unwrap());
        assert_eq!(receiver.recv().unwrap(), selection);

        // Numbers of another scope, such as before a host restart, and of no
        // conversation choose nothing.
        drop(screen);
        for query in [
            format!("id_space=0000000000000000&conversation={}", chosen.0),
            format!("id_space={id_space}&conversation=4000000000"),
        ] {
            let mut stale = Stream::get(&server, &format!("/api/events?{query}"));
            assert_eq!(detailed(&stale.next().unwrap()), detailed(&before));
        }
    }
}

//! Messages passed through a window property, on a real X server. Both x11rb
//! features are needed, so run `scripts/test-zed-xim.sh`.

use alloc::string::ToString;
use alloc::vec;
use std::string::String;
use std::vec::Vec;

use super::*;
use crate::server::UserInputContext;
use crate::Client;
use xim_parser::{CommitData, InputStyle};

/// One side of the transport: its own connection and window.
struct Peer {
    conn: Rc<RustConnection>,
    window: Window,
}

impl Peer {
    fn new() -> Self {
        let (conn, screen) = RustConnection::connect(None).expect("an X server (DISPLAY)");
        let window = conn.generate_id().unwrap();
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            conn.setup().roots[screen].root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &Default::default(),
        )
        .unwrap();
        conn.sync().unwrap();
        Self {
            conn: Rc::new(conn),
            window,
        }
    }

    fn atoms(&self) -> Atoms<Atom> {
        Atoms::new::<ReplyError, _>(|name| {
            Ok(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        })
        .unwrap()
    }

    fn data_property(&self) -> Atom {
        self.conn
            .intern_atom(false, b"_XIM_DATA_0")
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    fn append(&self, target: Window, bytes: &[u8]) {
        self.conn
            .change_property8(
                PropMode::APPEND,
                target,
                self.data_property(),
                AtomEnum::STRING,
                bytes,
            )
            .unwrap();
        self.conn.sync().unwrap();
    }

    fn announce(&self, target: Window, length: usize) {
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target,
            type_: self.atoms().XIM_PROTOCOL,
            data: [length as u32, self.data_property(), 0, 0, 0].into(),
        };
        self.conn
            .send_event(false, target, EventMask::NO_EVENT, event)
            .unwrap();
        self.conn.sync().unwrap();
    }

    fn next_client_message(&self) -> Event {
        loop {
            let event = self.conn.wait_for_event().unwrap();
            if let Event::ClientMessage(_) = event {
                return event;
            }
        }
    }

    fn property_exists(&self) -> bool {
        let reply = self
            .conn
            .get_property(
                false,
                self.window,
                self.data_property(),
                AtomEnum::ANY,
                0,
                0,
            )
            .unwrap()
            .reply()
            .unwrap();
        reply.type_ != x11rb::NONE
    }
}

fn encode(request: &Request) -> Vec<u8> {
    let mut bytes = vec![0; request.size()];
    xim_parser::write(request, &mut bytes);
    bytes
}

fn commit(text: &str) -> Vec<u8> {
    encode(&Request::Commit {
        input_method_id: 1,
        input_context_id: 1,
        data: CommitData::Chars {
            commited: text.as_bytes().to_vec(),
            syncronous: false,
        },
    })
}

/// A client on `side`, talking to the server window `server`.
fn client(side: &Peer, server: Window) -> X11rbClient<Rc<RustConnection>> {
    X11rbClient {
        has_conn: side.conn.clone(),
        server_owner_window: server,
        im_window: server,
        server_atom: x11rb::NONE,
        atoms: side.atoms(),
        transport_max: 20,
        client_window: side.window,
        im_attributes: AHashMap::with_hasher(Default::default()),
        ic_attributes: AHashMap::with_hasher(Default::default()),
        sequence: 0,
        buf: Vec::new(),
    }
}

#[derive(Default)]
struct Commits(Vec<String>);

impl ClientHandler<X11rbClient<Rc<RustConnection>>> for Commits {
    fn handle_commit(
        &mut self,
        _: &mut X11rbClient<Rc<RustConnection>>,
        _: u16,
        _: u16,
        text: &str,
    ) -> Result<(), ClientError> {
        self.0.push(text.to_string());
        Ok(())
    }
}

#[test]
fn the_client_takes_one_message_per_client_message() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let window = client_side.window;
    let mut client = client(&client_side, server_side.window);
    let mut commits = Commits::default();
    let mut receive = |commits: &mut Commits| {
        let event = client_side.next_client_message();
        assert!(client.filter_event(&event, commits).unwrap());
    };

    let first = commit("first");
    let second = commit("the second, longer message");
    let third = commit("third");
    for message in [&first, &second] {
        server_side.append(window, message);
    }
    for message in [&first, &second] {
        server_side.announce(window, message.len());
    }
    receive(&mut commits);
    // Appended after the rest was put back, so it comes after the second.
    server_side.append(window, &third);
    server_side.announce(window, third.len());
    receive(&mut commits);
    receive(&mut commits);
    assert_eq!(commits.0, ["first", "the second, longer message", "third"]);
    assert!(!client_side.property_exists());

    // An empty property, then one shorter than announced: both are skipped.
    server_side.announce(window, first.len());
    receive(&mut commits);
    server_side.append(window, &first[..4]);
    server_side.announce(window, first.len());
    receive(&mut commits);
    assert_eq!(commits.0.len(), 3);
    assert!(!client_side.property_exists());
}

#[test]
fn a_bad_length_leaves_the_property_for_the_next_client_message() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let window = client_side.window;
    let mut client = client(&client_side, server_side.window);
    let mut commits = Commits::default();

    let message = commit("kept");
    server_side.append(window, &message);
    for length in [0, MAX_PROPERTY_BYTES + 1, message.len()] {
        server_side.announce(window, length);
    }
    for _ in 0..3 {
        let event = client_side.next_client_message();
        assert!(client.filter_event(&event, &mut commits).unwrap());
    }
    assert_eq!(commits.0, ["kept"]);
    assert!(!client_side.property_exists());
}

#[test]
fn a_property_is_kept_up_to_the_limit_and_dropped_over_it() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let window = client_side.window;
    let mut client = client(&client_side, server_side.window);
    let mut commits = Commits::default();
    let mut receive = |commits: &mut Commits| {
        let event = client_side.next_client_message();
        assert!(client.filter_event(&event, commits).unwrap());
    };

    // Stay below X11's maximum request size on servers that do not support
    // BIG-REQUESTS (such as the Xvfb used in CI). A 64 KiB message lets the
    // property reach its 1 MiB limit with fewer round trips.
    let long = commit(&"a".repeat(64_000));
    let fitting = MAX_PROPERTY_BYTES / long.len();
    for _ in 0..fitting {
        server_side.append(window, &long);
    }
    for _ in 0..fitting {
        server_side.announce(window, long.len());
        receive(&mut commits);
    }
    assert_eq!(commits.0.len(), fitting);
    assert!(!client_side.property_exists());

    for _ in 0..=fitting {
        server_side.append(window, &long);
    }
    server_side.announce(window, long.len());
    receive(&mut commits);
    assert_eq!(commits.0.len(), fitting);
    assert!(!client_side.property_exists());

    server_side.append(window, &commit("after"));
    server_side.announce(window, commit("after").len());
    receive(&mut commits);
    assert_eq!(commits.0.last().unwrap(), "after");
}

#[test]
fn a_long_request_is_sent_through_a_property() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let atoms = client_side.atoms();
    let mut client = client(&client_side, server_side.window);
    // The server announces a TRANSPORT_MAX over what a client message holds.
    let connected = ClientMessageEvent::new(
        32,
        client_side.window,
        atoms.XIM_XCONNECT,
        [server_side.window, 0, 0, 1024, 0],
    );
    client
        .filter_event(&Event::ClientMessage(connected), &mut Commits::default())
        .unwrap();
    // The Connect request fits in a client message.
    let Event::ClientMessage(message) = server_side.next_client_message() else {
        unreachable!()
    };
    assert_eq!(message.format, 8);

    let locale = "a".repeat(32);
    let expected = encode(&Request::Open {
        locale: locale.as_str().into(),
    });
    assert!(expected.len() > 20 && expected.len() < 1024);

    client.open(&locale).unwrap();

    let Event::ClientMessage(message) = server_side.next_client_message() else {
        unreachable!()
    };
    assert_eq!(message.type_, atoms.XIM_PROTOCOL);
    assert_eq!(message.window, server_side.window);
    assert_eq!(message.format, 32);
    let [length, property, ..] = message.data.as_data32();
    assert_eq!(length as usize, expected.len());
    let reply = server_side
        .conn
        .get_property(
            true,
            server_side.window,
            property,
            AtomEnum::STRING,
            0,
            length,
        )
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!((reply.format, reply.bytes_after), (8, 0));
    assert_eq!(reply.value, expected);
}

#[derive(Default)]
struct Connects(usize);

impl ServerHandler<X11rbServer<Rc<RustConnection>>> for Connects {
    type InputStyleArray = [InputStyle; 0];
    type InputContextData = ();

    fn new_ic_data(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: InputStyle,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn input_styles(&self) -> Self::InputStyleArray {
        []
    }

    fn filter_events(&self) -> u32 {
        0
    }

    fn handle_connect(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
    ) -> Result<(), ServerError> {
        self.0 += 1;
        Ok(())
    }

    fn handle_create_ic(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn handle_destroy_ic(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: UserInputContext<()>,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn handle_reset_ic(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
    ) -> Result<alloc::string::String, ServerError> {
        Ok(Default::default())
    }

    fn handle_set_focus(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn handle_unset_focus(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn handle_set_ic_values(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
    ) -> Result<(), ServerError> {
        Ok(())
    }

    fn handle_forward_event(
        &mut self,
        _: &mut X11rbServer<Rc<RustConnection>>,
        _: &mut UserInputContext<()>,
        _: &KeyPressEvent,
    ) -> Result<bool, ServerError> {
        Ok(false)
    }
}

#[test]
fn the_server_takes_one_message_per_client_message() {
    let (server_side, client_side) = (Peer::new(), Peer::new());
    let window = server_side.window;
    let mut server = X11rbServer {
        has_conn: server_side.conn.clone(),
        locale_data: Default::default(),
        im_win: window,
        atoms: server_side.atoms(),
        buf: Vec::new(),
        sequence: 0,
    };
    let mut connections = XimConnections::new();
    connections.new_connection(window, client_side.window);
    let mut connects = Connects::default();

    let message = encode(&Request::Connect {
        client_major_protocol_version: 1,
        client_minor_protocol_version: 0,
        endian: xim_parser::Endian::Native,
        client_auth_protocol_names: Vec::new(),
    });
    for _ in 0..2 {
        client_side.append(window, &message);
    }
    for _ in 0..2 {
        client_side.announce(window, message.len());
    }
    // A third one finds the property empty and is skipped.
    client_side.announce(window, message.len());
    for _ in 0..3 {
        let event = server_side.next_client_message();
        server
            .filter_event(&event, &mut connections, &mut connects)
            .unwrap();
    }
    assert_eq!(connects.0, 2);
    assert!(!server_side.property_exists());
}

fn window_exists(conn: &RustConnection, window: Window) -> bool {
    conn.get_window_attributes(window).unwrap().reply().is_ok()
}

/// How many children of the root were made by `owner`'s connection, to see
/// that a failed attempt leaves none behind.
fn windows_of(peer: &Peer, owner: &RustConnection) -> usize {
    let root = peer.conn.setup().roots[0].root;
    let setup = owner.setup();
    let children = peer.conn.query_tree(root).unwrap().reply().unwrap().children;
    children
        .into_iter()
        .filter(|id| id & !setup.resource_id_mask == setup.resource_id_base)
        .count()
}

#[test]
fn a_dropped_client_destroys_its_window() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let window = client_side.window;
    drop(client(&client_side, server_side.window));
    assert!(!window_exists(&client_side.conn, window));
}

#[test]
fn a_listed_server_without_an_owner_fails_and_leaves_no_window() {
    let peer = Peer::new();
    let atoms = peer.atoms();
    let server = peer
        .conn
        .intern_atom(false, b"@server=ownerless_test")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let root = peer.conn.setup().roots[0].root;
    peer.conn
        .change_property32(
            PropMode::REPLACE,
            root,
            atoms.XIM_SERVERS,
            AtomEnum::ATOM,
            &[server],
        )
        .unwrap();
    peer.conn.sync().unwrap();

    // Its own connection, so that the windows it made are told apart from
    // those of tests running at the same time.
    let (conn, _) = RustConnection::connect(None).expect("an X server (DISPLAY)");
    let conn = Rc::new(conn);
    for _ in 0..3 {
        let result = X11rbClient::init(conn.clone(), 0, Some("ownerless_test"));
        assert!(matches!(result, Err(ClientError::NoXimServer)));
    }
    conn.sync().unwrap();
    assert_eq!(windows_of(&peer, &conn), 0);
}

#[test]
fn a_failed_selection_conversion_is_a_lost_server() {
    let (client_side, server_side) = (Peer::new(), Peer::new());
    let mut client = client(&client_side, server_side.window);
    let event = Event::SelectionNotify(SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: 0,
        requestor: client_side.window,
        selection: x11rb::NONE,
        target: x11rb::NONE,
        property: x11rb::NONE,
    });
    let result = client.filter_event(&event, &mut Commits::default());
    assert!(matches!(result, Err(ClientError::NoXimServer)));
}

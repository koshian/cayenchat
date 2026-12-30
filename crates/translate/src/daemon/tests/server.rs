// SPDX-License-Identifier: MPL-2.0
//! The external server of the service (D131): its settings, its key, and the
//! destination each product allows. The servers here are test servers on the
//! loopback address that count what reaches them; the keys are dummies.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use std::fs;

use cayenchat_storage::CredentialError;
use cayenchat_storage::credentials::{CredentialBackend, EntryBackend, EntryStore, VaultBackend};
use serde_json::{Value, json};

use super::*;

/// What a test server received.
#[derive(Clone, Debug)]
struct Seen {
    authorization: Option<String>,
    model: String,
    text: String,
}

/// A server that answers `<name>:<text in upper case>` and keeps what it was
/// sent. While `hold` is set it waits before it answers.
struct TestServer {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    hold: Arc<AtomicBool>,
}

impl TestServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let hold = Arc::new(AtomicBool::new(false));
        let (kept, held) = (seen.clone(), hold.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(stream), kept, held) = (stream, kept.clone(), held.clone()) else {
                    continue;
                };
                thread::spawn(move || answer(stream, &kept, &held));
            }
        });
        Self { url, seen, hold }
    }

    fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn answer(mut stream: TcpStream, seen: &Mutex<Vec<Seen>>, hold: &AtomicBool) {
    let mut bytes = Vec::new();
    let mut buffer = [0; 1024];
    let (headers, body) = loop {
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            return;
        }
        bytes.extend_from_slice(&buffer[..count]);
        let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..end]).to_string();
        let length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        if bytes.len() >= end + 4 + length {
            break (headers, bytes[end + 4..end + 4 + length].to_vec());
        }
    };
    let body: Value = serde_json::from_slice(&body).unwrap();
    let authorization = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_owned())
    });
    let model = body["model"].as_str().unwrap().to_owned();
    let text = body["messages"][0]["content"].as_str().unwrap().to_owned();
    seen.lock().unwrap().push(Seen {
        authorization,
        model: model.clone(),
        text: text.clone(),
    });
    while hold.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(5));
    }
    let reply = json!({
        "model": model,
        "choices": [{
            "message": {"role": "assistant", "content": if text == "entities" { "A &amp; B".into() } else { format!("{model}:{}", text.to_uppercase()) }},
            "finish_reason": "stop",
        }],
    })
    .to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

/// The dummy key of a test.
const KEY: &str = "dummy-key-Zq7vK2xW9pLm";
const OTHER_KEY: &str = "dummy-key-Hc6Bd3Ny8Rt4";

fn save(client: &Client, url: &str, key: &str) -> Result<ServerState, Error> {
    let model = client.server()?.server.model;
    put(client, url, &model, key)
}

/// An apply with a key from a screen that was just read.
fn put(client: &Client, url: &str, model: &str, key: &str) -> Result<ServerState, Error> {
    let shown = client.server()?.server.key_revision;
    client.apply_server(url, model, Some((key, shown)))
}

fn set(client: &Client, url: &str, model: &str) -> Result<ServerState, Error> {
    client.apply_server(url, model, None)
}

fn ask_server(client: &Client, allowed: &str, text: &str) -> Result<String, Error> {
    client.translate_server(&request(text), allowed, &CancelToken::new())
}

fn settings_file(running: &Running) -> String {
    fs::read_to_string(running.models.join(settings::FILE)).unwrap_or_default()
}

fn saved_key(running: &Running) -> Option<String> {
    CredentialStore::with_backend(running.credentials.clone())
        .get(&SecretKey::TranslationServiceKey)
        .unwrap()
        .map(|secret| secret.expose().to_owned())
}

#[test]
fn an_allowed_destination_is_translated_with_the_saved_key() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();

    // Nothing set: keys would go to the operating system's store.
    assert_eq!(
        client.server().unwrap(),
        ServerState {
            store: Some(CredentialBackendKind::System),
            ..ServerState::default()
        }
    );
    // Saving the server sends nothing.
    let state = set(&client, &server.url, "m1").unwrap();
    assert_eq!(state.server.url, server.url);
    assert_eq!(state.key, KeyStatus::None);
    let state = save(&client, &server.url, KEY).unwrap();
    assert_eq!(state.key, KeyStatus::ForCurrentUrl);
    assert!(server.requests().is_empty());

    assert_eq!(
        ask_server(&client, &server.url, "hello").unwrap(),
        "m1:HELLO"
    );
    let seen = server.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].authorization.as_deref(),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(
        (seen[0].model.as_str(), seen[0].text.as_str()),
        ("m1", "hello")
    );
    // The same destination, written another way, is the same.
    let respelled = server.url.replace("http://", "HTTP://");
    assert_eq!(
        ask_server(&client, &respelled, "again").unwrap(),
        "m1:AGAIN"
    );
}

#[test]
fn nothing_is_sent_without_the_products_permission() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();
    save(&client, &server.url, KEY).unwrap();

    // One product allowed this destination; the other has allowed none, or
    // another one.
    assert_eq!(ask_server(&client, &server.url, "a").unwrap(), "m1:A");
    for allowed in [
        "",
        "  ",
        "http://127.0.0.1:9",
        "not a url",
        "https://other.example",
    ] {
        assert_eq!(
            ask_server(&client, allowed, "b"),
            Err(Error::Server),
            "{allowed:?}"
        );
    }
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn another_product_changing_the_address_does_not_move_the_first_ones_text() {
    let (first, second) = (TestServer::start(), TestServer::start());
    let running = run(upper(Arc::default()), KEPT);
    let chat = running.client();
    let slate = running.client();
    set(&chat, &first.url, "m1").unwrap();
    save(&chat, &first.url, KEY).unwrap();
    assert_eq!(ask_server(&chat, &first.url, "one").unwrap(), "m1:ONE");

    // The other product points the service at its own server.
    let state = set(&slate, &second.url, "m2").unwrap();
    // The key stays bound to the old address and is not offered to the new.
    assert_eq!(state.key, KeyStatus::ForOtherUrl);
    assert_eq!(ask_server(&chat, &first.url, "two"), Err(Error::Server));
    assert_eq!(first.requests().len(), 1);
    assert!(second.requests().is_empty());

    // The other product, which allowed the new address, translates there,
    // without the key of the old one.
    assert_eq!(
        ask_server(&slate, &second.url, "three").unwrap(),
        "m2:THREE"
    );
    assert_eq!(second.requests()[0].authorization, None);
    assert_eq!(first.requests().len(), 1);
    assert_eq!(saved_key(&running), Some(format!("{}/\n{KEY}", first.url)));
}

#[test]
fn a_request_in_flight_keeps_its_destination_when_the_settings_change() {
    let (first, second) = (TestServer::start(), TestServer::start());
    let running = run(upper(Arc::default()), KEPT);
    let client = Arc::new(running.client());
    set(&client, &first.url, "m1").unwrap();
    save(&client, &first.url, KEY).unwrap();
    first.hold.store(true, Ordering::SeqCst);

    let (asking, url) = (client.clone(), first.url.clone());
    let pending = thread::spawn(move || ask_server(&asking, &url, "slow"));
    until(|| !first.requests().is_empty());
    // Changed while the server has the request.
    let state = set(&client, &second.url, "m2").unwrap();
    client.delete_server_key(state.server.key_revision).unwrap();
    first.hold.store(false, Ordering::SeqCst);

    assert_eq!(pending.join().unwrap().unwrap(), "m1:SLOW");
    assert!(second.requests().is_empty());
    assert_eq!(first.requests()[0].model, "m1");
}

#[test]
fn a_key_is_replaced_and_deleted_and_never_read_back() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();

    let state = save(&client, &server.url, KEY).unwrap();
    let state_text = format!("{state:?}");
    let replaced = save(&client, &server.url, OTHER_KEY).unwrap();
    ask_server(&client, &server.url, "x").unwrap();
    client
        .delete_server_key(replaced.server.key_revision)
        .unwrap();
    let after = client.server().unwrap();
    assert_eq!(after.key, KeyStatus::None);
    ask_server(&client, &server.url, "y").unwrap();

    let seen = server.requests();
    assert_eq!(
        seen[0].authorization.as_deref(),
        Some(&*format!("Bearer {OTHER_KEY}"))
    );
    assert_eq!(seen[1].authorization, None);
    assert_eq!(saved_key(&running), None);
    // Neither the answers nor the settings file ever held a key.
    let file = settings_file(&running);
    for key in [KEY, OTHER_KEY] {
        assert!(!state_text.contains(key) && !file.contains(key));
    }
    assert!(file.contains(&server.url));
}

#[test]
fn an_address_the_backend_refuses_is_not_kept() {
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, "https://a.example/v1", "m").unwrap();
    for url in [
        "http://remote.example",
        "ftp://a.example",
        "https://user:pass@a.example",
        "https://a.example/?x=1",
        "https://a.example\n/",
        "https://a.example/a\tb",
    ] {
        assert_eq!(
            set(&client, url, "changed"),
            Err(Error::BadInput),
            "{url:?}"
        );
    }
    // Nothing of a refused change is applied, not even its model.
    let state = client.server().unwrap();
    assert_eq!(state.server.url, "https://a.example/v1");
    assert_eq!(state.server.model, "m");
    // An incomplete server does not replace the one the other product uses.
    for (url, model) in [
        ("https://b.example/v1", "a\nb"),
        ("https://b.example/v1", "  "),
        ("https://b.example/v1", ""),
        ("", "m"),
    ] {
        assert_eq!(set(&client, url, model), Err(Error::BadInput));
    }
    assert_eq!(client.server().unwrap(), state);
}

#[test]
fn a_server_without_an_address_or_model_gets_nothing() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    assert_eq!(ask_server(&client, &server.url, "x"), Err(Error::Server));
    set(&client, "https://elsewhere.example", "m").unwrap();
    assert_eq!(ask_server(&client, &server.url, "x"), Err(Error::Server));
    assert!(server.requests().is_empty());
}

#[test]
fn the_local_model_failing_never_turns_to_the_server() {
    let server = TestServer::start();
    let failing = Translator::from_fn(|_, _| Err(Error::Engine("broken".into())));
    let running = run(failing, KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();
    save(&client, &server.url, KEY).unwrap();
    assert!(ask(&client, "local").is_err());
    assert!(
        client
            .translate_on_default_device(&request("local"), &CancelToken::new())
            .is_err()
    );
    assert!(server.requests().is_empty());
}

#[test]
fn server_and_device_settings_do_not_undo_each_other() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();
    client
        .change_settings(Update {
            model: Some(ModelId::Plamo2b),
            device: Some(DeviceChoice::Gpu),
        })
        .unwrap();
    let state = set(&client, &server.url, "m2").unwrap();
    assert_eq!(state.server.url, server.url);
    assert_eq!(state.server.model, "m2");
    let settings = client.settings().unwrap();
    assert_eq!(
        (settings.model, settings.device),
        (ModelId::Plamo2b, DeviceChoice::Gpu)
    );
}

/// A store whose operations can be made to fail.
struct Flaky {
    memory: MemoryBackend,
    refuses_set: AtomicBool,
    refuses_delete: AtomicBool,
    gone: AtomicBool,
}

impl Flaky {
    fn new(kind: CredentialBackendKind) -> Arc<Self> {
        Arc::new(Self {
            memory: MemoryBackend::new(kind),
            refuses_set: AtomicBool::new(false),
            refuses_delete: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        })
    }

    fn check(&self, refuses: &AtomicBool) -> Result<(), CredentialError> {
        if self.gone.load(Ordering::SeqCst) {
            Err(CredentialError::Unavailable("gone".into()))
        } else if refuses.load(Ordering::SeqCst) {
            Err(CredentialError::Access("refused".into()))
        } else {
            Ok(())
        }
    }

    fn holds(&self, key: &SecretKey) -> Option<String> {
        self.memory
            .get(key)
            .unwrap()
            .map(|secret| secret.expose().to_owned())
    }

    fn key(&self) -> Option<String> {
        self.holds(&SecretKey::TranslationServiceKey)
    }
}

impl CredentialBackend for Flaky {
    fn kind(&self) -> CredentialBackendKind {
        self.memory.kind()
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.check(&AtomicBool::new(false))?;
        self.memory.get(key)
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.check(&self.refuses_set)?;
        self.memory.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        self.check(&self.refuses_delete)?;
        self.memory.delete(key)
    }
}

/// A daemon with the operating system's store and the plain file.
fn run_with_two_stores() -> (Running, Arc<Flaky>, Arc<Flaky>) {
    let system = Flaky::new(CredentialBackendKind::System);
    let file = Flaky::new(CredentialBackendKind::LocalFile);
    let (one, two) = (system.clone(), file.clone());
    let opener: OpenCredentials = Arc::new(move |kind| {
        CredentialStore::with_backend(match kind {
            CredentialBackendKind::System => one.clone(),
            CredentialBackendKind::LocalFile => two.clone(),
        })
    });
    let unused = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let running = run_with(upper(Arc::default()), KEPT, unused, opener);
    (running, system, file)
}

fn store_to(client: &Client, to: CredentialBackendKind) -> Result<ServerState, Error> {
    let revision = client.server()?.server.key_revision;
    client.move_server_key(to, revision, false)
}

fn noted_store(running: &Running) -> CredentialBackendKind {
    settings::Store::in_directory(&running.models)
        .load_server()
        .store()
}

const SYSTEM: CredentialBackendKind = CredentialBackendKind::System;
const FILE: CredentialBackendKind = CredentialBackendKind::LocalFile;

#[test]
fn keys_go_to_the_services_store_whichever_client_saves_them() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    let url = "https://a.example/v1";

    // The operating system's store unless the user chose the file.
    let state = put(&client, url, "m1", KEY).unwrap();
    assert_eq!((state.store, state.left), (Some(SYSTEM), None));
    assert!(system.key().is_some() && file.key().is_none());

    // A client of an earlier version names its own store: not used.
    let body = format!("{url}\nm1\n{OTHER_KEY}");
    let old = format!("{PROTOCOL} server-apply local-file {}\n{body}", body.len());
    let answer = client
        .exchange(old.as_bytes(), &CancelToken::new(), None)
        .unwrap()
        .text;
    assert!(system.key().unwrap().ends_with(OTHER_KEY));
    assert_eq!(file.key(), None);
    // It takes no line it does not know, and none holds a key.
    assert_eq!(
        answer
            .lines()
            .map(|line| line.split('=').next().unwrap())
            .collect::<Vec<_>>(),
        ["url", "model", "key", "revision"]
    );

    // The choice stays when the key is deleted and a new one is saved.
    store_to(&client, FILE).unwrap();
    let revision = client.server().unwrap().server.key_revision;
    let state = client.delete_server_key(revision).unwrap();
    assert_eq!((state.store, state.key), (Some(FILE), KeyStatus::None));
    assert_eq!(noted_store(&running), FILE);
    put(&client, url, "m1", KEY).unwrap();
    assert!(system.key().is_none() && file.key().is_some());
}

#[test]
fn a_key_from_an_out_of_date_screen_is_not_saved() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    let url = "https://a.example/v1";
    put(&client, url, "m1", KEY).unwrap();
    let shown = client.server().unwrap().server.key_revision;
    let refused = |shown| {
        let before = (client.server().unwrap(), system.key(), file.key());
        assert_eq!(
            client.apply_server("https://b.example/v1", "m2", Some((OTHER_KEY, shown))),
            Err(Error::KeyChanged)
        );
        assert_eq!((client.server().unwrap(), system.key(), file.key()), before);
    };

    // Moved to the plain file while the screen still says the system's store.
    store_to(&client, FILE).unwrap();
    refused(shown);
    // Deleted since.
    let shown = client.server().unwrap().server.key_revision;
    client.delete_server_key(shown).unwrap();
    refused(shown);
    // A store chosen while there is no key.
    let shown = client.server().unwrap().server.key_revision;
    store_to(&client, SYSTEM).unwrap();
    refused(shown);
}

/// An operating system store that reports success and keeps nothing.
struct Keepless;

impl EntryStore for Keepless {
    fn read(&self, _: &str) -> Result<Option<String>, CredentialError> {
        Ok(None)
    }

    fn write(&self, _: &str, _: &str) -> Result<(), CredentialError> {
        Ok(())
    }

    fn remove(&self, _: &str) -> Result<(), CredentialError> {
        Ok(())
    }
}

#[test]
fn a_move_reads_the_key_back_from_the_store_itself() {
    let backends: [Arc<dyn CredentialBackend>; 2] = [
        Arc::new(EntryBackend::new(Arc::new(Keepless))),
        Arc::new(VaultBackend::new(Arc::new(Keepless))),
    ];
    for system in backends {
        let file = Flaky::new(CredentialBackendKind::LocalFile);
        let two = file.clone();
        let opener: OpenCredentials = Arc::new(move |kind| {
            CredentialStore::with_backend(match kind {
                CredentialBackendKind::System => system.clone(),
                CredentialBackendKind::LocalFile => two.clone(),
            })
        });
        let unused = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
        let running = run_with(upper(Arc::default()), KEPT, unused, opener);
        let client = running.client();
        store_to(&client, FILE).unwrap();
        put(&client, "https://a.example/v1", "m1", KEY).unwrap();
        assert_eq!(
            store_to(&client, SYSTEM),
            Err(Error::KeyStore("the store did not keep the key".into()))
        );
        assert!(file.key().is_some());
        assert_eq!(noted_store(&running), FILE);
    }
}

#[test]
fn moving_the_key_keeps_it_usable_and_touches_nothing_else() {
    let server = TestServer::start();
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    let others = [
        SecretKey::server_password("net"),
        SecretKey::filehost_bearer("net"),
        SecretKey::TranslationServerKey,
        SecretKey::CayenslateServerKey,
    ];
    for key in &others {
        system.memory.set(key, &Secret::new("other")).unwrap();
    }
    put(&client, &server.url, "m1", KEY).unwrap();
    let shown = client.server().unwrap().server.key_revision;

    let state = client.move_server_key(FILE, shown, false).unwrap();
    assert_eq!(
        (state.store, state.left, state.key),
        (Some(FILE), None, KeyStatus::ForCurrentUrl)
    );
    assert!(system.key().is_none() && file.key().is_some());
    ask_server(&client, &server.url, "x").unwrap();
    assert_eq!(
        server.requests()[0].authorization.as_deref(),
        Some(&*format!("Bearer {KEY}"))
    );
    for key in &others {
        assert_eq!(system.holds(key).as_deref(), Some("other"));
        assert_eq!(file.holds(key), None);
    }
    // A screen that was shown the key before the move changes nothing.
    assert_eq!(
        client.move_server_key(SYSTEM, shown, false),
        Err(Error::KeyChanged)
    );
    assert_eq!(client.delete_server_key(shown), Err(Error::KeyChanged));
    assert!(file.key().is_some());
    // The answer with the stores holds no key either.
    let answer = client
        .exchange(
            format!("{PROTOCOL} server-store\n").as_bytes(),
            &CancelToken::new(),
            None,
        )
        .unwrap()
        .text;
    assert!(answer.contains("store=local-file") && !answer.contains(KEY));
}

#[test]
fn a_move_that_cannot_save_the_key_keeps_it_where_it_was() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    put(&client, "https://a.example/v1", "m1", KEY).unwrap();
    let before = client.server().unwrap();

    file.refuses_set.store(true, Ordering::SeqCst);
    // What the store said reaches the client.
    assert_eq!(
        store_to(&client, FILE),
        Err(Error::KeyStore(
            "Credential storage refused access: refused".into()
        ))
    );
    assert_eq!(client.server().unwrap(), before);
    assert!(system.key().is_some() && file.key().is_none());

    // The key is in the new store, but the choice cannot be written.
    file.refuses_set.store(false, Ordering::SeqCst);
    let blocked = running
        .models
        .join(settings::FILE)
        .with_extension("json.part");
    fs::create_dir(&blocked).unwrap();
    assert!(matches!(
        store_to(&client, FILE),
        Err(Error::SettingsNotSaved(_))
    ));
    assert!(system.key().is_some() && file.key().is_none());
    assert_eq!(noted_store(&running), SYSTEM);
}

#[test]
fn a_copy_that_cannot_be_deleted_is_said_until_it_is_gone() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    put(&client, "https://a.example/v1", "m1", KEY).unwrap();

    system.refuses_delete.store(true, Ordering::SeqCst);
    let state = store_to(&client, FILE).unwrap();
    assert_eq!((state.store, state.left), (Some(FILE), Some(SYSTEM)));
    assert!(system.key().is_some() && file.key().is_some());
    assert_eq!(client.server().unwrap().left, Some(SYSTEM));

    // While the copy cannot be deleted, deleting is not said to have
    // worked, neither with the current key nor with the copy alone.
    for _ in 0..2 {
        let shown = client.server().unwrap().server.key_revision;
        assert!(matches!(
            client.delete_server_key(shown),
            Err(Error::KeyStore(_))
        ));
        let state = client.server().unwrap();
        assert_eq!((state.left, state.key), (Some(SYSTEM), KeyStatus::None));
        assert!(system.key().is_some() && file.key().is_none());
    }

    // Deleting the key deletes the copy too, once its store lets it.
    system.refuses_delete.store(false, Ordering::SeqCst);
    let shown = client.server().unwrap().server.key_revision;
    let state = client.delete_server_key(shown).unwrap();
    assert_eq!((state.left, state.key), (None, KeyStatus::None));
    assert!(system.key().is_none() && file.key().is_none());
}

#[test]
fn a_copy_deleted_by_hand_is_no_longer_said() {
    let (running, system, _file) = run_with_two_stores();
    let client = running.client();
    put(&client, "https://a.example/v1", "m1", KEY).unwrap();
    system.refuses_delete.store(true, Ordering::SeqCst);
    store_to(&client, FILE).unwrap();
    system
        .memory
        .delete(&SecretKey::TranslationServiceKey)
        .unwrap();
    assert_eq!(client.server().unwrap().left, None);
}

#[test]
fn a_key_that_cannot_be_read_is_left_only_when_chosen() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    put(&client, "https://a.example/v1", "m1", KEY).unwrap();
    let shown = client.server().unwrap().server.key_revision;

    system.gone.store(true, Ordering::SeqCst);
    assert!(matches!(store_to(&client, FILE), Err(Error::KeyStore(_))));
    assert_eq!(noted_store(&running), SYSTEM);
    assert_eq!(client.server().unwrap().key, KeyStatus::Unavailable);

    let state = client.move_server_key(FILE, shown, true).unwrap();
    assert_eq!(
        (state.store, state.left, state.key),
        (Some(FILE), Some(SYSTEM), KeyStatus::None)
    );
    assert!(file.key().is_none());
    system.gone.store(false, Ordering::SeqCst);
    assert!(system.key().is_some(), "nothing was lost");
}

#[test]
fn a_key_that_can_be_read_again_is_moved_although_leaving_it_was_chosen() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    put(&client, "https://a.example/v1", "m1", KEY).unwrap();
    let shown = client.server().unwrap().server.key_revision;
    let state = client.move_server_key(FILE, shown, true).unwrap();
    assert_eq!((state.left, state.key), (None, KeyStatus::ForCurrentUrl));
    assert!(system.key().is_none() && file.key().is_some());
}

#[test]
fn choosing_a_store_without_a_key_opens_none() {
    let opener: OpenCredentials = Arc::new(|_| panic!("no store is needed"));
    let unused = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let running = run_with(upper(Arc::default()), KEPT, unused, opener);
    let client = running.client();
    set(&client, "https://a.example/v1", "m1").unwrap();
    let state = store_to(&client, FILE).unwrap();
    assert_eq!((state.store, state.key), (Some(FILE), KeyStatus::None));
    assert_eq!(noted_store(&running), FILE);
}

#[test]
fn a_key_saved_by_an_earlier_version_keeps_its_store() {
    let (running, system, file) = run_with_two_stores();
    let client = running.client();
    // What an earlier daemon wrote: the store of the saved key only.
    fs::create_dir_all(&running.models).unwrap();
    fs::write(
        running.models.join(settings::FILE),
        r#"{"server_url":"https://a.example/v1","server_model":"m1","server_key_store":"local-file","server_key_revision":1}"#,
    )
    .unwrap();
    file.memory
        .set(
            &SecretKey::TranslationServiceKey,
            &cayenchat_storage::bind_translation_key("https://a.example/v1", KEY),
        )
        .unwrap();
    let state = client.server().unwrap();
    assert_eq!(state.store, Some(FILE));
    put(&client, "https://a.example/v1", "m1", OTHER_KEY).unwrap();
    assert!(system.key().is_none() && file.key().is_some());
}

#[test]
fn a_translator_for_the_server_uses_the_destination_its_product_allowed() {
    let (first, second) = (TestServer::start(), TestServer::start());
    let running = run(upper(Arc::default()), KEPT);
    let client = Arc::new(running.client());
    set(&client, &first.url, "m1").unwrap();
    let translator = Translator::daemon_server(client.clone(), first.url.clone());
    let translate = |text: &str| {
        let (done, result) = mpsc::channel();
        translator
            .submit(request(text), CancelToken::new(), move |translated| {
                let _ = done.send(translated);
            })
            .unwrap();
        result.recv_timeout(Duration::from_secs(20)).unwrap()
    };
    assert_eq!(translate("a").unwrap(), "m1:A");
    set(&client, &second.url, "m2").unwrap();
    assert_eq!(translate("b"), Err(Error::Server));
    assert_eq!(first.requests().len(), 1);
    assert!(second.requests().is_empty());
}

#[test]
fn external_answers_decode_character_references_once() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();
    assert_eq!(
        ask_server(&client, &server.url, "entities").unwrap(),
        "A & B"
    );
}

#[test]
fn disconnected_external_requests_keep_their_bounded_work_slots() {
    let server = TestServer::start();
    server.hold.store(true, Ordering::SeqCst);
    let running = run(upper(Arc::default()), KEPT);
    let client = Arc::new(running.client());
    set(&client, &server.url, "m1").unwrap();

    let cancels: Vec<_> = (0..MAX_SERVER_REQUESTS)
        .map(|_| CancelToken::new())
        .collect();
    let workers: Vec<_> = cancels
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, cancel)| {
            let client = client.clone();
            let url = server.url.clone();
            thread::spawn(move || {
                client.translate_server(&request(&format!("held-{index}")), &url, &cancel)
            })
        })
        .collect();
    until(|| server.requests().len() == MAX_SERVER_REQUESTS);
    for cancel in &cancels {
        cancel.cancel();
    }
    for worker in workers {
        assert_eq!(worker.join().unwrap(), Err(Error::Cancelled));
    }
    assert_eq!(
        client.translate_server(&request("extra"), &server.url, &CancelToken::new()),
        Err(Error::Busy)
    );
    assert_eq!(server.requests().len(), MAX_SERVER_REQUESTS);
    server.hold.store(false, Ordering::SeqCst);
}

#[test]
fn an_old_screen_does_not_delete_a_key_saved_since() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    let revision = |state: &ServerState| state.server.key_revision;
    let refused = |shown: &ServerState| {
        let before = saved_key(&running);
        assert_eq!(
            client.delete_server_key(revision(shown)),
            Err(Error::KeyChanged)
        );
        assert_eq!(saved_key(&running), before);
    };

    // The same address: the status reads the same before and after.
    set(&client, &server.url, "m").unwrap();
    let shown = save(&client, &server.url, KEY).unwrap();
    save(&client, &server.url, OTHER_KEY).unwrap();
    refused(&shown);

    // The key of another address, replaced by the key of a third one.
    set(&client, "https://a.example/v1", "m").unwrap();
    save(&client, "https://a.example/v1", KEY).unwrap();
    let shown = set(&client, &server.url, "m").unwrap();
    assert_eq!(shown.key, KeyStatus::ForOtherUrl);
    set(&client, "https://c.example/v1", "m").unwrap();
    save(&client, "https://c.example/v1", OTHER_KEY).unwrap();
    set(&client, &server.url, "m").unwrap();
    refused(&shown);

    // A change that saves no key leaves the shown one deletable.
    let shown = client.server().unwrap();
    set(&client, &server.url, "another-model").unwrap();
    client.delete_server_key(revision(&shown)).unwrap();
    assert_eq!(saved_key(&running), None);
}

#[test]
fn a_read_during_an_apply_waits_for_both_the_key_and_the_address() {
    let running = run(upper(Arc::default()), KEPT);
    let client = Arc::new(running.client());
    set(&client, "https://a.example/v1", "m").unwrap();
    let before = save(&client, "https://a.example/v1", KEY).unwrap();

    // Holds the apply between storing the key and writing the address.
    let file = fs::File::open(running.models.join("translation-service-v2.lock")).unwrap();
    file.lock().unwrap();
    let asking = client.clone();
    let apply = thread::spawn(move || save(&asking, "https://b.example/v1", OTHER_KEY));
    until(|| saved_key(&running).is_some_and(|key| key.ends_with(OTHER_KEY)));
    let asking = client.clone();
    let read = thread::spawn(move || asking.server());
    thread::sleep(Duration::from_millis(300));
    drop(file);

    let after = apply.join().unwrap().unwrap();
    let seen = read.join().unwrap().unwrap();
    assert_eq!(after.server.url, "https://b.example/v1");
    assert!(seen == before || seen == after, "{seen:?}");
}

#[test]
fn a_key_saved_again_counts_as_another() {
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, "https://a.example/v1", "m").unwrap();
    let first = save(&client, "https://a.example/v1", KEY).unwrap();
    let second = save(&client, "https://a.example/v1", KEY).unwrap();
    assert_ne!(first.server.key_revision, second.server.key_revision);
}

/// A store that refuses, as a locked keyring does.
struct Refusing;

impl CredentialBackend for Refusing {
    fn kind(&self) -> CredentialBackendKind {
        CredentialBackendKind::System
    }

    fn get(&self, _: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        Err(CredentialError::Unavailable("locked".into()))
    }

    fn set(&self, _: &SecretKey, _: &Secret) -> Result<(), CredentialError> {
        Err(CredentialError::Unavailable("locked".into()))
    }

    fn delete(&self, _: &SecretKey) -> Result<(), CredentialError> {
        Err(CredentialError::Unavailable("locked".into()))
    }
}

#[test]
fn a_key_that_cannot_be_stored_leaves_the_server_as_it_was() {
    let opener: OpenCredentials = Arc::new(|_| CredentialStore::with_backend(Arc::new(Refusing)));
    let system = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let running = run_with(upper(Arc::default()), KEPT, system, opener);
    let client = running.client();
    set(&client, "https://a.example/v1", "m1").unwrap();
    let before = client.server().unwrap();
    assert_eq!(
        put(&client, "https://b.example/v1", "m2", KEY),
        Err(Error::KeyStore(
            "Credential storage is unavailable: locked".into()
        ))
    );
    assert_eq!(client.server().unwrap(), before);
}

#[test]
fn settings_that_cannot_be_saved_leave_the_key_as_it_was() {
    let server = TestServer::start();
    let running = run(upper(Arc::default()), KEPT);
    let client = running.client();
    set(&client, &server.url, "m1").unwrap();
    // A directory where the settings are written through fails the write.
    let blocked = running
        .models
        .join(settings::FILE)
        .with_extension("json.part");
    let fails = || {
        let before = (client.server().unwrap(), saved_key(&running));
        assert!(matches!(
            put(&client, "https://b.example/v1", "m2", OTHER_KEY),
            Err(Error::SettingsNotSaved(_))
        ));
        assert_eq!((client.server().unwrap(), saved_key(&running)), before);
    };

    // With no key yet, none is left behind.
    fs::create_dir(&blocked).unwrap();
    fails();
    fs::remove_dir(&blocked).unwrap();

    save(&client, &server.url, KEY).unwrap();
    fs::create_dir(&blocked).unwrap();
    fails();
    ask_server(&client, &server.url, "x").unwrap();
    assert_eq!(
        server.requests()[0].authorization.as_deref(),
        Some(&*format!("Bearer {KEY}"))
    );
}

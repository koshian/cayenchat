// SPDX-License-Identifier: MPL-2.0
//! The link to one server: TCP, TLS, the line codec, `PING`/`PONG`, the
//! bounded outgoing queue and the order in which the link is closed.
//!
//! [`Link`] owns both halves of the socket, so closing is ours to order:
//! write what is queued (`QUIT` last), close the write side, read the server
//! to its end and only then drop the socket (#234, #1465).
//!
//! The link moves only while it is polled: [`Link`] is the stream of received
//! messages, and each poll also writes what [`Sender`] queued.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{SinkExt as _, Stream, StreamExt as _};
use irc_proto::{
    Command, IrcCodec, Message, Response, charsets::BodyCharsets, error::ProtocolError,
};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, Interval, MissedTickBehavior, Sleep};
use tokio_rustls::TlsConnector;
use tokio_util::codec::{FramedRead, FramedWrite};

/// Most messages waiting to be written.
pub(crate) const MAX_QUEUED_MESSAGES: usize = 1024;
/// Most bytes (serialized length) waiting to be written.
pub(crate) const MAX_QUEUED_BYTES: usize = 1024 * 1024;
/// How often a `PING` of our own goes out once the server has ended its MOTD.
const PING_INTERVAL: Duration = Duration::from_secs(180);
/// How long the server has to answer it. The `PONG` comes after whatever the
/// server has queued for us, so a short wait drops a link that is only busy.
pub(crate) const PING_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub(crate) enum Error {
    Io(std::io::Error),
    /// The host is not a name TLS can verify.
    InvalidDnsName,
    /// A received line is not an IRC message.
    InvalidMessage(ProtocolError),
    PingTimeout,
    OutgoingQueueFull,
    /// The link is gone.
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => f.write_str("an io error occurred"),
            Self::InvalidDnsName => f.write_str("invalid DNS name"),
            Self::InvalidMessage(error) => error.fmt(f),
            Self::PingTimeout => f.write_str("connection reset: no ping response"),
            Self::OutgoingQueueFull => f.write_str("the outgoing queue is full"),
            Self::Closed => f.write_str("the connection is closed"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::InvalidMessage(error) => error.source(),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ProtocolError> for Error {
    fn from(error: ProtocolError) -> Self {
        match error {
            ProtocolError::Io(error) => Self::Io(error),
            other => Self::InvalidMessage(other),
        }
    }
}

/// What waits to be written.
#[derive(Debug, Default)]
struct Usage {
    messages: AtomicUsize,
    bytes: AtomicUsize,
}

impl Usage {
    fn release(&self, weight: usize) {
        self.messages.fetch_sub(1, Ordering::AcqRel);
        self.bytes.fetch_sub(weight, Ordering::AcqRel);
    }
}

/// Queues messages for a [`Link`]. The queue is bounded, so a server that
/// sends `PING` faster than the socket drains cannot pile up replies (#678).
#[derive(Clone)]
pub(crate) struct Sender {
    queue: mpsc::UnboundedSender<(Message, usize)>,
    usage: Arc<Usage>,
}

impl Sender {
    fn new() -> (Self, mpsc::UnboundedReceiver<(Message, usize)>) {
        let (queue, waiting) = mpsc::unbounded_channel();
        let usage = Arc::default();
        (Self { queue, usage }, waiting)
    }

    /// Queues `message`, or fails when the queue is full. `QUIT` is always
    /// admitted: it ends the link and must be written behind any backlog.
    pub(crate) fn send(&self, message: impl Into<Message>) -> Result<(), Error> {
        let message = message.into();
        let weight = message.to_string().len();
        let messages = self.usage.messages.fetch_add(1, Ordering::AcqRel) + 1;
        let bytes = self.usage.bytes.fetch_add(weight, Ordering::AcqRel) + weight;
        let over = messages > MAX_QUEUED_MESSAGES || bytes > MAX_QUEUED_BYTES;
        if over && !matches!(message.command, Command::QUIT(_)) {
            self.usage.release(weight);
            return Err(Error::OutgoingQueueFull);
        }
        self.queue.send((message, weight)).map_err(|_| {
            self.usage.release(weight);
            Error::Closed
        })
    }
}

/// The `PING` of our own that tells a dead link from an idle one.
struct Pinger {
    enabled: bool,
    interval: Interval,
    deadline: Option<Pin<Box<Sleep>>>,
}

impl Pinger {
    fn new() -> Self {
        let mut interval = tokio::time::interval(PING_INTERVAL);
        // One PING after a pause such as sleep, not one per missed tick.
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            enabled: false,
            interval,
            deadline: None,
        }
    }

    /// Ready only with an error: the server did not answer in time, or the
    /// `PING` could not be queued.
    fn poll(&mut self, cx: &mut Context<'_>, sender: &Sender) -> Poll<Error> {
        if let Some(deadline) = self.deadline.as_mut()
            && deadline.as_mut().poll(cx).is_ready()
        {
            return Poll::Ready(Error::PingTimeout);
        }
        // Every tick that is due, so that the timer is registered for the
        // next one.
        while self.interval.poll_tick(cx).is_ready() {
            if !self.enabled {
                continue;
            }
            let data = jiff::Timestamp::now().as_second().to_string();
            if let Err(error) = sender.send(Command::PING(data, None)) {
                return Poll::Ready(error);
            }
            if self.deadline.is_none() {
                let mut deadline =
                    Box::pin(tokio::time::sleep_until(Instant::now() + PING_TIMEOUT));
                let _ = deadline.as_mut().poll(cx);
                self.deadline = Some(deadline);
            }
        }
        Poll::Pending
    }

    /// Answers the server's `PING` and notes its `PONG`.
    fn observe(&mut self, message: &Message, sender: &Sender) -> Result<(), Error> {
        match &message.command {
            Command::Response(Response::RPL_ENDOFMOTD | Response::ERR_NOMOTD, _) => {
                self.enabled = true;
            }
            Command::PING(data, _) => sender.send(Command::PONG(data.clone(), None))?,
            Command::PONG(..) => self.deadline = None,
            _ => {}
        }
        Ok(())
    }
}

trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}

pub(crate) struct Link {
    reader: FramedRead<ReadHalf<Box<dyn Socket>>, IrcCodec>,
    writer: FramedWrite<WriteHalf<Box<dyn Socket>>, IrcCodec>,
    /// Never closes: `sender` is one of its senders.
    waiting: mpsc::UnboundedReceiver<(Message, usize)>,
    sender: Sender,
    pinger: Pinger,
}

/// Where and how to connect.
pub(crate) struct Endpoint<'a> {
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) use_tls: bool,
    pub(crate) verify_tls_certificates: bool,
    /// The encoding of the lines, and of the text to particular targets.
    pub(crate) encoding: &'a str,
    pub(crate) charsets: Arc<dyn BodyCharsets>,
}

impl Link {
    /// Opens the TCP connection, with TLS if asked for.
    pub(crate) async fn connect(endpoint: Endpoint<'_>) -> Result<(Sender, Self), Error> {
        let codec = || IrcCodec::with_charsets(endpoint.encoding, Some(endpoint.charsets.clone()));
        let (decoder, encoder) = (codec()?, codec()?);
        // What TLS needs is made ready before connecting: loading the roots
        // takes a while, and the server should not wait on an open socket.
        let tls = if endpoint.use_tls {
            let name = ServerName::try_from(endpoint.host.to_owned())
                .map_err(|_| Error::InvalidDnsName)?;
            let config = tls_config(endpoint.verify_tls_certificates)?;
            Some((TlsConnector::from(config), name))
        } else {
            None
        };
        let tcp = TcpStream::connect((endpoint.host, endpoint.port)).await?;
        let socket: Box<dyn Socket> = match tls {
            Some((connector, name)) => Box::new(connector.connect(name, tcp).await?),
            None => Box::new(tcp),
        };
        let (read, write) = tokio::io::split(socket);
        let (sender, waiting) = Sender::new();
        let link = Self {
            reader: FramedRead::new(read, decoder),
            writer: FramedWrite::new(write, encoder),
            waiting,
            sender: sender.clone(),
            pinger: Pinger::new(),
        };
        Ok((sender, link))
    }

    /// Writes what is queued. Ready once all of it is on the wire.
    fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        loop {
            match self.writer.poll_ready_unpin(cx) {
                Poll::Ready(ready) => ready?,
                Poll::Pending => return Poll::Pending,
            }
            match self.waiting.poll_recv(cx) {
                Poll::Ready(Some((message, weight))) => {
                    self.sender.usage.release(weight);
                    self.writer.start_send_unpin(message)?;
                }
                Poll::Ready(None) | Poll::Pending => break,
            }
        }
        self.writer.poll_flush_unpin(cx).map_err(Error::from)
    }

    /// Ends the link: writes what is queued, closes the write side (with TLS,
    /// `close_notify` first) and reads the server to its end, discarding what
    /// it says. Dropping a socket with unread data sends RST, which can lose
    /// a `QUIT` not yet delivered.
    ///
    /// Reading goes on while writing, so that a server waiting for us to read
    /// does not stall the write. The end of what the server sends is taken as
    /// the end of the link, even before everything is written: it is assumed
    /// to close only after `QUIT`, and a write after an earlier close would
    /// be reset anyway. The caller bounds the wait.
    pub(crate) async fn close(&mut self) {
        let Self {
            reader,
            writer,
            waiting,
            sender,
            ..
        } = self;
        let write = async {
            while let Ok((message, weight)) = waiting.try_recv() {
                sender.usage.release(weight);
                if writer.feed(message).await.is_err() {
                    break;
                }
            }
            // A failed write leaves only the reading to do.
            let _ = writer.close().await;
            std::future::pending::<()>().await;
        };
        // The bytes are not parsed: nothing is made of them, and a line the
        // codec refuses must not end the reading.
        let read = async {
            let socket = reader.get_mut();
            let mut discarded = [0; 4096];
            while matches!(socket.read(&mut discarded).await, Ok(1..)) {}
        };
        tokio::select! {
            () = read => {}
            () = write => {}
        }
    }
}

/// The messages received. An error ends the link's use, as does `None`.
impl Stream for Link {
    type Item = Result<Message, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if let Poll::Ready(Err(error)) = this.poll_write(cx) {
            return Poll::Ready(Some(Err(error)));
        }
        if let Poll::Ready(error) = this.pinger.poll(cx, &this.sender) {
            return Poll::Ready(Some(Err(error)));
        }
        let message = match this.reader.poll_next_unpin(cx) {
            Poll::Ready(Some(message)) => message.map_err(Error::from),
            Poll::Ready(None) => return Poll::Ready(None),
            Poll::Pending => return Poll::Pending,
        };
        Poll::Ready(Some(message.and_then(|message| {
            this.pinger.observe(&message, &this.sender)?;
            Ok(message)
        })))
    }
}

/// The TLS settings, with the process default crypto provider
/// ([`crate::ensure_tls_crypto_provider`]). Without verification any
/// certificate is taken; the handshake signatures are still checked.
fn tls_config(verify: bool) -> Result<Arc<ClientConfig>, Error> {
    let builder = ClientConfig::builder();
    let config = if verify {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        builder.with_root_certificates(roots).with_no_client_auth()
    } else {
        let provider = CryptoProvider::get_default()
            .ok_or_else(|| std::io::Error::other("no TLS cryptography provider"))?
            .clone();
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(provider)))
            .with_no_client_auth()
    };
    Ok(Arc::new(config))
}

/// For the servers whose certificate the user chose not to verify.
#[derive(Debug)]
struct AcceptAnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pong(data: &str) -> Command {
        Command::PONG(data.to_owned(), None)
    }

    #[test]
    fn the_queue_is_bounded_in_messages_and_admits_quit() {
        let (sender, mut waiting) = Sender::new();
        for _ in 0..MAX_QUEUED_MESSAGES {
            sender.send(pong("x")).unwrap();
        }
        assert!(matches!(
            sender.send(pong("x")),
            Err(Error::OutgoingQueueFull)
        ));
        sender.send(Command::QUIT(None)).unwrap();
        for _ in 0..2 {
            let (_, weight) = waiting.try_recv().unwrap();
            sender.usage.release(weight);
        }
        sender.send(pong("x")).unwrap();
    }

    #[test]
    fn the_queue_is_bounded_in_bytes() {
        let (sender, _waiting) = Sender::new();
        let big = "a".repeat(MAX_QUEUED_BYTES / 4);
        for _ in 0..3 {
            sender.send(pong(&big)).unwrap();
        }
        assert!(matches!(
            sender.send(pong(&big)),
            Err(Error::OutgoingQueueFull)
        ));
        assert!(sender.usage.bytes.load(Ordering::Acquire) <= MAX_QUEUED_BYTES);
    }

    #[test]
    fn a_dropped_link_leaks_no_usage() {
        let (sender, waiting) = Sender::new();
        drop(waiting);
        assert!(matches!(sender.send(pong("x")), Err(Error::Closed)));
        assert_eq!(sender.usage.messages.load(Ordering::Acquire), 0);
        assert_eq!(sender.usage.bytes.load(Ordering::Acquire), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_ping_times_out_after_the_motd() {
        let (sender, mut waiting) = Sender::new();
        let mut pinger = Pinger::new();
        let started = Instant::now();
        let motd_end = Message::from(Command::Response(Response::RPL_ENDOFMOTD, vec![]));
        pinger.observe(&motd_end, &sender).unwrap();
        let error = std::future::poll_fn(|cx| pinger.poll(cx, &sender)).await;
        assert!(matches!(error, Error::PingTimeout));
        // The first tick is immediate, so the deadline counts from there.
        assert_eq!(started.elapsed(), PING_TIMEOUT);
        let (ping, _) = waiting.try_recv().unwrap();
        assert!(matches!(ping.command, Command::PING(..)));
    }
}

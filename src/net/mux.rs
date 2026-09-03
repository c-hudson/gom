//! Telling protocols apart on a single port.
//!
//! GOM listens once and serves telnet, TLS and HTTP from the same socket. Which
//! one a connection is speaking is decided from its first few bytes, which then
//! have to be handed on intact — hence [`PeekStream`], which replays what was
//! read for classification before delegating to the real socket.
//!
//! The awkward case is telnet. An HTTP client sends its request line the moment
//! it connects and a TLS client sends a ClientHello, but a person at a raw
//! telnet prompt may send nothing at all until they type something.
//!
//! Silence used to be taken for telnet after a short wait, and that was wrong
//! in a way that took a while to find. **Speaking first on a connection that
//! might be HTTP is not compatible with HTTP.** A browser opens several
//! connections when it loads a page and uses only some of them; the rest sit
//! idle in its pool, unclassified, and were sent a MUD banner. Later — when
//! somebody had finished typing their name and password — the form was posted
//! on one of those, and arrived after the banner. The browser read the banner
//! as the start of its response, threw the connection away, and did not try
//! again, because a POST is not safe to repeat. Logging in did nothing at all
//! and said nothing anywhere: the server never saw the request.
//!
//! No length of wait fixes that. It would have to outlast a person typing a
//! password, and a raw telnet client sends nothing however long it is given —
//! `telnet` itself sends not one byte, which was checked rather than assumed.
//!
//! So this no longer speaks first. A connection that says nothing is left
//! alone, and the first byte it does send decides what it is: an HTTP request
//! is served, and anything else — including the newline from pressing Enter —
//! is a person, and they are greeted at once. The cost is that somebody at a
//! raw telnet prompt sees nothing until they press a key.
//! `server.greet_silent_telnet` puts the old behaviour back for a server that
//! serves no browsers at all.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncReadExt, ReadBuf};

/// What a connection turned out to be speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Telnet,
    Http,
    /// TLS, whose contents are classified again once the handshake is done.
    Tls,
}

/// Bytes read while classifying. Small: every protocol here is recognisable
/// from its first handful of bytes.
const PEEK_LIMIT: usize = 16;

/// The HTTP methods a browser might open with, each with its trailing space so
/// a person typing `GET` at a telnet prompt is not mistaken for a browser.
const HTTP_METHODS: &[&[u8]] = &[
    b"GET ", b"POST ", b"PUT ", b"HEAD ", b"DELETE ", b"OPTIONS ", b"PATCH ", b"TRACE ",
    b"CONNECT ",
];

/// Classify a connection from its opening bytes.
///
/// `None` means undecided: the bytes so far are consistent with a protocol that
/// needs more of them. The caller reads more, or gives up and calls it telnet.
pub fn classify(bytes: &[u8]) -> Option<Protocol> {
    if bytes.is_empty() {
        return None;
    }

    // A TLS record: handshake type 0x16, then a major version of 3.
    if bytes[0] == 0x16 {
        return match bytes.get(1) {
            Some(0x03) => Some(Protocol::Tls),
            Some(_) => Some(Protocol::Telnet),
            None => None,
        };
    }

    // Telnet negotiation is unambiguous the moment it appears.
    if bytes[0] == 0xFF {
        return Some(Protocol::Telnet);
    }

    let mut could_still_be_http = false;
    for method in HTTP_METHODS {
        if bytes.len() >= method.len() {
            if &bytes[..method.len()] == *method {
                return Some(Protocol::Http);
            }
        } else if method.starts_with(bytes) {
            // A prefix of a method, with more bytes still to come.
            could_still_be_http = true;
        }
    }

    if could_still_be_http {
        None
    } else {
        Some(Protocol::Telnet)
    }
}

/// A stream that replays bytes already taken from it.
///
/// Classification has to consume bytes to look at them. Wrapping the socket
/// this way means whatever handles the connection next reads the stream from
/// its true beginning, so an HTTP parser sees `GET /` and not `/`.
pub struct PeekStream<S> {
    inner: S,
    prefix: Vec<u8>,
    pos: usize,
}

impl<S> PeekStream<S> {
    pub fn new(inner: S, prefix: Vec<u8>) -> Self {
        PeekStream {
            inner,
            prefix,
            pos: 0,
        }
    }

    /// The bytes still waiting to be replayed. Mostly for tests.
    #[allow(dead_code)]
    pub fn buffered(&self) -> &[u8] {
        &self.prefix[self.pos..]
    }

    #[allow(dead_code)]
    pub fn into_inner(self) -> S {
        self.inner
    }

    /// Take the stream apart, keeping the bytes not yet replayed.
    ///
    /// TLS needs the reading and writing halves rejoined for its handshake, so
    /// the peeked ClientHello has to be handed back rather than dropped — it is
    /// the start of the handshake, and without it there is nothing to shake.
    pub fn into_parts(self) -> (S, Vec<u8>) {
        let PeekStream { inner, prefix, pos } = self;
        (inner, prefix[pos.min(prefix.len())..].to_vec())
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PeekStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        if me.pos < me.prefix.len() {
            let pending = &me.prefix[me.pos..];
            let n = pending.len().min(buf.remaining());
            buf.put_slice(&pending[..n]);
            me.pos += n;
            // Freeing the buffer once drained keeps a long-lived connection
            // from holding its opening bytes for its whole life.
            if me.pos == me.prefix.len() {
                me.prefix = Vec::new();
                me.pos = 0;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut me.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PeekStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Work out what a connection is speaking, and hand it back unharmed.
///
/// Waits at most `patience` for enough bytes to decide. A connection that stays
/// quiet is telnet: a person cannot know what to type until they have seen the
/// banner, so silence must not leave them waiting forever.
pub async fn detect<S>(
    mut stream: S,
    patience: Duration,
    greet_the_silent: bool,
) -> io::Result<(Protocol, PeekStream<S>)>
where
    S: AsyncRead + Unpin,
{
    let mut seen = Vec::with_capacity(PEEK_LIMIT);
    let deadline = tokio::time::Instant::now() + patience;

    let protocol = loop {
        if let Some(p) = classify(&seen) {
            break p;
        }
        if seen.len() >= PEEK_LIMIT {
            break Protocol::Telnet;
        }

        let mut chunk = [0u8; PEEK_LIMIT];
        let remaining = PEEK_LIMIT - seen.len();
        let read = if greet_the_silent {
            tokio::time::timeout_at(deadline, stream.read(&mut chunk[..remaining])).await
        } else {
            // No deadline: silence is not evidence, and treating it as
            // evidence is what stopped people logging in. See the note above.
            Ok(stream.read(&mut chunk[..remaining]).await)
        };

        match read {
            // Long enough with nothing decisive, on a server that has been
            // told to greet anyway: take it for a person.
            Err(_elapsed) => break Protocol::Telnet,
            // The other end hung up before saying anything.
            Ok(Ok(0)) => break classify(&seen).unwrap_or(Protocol::Telnet),
            Ok(Ok(n)) => seen.extend_from_slice(&chunk[..n]),
            Ok(Err(e)) => return Err(e),
        }
    };

    Ok((protocol, PeekStream::new(stream, seen)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn http_requests_are_recognized() {
        for method in HTTP_METHODS {
            let line = [method, b"/ HTTP/1.1\r\n".as_slice()].concat();
            assert_eq!(classify(&line), Some(Protocol::Http), "{method:?}");
        }
    }

    #[test]
    fn a_tls_client_hello_is_recognized() {
        // Handshake record, TLS 1.0 record version, then a length.
        assert_eq!(classify(&[0x16, 0x03, 0x01, 0x00, 0x9f]), Some(Protocol::Tls));
        assert_eq!(classify(&[0x16, 0x03, 0x03]), Some(Protocol::Tls));
    }

    #[test]
    fn telnet_negotiation_is_recognized_at_once() {
        // IAC WILL ECHO — no need to wait for anything more.
        assert_eq!(classify(&[0xFF, 0xFB, 0x01]), Some(Protocol::Telnet));
        assert_eq!(classify(&[0xFF]), Some(Protocol::Telnet));
    }

    #[test]
    fn ordinary_typing_is_telnet() {
        for line in ["connect God secret", "look", "north", "@dig Hall=north"] {
            assert_eq!(
                classify(line.as_bytes()),
                Some(Protocol::Telnet),
                "{line:?}"
            );
        }
    }

    #[test]
    fn a_method_without_its_space_is_a_person_typing() {
        // Someone typing GET at the login prompt is not a browser.
        assert_eq!(classify(b"GETting up"), Some(Protocol::Telnet));
        assert_eq!(classify(b"POSTcard"), Some(Protocol::Telnet));
    }

    #[test]
    fn a_partial_method_waits_for_more() {
        // These are prefixes of real methods, so nothing can be decided yet.
        for partial in [b"G".as_slice(), b"GE", b"GET", b"OPTION", b"P", b"PO"] {
            assert_eq!(classify(partial), None, "{partial:?}");
        }
        assert_eq!(classify(b""), None);
        // A lone 0x16 could still become TLS.
        assert_eq!(classify(&[0x16]), None);
    }

    #[test]
    fn a_high_byte_that_is_not_tls_is_telnet() {
        assert_eq!(classify(&[0x16, 0x99]), Some(Protocol::Telnet));
    }

    // ---- PeekStream ----

    async fn read_all<S: AsyncRead + Unpin>(mut s: S) -> Vec<u8> {
        let mut out = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut out)
            .await
            .unwrap();
        out
    }

    #[tokio::test]
    async fn a_peeked_stream_reads_from_its_true_beginning() {
        let source = std::io::Cursor::new(b"/ HTTP/1.1\r\nHost: x\r\n\r\n".to_vec());
        let stream = PeekStream::new(source, b"GET ".to_vec());
        assert_eq!(read_all(stream).await, b"GET / HTTP/1.1\r\nHost: x\r\n\r\n");
    }

    #[tokio::test]
    async fn replay_survives_being_read_a_byte_at_a_time() {
        let source = std::io::Cursor::new(b"CD".to_vec());
        let mut stream = PeekStream::new(source, b"AB".to_vec());
        let mut got = Vec::new();
        let mut one = [0u8; 1];
        loop {
            let n = stream.read(&mut one).await.unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&one[..n]);
        }
        assert_eq!(got, b"ABCD");
    }

    #[tokio::test]
    async fn an_empty_prefix_is_a_plain_passthrough() {
        let source = std::io::Cursor::new(b"hello".to_vec());
        let stream = PeekStream::new(source, Vec::new());
        assert_eq!(read_all(stream).await, b"hello");
    }

    #[tokio::test]
    async fn the_prefix_buffer_is_released_once_drained() {
        let source = std::io::Cursor::new(b"CD".to_vec());
        let mut stream = PeekStream::new(source, b"AB".to_vec());
        assert_eq!(stream.buffered(), b"AB");
        let mut two = [0u8; 2];
        stream.read_exact(&mut two).await.unwrap();
        // Not merely consumed — freed, so a long-lived connection does not hold
        // its opening bytes for its whole life.
        assert!(stream.buffered().is_empty());
    }

    #[tokio::test]
    async fn taking_a_stream_apart_keeps_what_was_not_yet_replayed() {
        let source = std::io::Cursor::new(b"CD".to_vec());
        let stream = PeekStream::new(source, b"AB".to_vec());
        let (_, prefix) = stream.into_parts();
        assert_eq!(prefix, b"AB", "the peeked bytes were dropped");

        // And after a partial read, only the remainder comes back.
        let source = std::io::Cursor::new(b"CD".to_vec());
        let mut stream = PeekStream::new(source, b"AB".to_vec());
        let mut one = [0u8; 1];
        stream.read_exact(&mut one).await.unwrap();
        let (_, prefix) = stream.into_parts();
        assert_eq!(prefix, b"B");
    }

    #[tokio::test]
    async fn writing_through_a_peeked_stream_reaches_the_socket() {
        let (mut near, far) = tokio::io::duplex(64);
        let mut wrapped = PeekStream::new(far, b"ignored".to_vec());
        wrapped.write_all(b"hello").await.unwrap();
        wrapped.flush().await.unwrap();

        let mut got = [0u8; 5];
        near.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hello");
    }

    // ---- detect ----

    const PATIENCE: Duration = Duration::from_millis(120);

    async fn detect_from(bytes: &[u8]) -> (Protocol, Vec<u8>) {
        let (mut near, far) = tokio::io::duplex(1024);
        near.write_all(bytes).await.unwrap();
        drop(near);
        let (protocol, stream) = detect(far, PATIENCE, true).await.unwrap();
        (protocol, read_all(stream).await)
    }

    #[tokio::test]
    async fn detection_recognizes_each_protocol_and_loses_nothing() {
        let http = b"GET /index.html HTTP/1.1\r\n\r\n";
        let (p, replayed) = detect_from(http).await;
        assert_eq!(p, Protocol::Http);
        assert_eq!(replayed, http, "the request line was eaten");

        let tls = [0x16, 0x03, 0x01, 0x00, 0x05, 1, 2, 3, 4, 5];
        let (p, replayed) = detect_from(&tls).await;
        assert_eq!(p, Protocol::Tls);
        assert_eq!(replayed, tls);

        let telnet = b"connect God secret\r\n";
        let (p, replayed) = detect_from(telnet).await;
        assert_eq!(p, Protocol::Telnet);
        assert_eq!(replayed, telnet);
    }

    #[tokio::test]
    async fn a_silent_connection_is_treated_as_telnet() {
        // A person at a raw telnet prompt sends nothing until they type, and
        // cannot know what to type until they have seen the banner.
        let (_near, far) = tokio::io::duplex(1024);
        let started = std::time::Instant::now();
        let (protocol, stream) = detect(far, PATIENCE, true).await.unwrap();
        assert_eq!(protocol, Protocol::Telnet);
        assert!(stream.buffered().is_empty());
        assert!(started.elapsed() >= PATIENCE, "gave up too early");
        assert!(started.elapsed() < PATIENCE * 8, "waited far too long");
    }

    #[tokio::test]
    async fn a_quiet_connection_is_left_alone_and_can_still_be_http() {
        // The bug this exists for. A browser opens several connections when it
        // loads a page and uses only some of them; the rest sit idle in its
        // pool. One that had been sent a MUD banner swallowed the login form
        // when it was finally used — the browser read the banner as the start
        // of its response, threw the connection away, and did not try again,
        // because a POST is not safe to repeat. Logging in did nothing at all
        // and said nothing anywhere.
        let (mut near, far) = tokio::io::duplex(1024);
        let waited = PATIENCE * 6;
        tokio::spawn(async move {
            tokio::time::sleep(waited).await;
            near.write_all(b"POST /login HTTP/1.1\r\n\r\n").await.unwrap();
            near.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let (protocol, stream) = detect(far, PATIENCE, false).await.unwrap();
        assert_eq!(
            protocol,
            Protocol::Http,
            "a connection held open across somebody typing was taken for telnet"
        );
        let replayed = read_all(stream).await;
        assert!(replayed.starts_with(b"POST /login"), "{replayed:?}");
    }

    #[tokio::test]
    async fn the_first_byte_decides_it_however_long_it_takes_to_arrive() {
        // And the other half: a person at a telnet prompt is known the moment
        // they press anything at all, including Enter.
        let (mut near, far) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            tokio::time::sleep(PATIENCE * 6).await;
            near.write_all(b"\r\n").await.unwrap();
            near.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let (protocol, _) = detect(far, PATIENCE, false).await.unwrap();
        assert_eq!(protocol, Protocol::Telnet);
    }

    #[tokio::test]
    async fn a_server_with_no_browsers_can_still_greet_the_silent() {
        // The old behaviour, kept for a server where there is no HTTP to be
        // incompatible with.
        let (near, far) = tokio::io::duplex(1024);
        let started = tokio::time::Instant::now();
        let (protocol, _) = detect(far, PATIENCE, true).await.unwrap();
        assert_eq!(protocol, Protocol::Telnet);
        assert!(started.elapsed() >= PATIENCE);
        drop(near);
    }

    #[tokio::test]
    async fn a_connection_that_hangs_up_immediately_is_not_an_error() {
        let (near, far) = tokio::io::duplex(1024);
        drop(near);
        let (protocol, _) = detect(far, PATIENCE, true).await.unwrap();
        assert_eq!(protocol, Protocol::Telnet);
    }

    #[tokio::test]
    async fn a_request_split_across_packets_is_still_recognized() {
        let (mut near, far) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            // A browser would not really do this, but a proxy might.
            near.write_all(b"GE").await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            near.write_all(b"T /x HTTP/1.1\r\n\r\n").await.unwrap();
            near.flush().await.unwrap();
            // Hold the connection open so read_to_end sees the whole thing.
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let (protocol, stream) = detect(far, Duration::from_millis(500), true).await.unwrap();
        assert_eq!(protocol, Protocol::Http);
        let replayed = read_all(stream).await;
        assert!(replayed.starts_with(b"GET /x"), "{replayed:?}");
    }

    #[tokio::test]
    async fn a_long_opening_line_that_decides_nothing_is_telnet() {
        // More than PEEK_LIMIT bytes of something that is not a method.
        let (p, _) = detect_from(b"OPTIONALLY a very long line indeed").await;
        assert_eq!(p, Protocol::Telnet);
    }
}

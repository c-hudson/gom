//! The single most distinctive claim in the design: telnet, telnet over TLS,
//! HTTP and HTTPS all arrive on one port and are told apart by the server.
//!
//! Unit tests cover the classifier's decisions on byte patterns. Only a test
//! like this one covers the whole path — accept, peek, replay the peeked bytes
//! to whichever handler wins, and, for TLS, do it a second time inside the
//! finished handshake.

mod harness;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use harness::{Options, Server, says};
use tokio_rustls::rustls::{self, pki_types::ServerName};

/// Send a raw request and read the reply until the far end falls quiet.
///
/// The read timeouts around here are generous on purpose: verifying a password
/// is argon2, which is slow by design, and several of these suites run servers
/// side by side. A short timeout would make the suite flaky and blame the
/// server for it.
fn exchange<S: Read + Write>(stream: &mut S, request: &str) -> String {
    stream.write_all(request.as_bytes()).expect("writing");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                reply.extend_from_slice(&buffer[..n]);
                // The login page is small and arrives in one go; once headers
                // and a body are in hand there is nothing more to wait for.
                if reply.windows(4).any(|w| w == b"\r\n\r\n") && reply.len() > 200 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&reply).into_owned()
}

/// Trust exactly the certificate this server generated for itself.
///
/// Turning verification off would have been shorter, but then the test would
/// pass against a server presenting anything at all. This way it also proves
/// the certificate the server made is the one it serves.
fn tls_client(server: &Server) -> rustls::ClientConfig {
    let pem = std::fs::read(server.data_dir.join("cert.pem")).expect("reading the server's cert");
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut pem.as_slice()) {
        roots.add(cert.expect("a certificate in cert.pem")).expect("trusting it");
    }
    rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn tls_connect(server: &Server) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    tls_connect_asking(server, &[])
}

/// A TLS connection that asks for these application protocols by ALPN.
///
/// A browser asks for `http/1.1`; a MUD client asks for nothing, which is
/// what [`tls_connect`] does.
fn tls_connect_asking(
    server: &Server,
    alpn: &[&[u8]],
) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    let mut config = tls_client(server);
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let config = Arc::new(config);
    let name = ServerName::try_from("localhost").expect("a valid server name");
    let connection = rustls::ClientConnection::new(config, name).expect("starting the handshake");
    let socket = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    socket
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    rustls::StreamOwned::new(connection, socket)
}

#[test]
fn one_port_serves_all_four_protocols() {
    let server = Server::start_with(
        "one-port",
        Options {
            tls: true,
            ..Options::default()
        },
    );

    // 1. Plain telnet. Silence is *not* evidence — a connection that has said
    //    nothing might be one a browser opened and left idle — so the client
    //    says hello, which is what a person does by pressing Enter.
    let mut telnet = server.telnet();
    says(&telnet.banner(), "Test GOM");

    // 2. Plain HTTP, on that same port.
    let mut http = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    http.set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    let page = exchange(&mut http, "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    says(&page, "200 OK");
    says(&page, "<form");
    says(&page, "password");

    // 3. HTTPS: the handshake succeeds against the server's own certificate,
    //    and what is inside is then recognised as HTTP.
    let mut https = tls_connect_asking(&server, &[b"http/1.1"]);
    let secure_page = exchange(
        &mut https,
        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    says(&secure_page, "200 OK");
    says(&secure_page, "<form");

    // 4. Telnet inside TLS: classified a second time after the handshake, and
    //    greeted on the same terms.
    let mut secure_telnet = tls_connect(&server);
    secure_telnet.write_all(b"\r\n").expect("opening the connection");
    let mut banner = Vec::new();
    let mut buffer = [0u8; 4096];
    for _ in 0..12 {
        match secure_telnet.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                banner.extend_from_slice(&buffer[..n]);
                if !banner.is_empty() {
                    break;
                }
            }
            Err(_) => continue,
        }
    }
    let banner = String::from_utf8_lossy(&banner).into_owned();
    says(&banner, "Test GOM");
    says(&banner, "connect");

    // And the encrypted terminal is a working session, not just a banner.
    write!(
        secure_telnet,
        "connect God {}\r\n",
        harness::GOD_PASSWORD
    )
    .expect("writing");
    secure_telnet.flush().expect("flushing");
    let mut arrival = Vec::new();
    for _ in 0..12 {
        match secure_telnet.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                arrival.extend_from_slice(&buffer[..n]);
                if !arrival.is_empty() {
                    break;
                }
            }
            Err(_) => continue,
        }
    }
    says(&String::from_utf8_lossy(&arrival), "Limbo");
}

#[test]
fn the_web_refuses_a_wrong_password_and_accepts_a_right_one() {
    let server = Server::start("web-login");

    let mut refused = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    refused
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    let body = "name=God&password=wrong";
    let reply = exchange(
        &mut refused,
        &format!(
            "POST /login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    );
    says(&reply, "401");
    harness::does_not_say(&reply, "Set-Cookie");

    let mut accepted = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    accepted
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    let body = format!("name=God&password={}", harness::GOD_PASSWORD);
    let reply = exchange(
        &mut accepted,
        &format!(
            "POST /login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    );
    says(&reply, "303");
    says(&reply, "Set-Cookie");
    // The cookie is not reachable from script, and is not sent across sites.
    says(&reply, "HttpOnly");
    says(&reply, "SameSite=Strict");
}

/// Read whatever arrives within `wait`, or nothing.
fn read_within<S: Read>(stream: &mut S, wait: Duration) -> String {
    let deadline = std::time::Instant::now() + wait;
    let mut got = Vec::new();
    let mut buffer = [0u8; 4096];
    while std::time::Instant::now() < deadline {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                got.extend_from_slice(&buffer[..n]);
                break;
            }
            Err(_) => continue,
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[test]
fn a_mud_client_over_tls_is_greeted_without_speaking_first() {
    let server = Server::start_with(
        "tls-greeting",
        Options {
            tls: true,
            ..Options::default()
        },
    );

    // What Mudlet or TinTin++ does with TLS ticked: shake hands, ask for no
    // application protocol, and wait for the banner.
    let mut mud = tls_connect(&server);
    mud.sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("setting a read timeout");
    let banner = read_within(&mut mud, Duration::from_secs(20));
    says(&banner, "Test GOM");
    says(&banner, "connect");

    write!(mud, "connect God {}\r\n", harness::GOD_PASSWORD).expect("writing");
    mud.flush().expect("flushing");
    says(&read_within(&mut mud, Duration::from_secs(30)), "Limbo");

    // A browser asks for HTTP by ALPN, and one that has opened a connection
    // and not used it yet must not be sent a banner it would take for a reply.
    let mut browser = tls_connect_asking(&server, &[b"http/1.1"]);
    browser
        .sock
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("setting a read timeout");
    let unasked = read_within(&mut browser, Duration::from_secs(2));
    assert!(unasked.is_empty(), "a silent browser connection was greeted: {unasked:?}");
    browser
        .sock
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    let page = exchange(
        &mut browser,
        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    says(&page, "200 OK");
}

#[test]
fn the_telnet_only_port_greets_at_once_and_the_main_port_still_waits() {
    let server = Server::start_with(
        "telnet-port",
        Options {
            telnet_port: true,
            ..Options::default()
        },
    );

    // Straight telnet, nothing typed: the login screen arrives on its own,
    // because nothing but a person ever connects here.
    let mut person = harness::Telnet::connect(server.telnet_port());
    let banner = person.read_for(Duration::from_secs(6));
    says(&banner, "Test GOM");
    says(&banner, "connect");
    says(&person.send_slow(&format!("connect God {}", harness::GOD_PASSWORD)), "Limbo");

    // The main port is as it was: silence is left alone, because it could be a
    // browser, and pressing Enter is what gets the screen.
    let mut shared = server.telnet();
    let quiet = shared.read_for(Duration::from_millis(1500));
    assert!(quiet.is_empty(), "the shared port spoke first: {quiet:?}");
    says(&shared.banner(), "Test GOM");

    // And it still serves the web.
    let mut http = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    let reply = exchange(&mut http, "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply:.200}");
}

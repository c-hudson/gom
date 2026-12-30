//! The page is built into the server.
//!
//! Every server these tests start runs in a directory of its own with no `web`
//! folder near it, so everything else in the suite already shows that the
//! built-in page works. What is here is what is particular to it: the tags a
//! browser and `/version` are given, and that a folder named in an old
//! configuration is ignored rather than served — which is the mistake the
//! built-in page exists to make impossible.

mod harness;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use harness::{Options, Scratch, Server};

fn request(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    stream.write_all(request.as_bytes()).expect("sending");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

fn get(port: u16, path: &str, extra: &str) -> String {
    request(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{extra}\r\n"),
    )
}

fn header<'a>(reply: &'a str, name: &str) -> Option<&'a str> {
    let head = reply.split("\r\n\r\n").next().unwrap_or_default();
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn server_with_web(label: &str, web: &str) -> Server {
    Server::start_with(
        label,
        Options {
            extra_config: web.to_string(),
            ..Options::default()
        },
    )
}

#[test]
fn the_page_comes_out_of_the_server_with_a_tag_it_honours() {
    let server = Server::start("page");
    let reply = get(server.port, "/app.js", "");
    assert!(reply.starts_with("HTTP/1.1 200"), "{}", &reply[..200.min(reply.len())]);
    assert!(header(&reply, "content-type").unwrap().starts_with("application/javascript"));
    // The page this was built from, with the one thing the server writes into
    // it as it goes: which version it is.
    let tag = header(&reply, "etag").expect("no tag").to_string();
    let built_in = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.js")).unwrap();
    let stamped = built_in.replace("__GOM_TAG__", tag.trim_matches('"'));
    assert!(reply.ends_with(&stamped), "what was served is not the page this was built from");
    assert!(reply.contains(&format!("export const TAG = {tag};")), "the desktop does not say which it is");

    // The same tag twice, a 304 when the browser already has it, and the tag
    // `/version` gives for the same file.
    assert_eq!(header(&get(server.port, "/app.js", ""), "etag"), Some(tag.as_str()));
    let again = get(server.port, "/app.js", &format!("If-None-Match: {tag}\r\n"));
    assert!(again.starts_with("HTTP/1.1 304"), "{again}");
    let version = get(server.port, "/version", "");
    assert!(version.contains(&format!("\"app\":{}", serde_json::to_string(&tag).unwrap())), "{version}");

    // Text is compressed for a browser that says it can read that.
    let squeezed = get(server.port, "/desktop.css", "Accept-Encoding: gzip\r\n");
    assert_eq!(header(&squeezed, "content-encoding"), Some("gzip"));

    // And the pictures that come with it.
    let scene = get(server.port, "/assets/backgrounds/library.jpg", "");
    assert!(scene.starts_with("HTTP/1.1 200"));
    assert_eq!(header(&scene, "content-type"), Some("image/jpeg"));
    assert!(get(server.port, "/no-such-file.js", "").starts_with("HTTP/1.1 404"));
}

/// Log in through the form, as a browser does, and hand back the cookie.
fn log_in(port: u16, name: &str, password: &str) -> String {
    let body = format!("name={name}&password={password}");
    let reply = request(
        port,
        &format!(
            "POST /login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    header(&reply, "set-cookie")
        .and_then(|cookie| cookie.split(';').next())
        .unwrap_or_else(|| panic!("no cookie was set:\n{reply}"))
        .to_string()
}

/// The tag `/version` gives a part, without its quotes.
fn version_of(version: &str, part: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(version.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    value[part].as_str().unwrap().trim_matches('"').to_string()
}

#[test]
fn the_page_names_the_version_of_everything_it_loads_and_is_never_kept() {
    // Chrome, going back through its history, used the page, the shell and
    // the desktop it had kept without asking anybody — `no-cache` on all of
    // them — and ran the old desktop against the new server. So the page is
    // never kept, and it asks for each of the others by its version.
    let server = Server::start("page-versions");
    let cookie = log_in(server.port, "God", harness::GOD_PASSWORD);
    let page = get(server.port, "/", &format!("Cookie: {cookie}\r\n"));
    assert!(page.starts_with("HTTP/1.1 200"), "{}", &page[..200.min(page.len())]);
    assert_eq!(header(&page, "cache-control"), Some("no-store"), "the page may be kept");
    assert!(header(&page, "etag").is_none(), "a page with no store has no tag to revalidate");
    assert!(!page.contains("__GOM_TAG"), "a marker was left in the page");

    let version = get(server.port, "/version", "");
    let (page_tag, shell, app, css) = (
        version_of(&version, "page"),
        version_of(&version, "shell"),
        version_of(&version, "app"),
        version_of(&version, "css"),
    );
    for wanted in [
        format!(r#"<meta name="gom-page" content="{page_tag}">"#),
        format!(r#"<meta name="gom-app" content="{app}">"#),
        format!(r#"href="/desktop.css?v={css}""#),
        format!(r#"src="/shell.js?v={shell}""#),
    ] {
        assert!(page.contains(&wanted), "the page does not say {wanted}");
    }

    // Each of the others says which it is, as it is sent, and still answers a
    // browser that has it with a 304.
    let sent = get(server.port, &format!("/shell.js?v={shell}"), "");
    assert!(sent.contains(&format!(r#"const SHELL_TAG = "{shell}";"#)), "the shell does not say which it is");
    let sheet = get(server.port, "/desktop.css", "");
    assert!(sheet.contains(&format!(r#"--gom-tag: "{css}";"#)), "the stylesheet does not say which it is");
    let again = get(server.port, "/shell.js", &format!("If-None-Match: \"{shell}\"\r\n"));
    assert!(again.starts_with("HTTP/1.1 304"), "{again}");

    // And the login page asks for the stylesheet by its version too.
    let login = get(server.port, "/", "");
    assert!(login.contains(&format!(r#"href="/desktop.css?v={css}""#)), "the login page's stylesheet is not versioned");
}

#[test]
fn a_web_folder_named_by_an_old_configuration_is_not_served() {
    let stale = Scratch::new("stale-web");
    std::fs::write(stale.path.join("app.js"), "// an old page").unwrap();
    let server = server_with_web(
        "old-root",
        &format!("root = {:?}\n", stale.path.display().to_string()),
    );
    let reply = get(server.port, "/app.js", "");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(!reply.contains("an old page"), "a folder left over from before was served");
    assert!(
        server.log().contains("[web] root is ignored"),
        "nobody was told the setting is ignored"
    );
}

#[test]
fn a_folder_being_worked_on_is_served_when_asked_for() {
    let dev = Scratch::new("dev-web");
    std::fs::write(dev.path.join("app.js"), "// a page being worked on").unwrap();
    let server = server_with_web(
        "dev-root",
        &format!("dev_root = {:?}\n", dev.path.display().to_string()),
    );
    assert!(get(server.port, "/app.js", "").ends_with("// a page being worked on"));
    // Anything it does not have still comes from the built-in page.
    assert!(get(server.port, "/desktop.css", "").starts_with("HTTP/1.1 200"));
}

//! Letting a script reach outside the world.
//!
//! A script that asks for a web page cannot simply wait for it: the machine it
//! is running on serves everyone, and a page can take seconds to arrive. So the
//! request is handed to a task of its own and the script is **parked** — off
//! the run queue entirely — until an answer comes back.
//!
//! Where a script may reach is decided before anything is sent, by the profile
//! of whoever owns it. God-owned objects may reach anywhere; everyone else may
//! reach only what a profile names, and by default that is nowhere at all.

use std::time::Duration;

use tokio::sync::mpsc;

/// Identifies one outstanding request.
pub type RequestId = u64;

/// What a script asked the outside world for.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: RequestId,
    /// `get` or `post`.
    pub method: Method,
    pub url: String,
    /// What to send, for a post.
    pub body: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    /// Open a socket, say one thing, and read what comes back.
    ///
    /// One exchange rather than a lasting conversation. A script that held a
    /// connection open would need somewhere to keep it and some way to be told
    /// when it broke, and neither is worth the complication for the things
    /// this is actually for: asking another server a question.
    Telnet,
}

impl Method {
    pub fn parse(word: &str) -> Option<Method> {
        match word.trim().to_lowercase().as_str() {
            "get" | "http" | "https" | "fetch" => Some(Method::Get),
            "post" => Some(Method::Post),
            "telnet" | "connect" => Some(Method::Telnet),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Telnet => "TELNET",
        }
    }
}

/// What came back.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub id: RequestId,
    /// The body, or the reason there is none.
    pub result: Result<String, String>,
}

/// Limits an outside request runs under.
#[derive(Debug, Clone, Copy)]
pub struct NetLimits {
    pub timeout: Duration,
    /// Most bytes accepted from a reply.
    ///
    /// A world's memory is not the far end's to spend, and a reply with no
    /// length that never ends would otherwise fill it.
    pub max_bytes: u64,
}

impl Default for NetLimits {
    fn default() -> Self {
        NetLimits {
            timeout: Duration::from_secs(30),
            max_bytes: 1_048_576,
        }
    }
}

/// The port used when a telnet address does not name one.
pub const DEFAULT_TELNET_PORT: u16 = 23;

/// Split a plain `host` or `host:port` address.
///
/// Kept separate from [`host_of`] because a telnet address is not a URL and
/// pretending otherwise would mean accepting `https://` in front of something
/// that is not the web.
pub fn address_of(target: &str) -> Option<(String, u16)> {
    let target = target.trim();
    if target.is_empty() || target.contains("://") || target.contains('@') || target.contains('/')
    {
        return None;
    }
    match target.rsplit_once(':') {
        Some((host, port)) => {
            let host = host.trim();
            let port: u16 = port.trim().parse().ok()?;
            if host.is_empty() || port == 0 {
                return None;
            }
            Some((host.to_lowercase(), port))
        }
        None => Some((target.to_lowercase(), DEFAULT_TELNET_PORT)),
    }
}

/// The host part of a URL, for checking against an allowlist.
///
/// Written by hand rather than pulled from a crate, because what counts as the
/// host for a permission check should be obvious from reading it. Anything
/// unusual is refused rather than guessed at.
pub fn host_of(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|a| !a.is_empty())?;
    // Credentials in a URL are refused outright: `evil.com@trusted.net` reads
    // as trusted.net to a person and as evil.com to nothing at all, and a
    // permission check should never turn on that kind of subtlety.
    if authority.contains('@') {
        return None;
    }
    let host = authority.split(':').next()?;
    if host.is_empty() {
        return None;
    }
    Some(host.to_lowercase())
}

/// Carries requests out and answers back.
///
/// The scheduler holds one of these. Requests go out through a channel so that
/// making one never blocks the world lock, and answers come back the same way.
pub struct Fetcher {
    outgoing: mpsc::UnboundedSender<Request>,
    incoming: mpsc::UnboundedReceiver<Answer>,
    next_id: RequestId,
}

impl Fetcher {
    /// Build a fetcher and the channels a runner needs to serve it.
    pub fn new() -> (
        Fetcher,
        mpsc::UnboundedReceiver<Request>,
        mpsc::UnboundedSender<Answer>,
    ) {
        let (outgoing, requests) = mpsc::unbounded_channel();
        let (answers, incoming) = mpsc::unbounded_channel();
        (
            Fetcher {
                outgoing,
                incoming,
                next_id: 1,
            },
            requests,
            answers,
        )
    }

    /// Take an identifier for a request about to be made.
    pub fn next_id(&mut self) -> RequestId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Send a request on its way. Never blocks.
    pub fn send(&self, request: Request) {
        // A closed channel means the runner is gone, which happens only during
        // shutdown; the script will simply never be answered, and shutdown will
        // take it with everything else.
        let _ = self.outgoing.send(request);
    }

    /// Everything that has come back since last time.
    pub fn drain(&mut self) -> Vec<Answer> {
        let mut answers = Vec::new();
        while let Ok(answer) = self.incoming.try_recv() {
            answers.push(answer);
        }
        answers
    }
}

/// Serve requests until the channel closes.
///
/// Each request is its own task, so a slow far end delays only the script that
/// asked, and one that never answers is cut off by the timeout.
pub async fn run(
    mut requests: mpsc::UnboundedReceiver<Request>,
    answers: mpsc::UnboundedSender<Answer>,
    limits: NetLimits,
) {
    let client = match reqwest::Client::builder()
        .timeout(limits.timeout)
        .user_agent("gom/0.1")
        // A world's own machine is not a script's to explore, and a redirect
        // is the easiest way to be sent somewhere the allowlist never saw.
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            tracing::error!(error = %e, "scripts cannot reach outside: no http client");
            return;
        }
    };

    while let Some(request) = requests.recv().await {
        let client = client.clone();
        let answers = answers.clone();
        tokio::spawn(async move {
            let id = request.id;
            let result = match request.method {
                Method::Telnet => exchange(request, limits).await,
                _ => fetch(&client, request, limits).await,
            };
            let _ = answers.send(Answer { id, result });
        });
    }
}

/// Connect, say one thing, and read what comes back.
///
/// Reading stops at the first of three things: the far end closing, the size
/// cap, or a lull. The lull matters most — a server that answers and then waits
/// for more would otherwise hold the script until the whole timeout expired.
async fn exchange(request: Request, limits: NetLimits) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (host, port) = address_of(&request.url).ok_or_else(|| {
        format!("\"{}\" is not an address I can reach", request.url)
    })?;

    let connecting = tokio::net::TcpStream::connect((host.as_str(), port));
    let mut stream = tokio::time::timeout(limits.timeout, connecting)
        .await
        .map_err(|_| "it did not answer in time".to_string())?
        .map_err(|e| format!("I could not reach it: {e}"))?;

    if let Some(body) = request.body.filter(|b| !b.is_empty()) {
        let line = format!("{body}\r\n");
        tokio::time::timeout(limits.timeout, stream.write_all(line.as_bytes()))
            .await
            .map_err(|_| "it would not listen in time".to_string())?
            .map_err(|e| format!("I could not say anything to it: {e}"))?;
    }

    // How long to wait for more once something has arrived.
    let lull = Duration::from_millis(500);
    let deadline = tokio::time::Instant::now() + limits.timeout;

    let mut collected: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = limits.max_bytes.saturating_sub(collected.len() as u64);
        if remaining == 0 {
            break;
        }
        let wait = if collected.is_empty() {
            // Nothing yet, so wait as long as the whole request may take.
            deadline.saturating_duration_since(tokio::time::Instant::now())
        } else {
            lull
        };
        if wait.is_zero() {
            break;
        }

        match tokio::time::timeout(wait, stream.read(&mut chunk)).await {
            // A lull, or the deadline: what has arrived is the answer.
            Err(_) => break,
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                let take = n.min(remaining as usize);
                collected.extend_from_slice(&chunk[..take]);
            }
            Ok(Err(e)) => {
                if collected.is_empty() {
                    return Err(format!("I could not read from it: {e}"));
                }
                break;
            }
        }
    }

    // Telnet negotiation is not something a script should have to know about.
    let cleaned = crate::net::telnet::strip_telnet(&collected);
    Ok(String::from_utf8_lossy(&cleaned).into_owned())
}

async fn fetch(
    client: &reqwest::Client,
    request: Request,
    limits: NetLimits,
) -> Result<String, String> {
    let building = match request.method {
        Method::Get => client.get(&request.url),
        Method::Post => {
            let body = request.body.unwrap_or_default();
            client.post(&request.url).body(body)
        }
        // Handled by `exchange`, which is chosen before this is reached.
        Method::Telnet => return Err("that is not a web request".into()),
    };

    let response = building.send().await.map_err(|e| {
        // reqwest's own wording mentions types and modules; a script author
        // wants to know what happened, not which crate noticed.
        if e.is_timeout() {
            "it did not answer in time".to_string()
        } else if e.is_connect() {
            "I could not reach it".to_string()
        } else {
            format!("the request failed: {e}")
        }
    })?;

    let status = response.status();
    // Checked before reading: a page that says "not found" in ten megabytes of
    // HTML is not worth reading before saying so.
    if !status.is_success() {
        return Err(format!("it answered {}", status.as_u16()));
    }

    if let Some(length) = response.content_length()
        && length > limits.max_bytes
    {
        return Err(format!(
            "the answer is {length} bytes, and no more than {} are allowed",
            limits.max_bytes
        ));
    }

    let body = response
        .text()
        .await
        .map_err(|e| format!("I could not read the answer: {e}"))?;

    // Checked again after reading, for a reply that never said how long it was.
    if body.len() as u64 > limits.max_bytes {
        return Err(format!(
            "the answer is longer than the {} bytes allowed",
            limits.max_bytes
        ));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_name_is_taken_from_its_url() {
        assert_eq!(host_of("https://example.com/api"), Some("example.com".into()));
        assert_eq!(host_of("http://example.com"), Some("example.com".into()));
        assert_eq!(
            host_of("https://api.example.com:8443/v1?x=1"),
            Some("api.example.com".into())
        );
        // Case never decides a permission.
        assert_eq!(host_of("HTTPS://Example.COM/x"), Some("example.com".into()));
    }

    #[test]
    fn only_http_and_https_are_recognized() {
        // A script has no business opening a file or a mail client.
        assert_eq!(host_of("file:///etc/passwd"), None);
        assert_eq!(host_of("ftp://example.com"), None);
        assert_eq!(host_of("mailto:someone@example.com"), None);
        assert_eq!(host_of("example.com"), None);
        assert_eq!(host_of(""), None);
    }

    #[test]
    fn a_url_carrying_credentials_is_refused_outright() {
        // `evil.com@trusted.net` reads as trusted.net to a person, and a
        // permission check must never turn on that kind of subtlety.
        assert_eq!(host_of("https://evil.com@trusted.net/"), None);
        assert_eq!(host_of("https://user:pass@example.com/"), None);
    }

    #[test]
    fn a_url_with_no_host_is_refused() {
        assert_eq!(host_of("https:///path"), None);
        assert_eq!(host_of("https://:8080/"), None);
    }

    #[test]
    fn a_method_is_recognized_by_the_word_a_script_would_use() {
        assert_eq!(Method::parse("get"), Some(Method::Get));
        assert_eq!(Method::parse("http"), Some(Method::Get));
        assert_eq!(Method::parse("HTTPS"), Some(Method::Get));
        assert_eq!(Method::parse("post"), Some(Method::Post));
        assert_eq!(Method::parse("telnet"), Some(Method::Telnet));
        assert_eq!(Method::parse("connect"), Some(Method::Telnet));
        assert_eq!(Method::parse("delete"), None);
    }

    #[test]
    fn a_telnet_address_is_a_host_and_a_port() {
        assert_eq!(
            address_of("example.com:4201"),
            Some(("example.com".into(), 4201))
        );
        // Without a port, the one telnet has always used.
        assert_eq!(
            address_of("example.com"),
            Some(("example.com".into(), DEFAULT_TELNET_PORT))
        );
        assert_eq!(address_of("EXAMPLE.COM:23"), Some(("example.com".into(), 23)));
        assert_eq!(address_of(" 10.0.0.1:9000 "), Some(("10.0.0.1".into(), 9000)));
    }

    #[test]
    fn a_telnet_address_is_not_a_url() {
        // Pretending otherwise would mean accepting https:// in front of
        // something that is not the web.
        assert_eq!(address_of("https://example.com"), None);
        assert_eq!(address_of("example.com/path"), None);
        assert_eq!(address_of("user@example.com"), None);
        assert_eq!(address_of(""), None);
        assert_eq!(address_of("example.com:0"), None);
        assert_eq!(address_of("example.com:notaport"), None);
        assert_eq!(address_of(":23"), None);
    }

    #[tokio::test]
    async fn requests_go_out_and_answers_come_back() {
        let (mut fetcher, mut requests, answers) = Fetcher::new();
        let id = fetcher.next_id();
        assert_eq!(id, 1);
        assert_eq!(fetcher.next_id(), 2, "identifiers must not repeat");

        fetcher.send(Request {
            id,
            method: Method::Get,
            url: "https://example.com".into(),
            body: None,
        });

        let sent = requests.recv().await.expect("nothing was sent");
        assert_eq!(sent.id, id);

        answers
            .send(Answer {
                id,
                result: Ok("hello".into()),
            })
            .unwrap();
        // Given a moment for the channel, which is enough on an unbounded one.
        tokio::task::yield_now().await;
        let back = fetcher.drain();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].result, Ok("hello".into()));
        assert!(fetcher.drain().is_empty(), "an answer was taken twice");
    }

    #[tokio::test]
    async fn sending_with_nobody_listening_does_not_panic() {
        // Which is what shutdown looks like from here.
        let (fetcher, requests, _answers) = Fetcher::new();
        drop(requests);
        fetcher.send(Request {
            id: 1,
            method: Method::Get,
            url: "https://example.com".into(),
            body: None,
        });
    }
}

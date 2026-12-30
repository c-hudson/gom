//! Relaying internet radio to the rooms that are playing it.
//!
//! The world says which rooms have a station on and who is standing in them
//! ([`crate::ipc::protocol::RadioRoom`], pushed whole like the Doom table);
//! this half holds that state in the gate, fetches each station **once**,
//! and fans the stream out at `/radio/<room>` to everyone the world named.
//! The page never sees a station's real address: the room hears one stream
//! however many are listening, the station sees one listener however big the
//! room, and an `http://` stream still plays on an `https://` page.
//!
//! This is the gate's first outbound HTTP, and the addresses it fetches were
//! picked by players, so it trusts nothing: schemes are http and https only,
//! every hostname is resolved and its addresses checked against the private
//! ranges before a byte is sent, the vetted address is pinned so a DNS that
//! answers differently the second time changes nothing, and redirects are
//! followed by hand, each hop vetted like the first.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;

use crate::db::object::Dbref;
use crate::ipc::protocol::RadioRoom;

/// How many chunks of sound are kept for a listener who falls behind.
///
/// A chunk is whatever a packet from the station carried, often a few
/// kilobytes, so this is counted generously: sixty-four was a few seconds of a
/// 320 kbps station, and a listener whose Wi-Fi paused for longer jumped
/// forward. A thousand is half a minute or more, shared by the whole room
/// rather than held per listener. Past it, a lagging listener still skips to
/// what is kept, which for radio is the right thing and the cheap thing.
const KEPT_CHUNKS: usize = 1024;

/// How much of what was just played a newcomer is handed at once.
///
/// Without it a listener starts with an empty buffer, the bytes arrive exactly
/// as fast as they are played, and the buffer never grows: any jitter between
/// the station and the speaker is a gap. Icecast sends new listeners a burst
/// for exactly this reason. A quarter of a megabyte is about sixteen seconds
/// at 128 kbps and six at 320 — a cushion the browser keeps for as long as it
/// listens, at the cost of hearing the room that many seconds late.
const BURST_BYTES: usize = 256 * 1024;

/// How long a station may send nothing before it is taken for dropped and
/// tried again. A connection that hangs open in silence would otherwise be a
/// room on the air with nothing playing, for ever.
const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(15);

/// How often a dead station is tried again once the quick retries are spent.
const RETRY_SLOWLY: std::time::Duration = std::time::Duration::from_secs(30);

/// What a station has just played, kept for whoever tunes in next.
#[derive(Default)]
struct Recent {
    chunks: VecDeque<axum::body::Bytes>,
    bytes: usize,
}

impl Recent {
    fn keep(&mut self, chunk: axum::body::Bytes) {
        self.bytes += chunk.len();
        self.chunks.push_back(chunk);
        // Never empty: one chunk larger than the whole burst is still the
        // most recent sound there is.
        while self.bytes > BURST_BYTES && self.chunks.len() > 1 {
            if let Some(old) = self.chunks.pop_front() {
                self.bytes -= old.len();
            }
        }
    }

    fn forget(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
    }
}

/// One room's sound: the live feed and the moments just behind it.
///
/// Both behind one lock on purpose. A chunk is kept and sent under it, and a
/// newcomer copies what is kept and subscribes under it, so the burst and the
/// live feed meet exactly — nothing missed between them, nothing heard twice.
#[derive(Clone)]
struct Air {
    /// Listeners subscribe; the fetch task sends. Dropped when the room goes
    /// off the air, which ends every listener's response body cleanly.
    sound: broadcast::Sender<axum::body::Bytes>,
    recent: Arc<Mutex<Recent>>,
}

impl Air {
    fn new() -> Air {
        let (sound, _) = broadcast::channel(KEPT_CHUNKS);
        Air {
            sound,
            recent: Arc::new(Mutex::new(Recent::default())),
        }
    }

    fn play(&self, chunk: axum::body::Bytes) {
        // Nobody listening is not an error: the room may be between
        // listeners for a moment.
        match self.recent.lock() {
            Ok(mut recent) => {
                recent.keep(chunk.clone());
                let _ = self.sound.send(chunk);
            }
            Err(_) => {
                let _ = self.sound.send(chunk);
            }
        }
    }

    /// What was just played, and the live feed from the very next chunk on.
    fn join(&self) -> (Vec<axum::body::Bytes>, broadcast::Receiver<axum::body::Bytes>) {
        match self.recent.lock() {
            Ok(recent) => (recent.chunks.iter().cloned().collect(), self.sound.subscribe()),
            Err(_) => (Vec::new(), self.sound.subscribe()),
        }
    }

    /// The station was lost and found again: what came before the gap is not
    /// the same stream, and a newcomer starts from the station's own start.
    fn gap(&self) {
        if let Ok(mut recent) = self.recent.lock() {
            recent.forget();
        }
    }
}

/// What a listener is handed: the moments just played, the live feed, the
/// content type, and whether the station is answering right now.
pub struct Tuned {
    pub burst: Vec<axum::body::Bytes>,
    pub feed: broadcast::Receiver<axum::body::Bytes>,
    pub content_type: String,
    pub down: bool,
}

/// One room's relay, as the gate holds it.
struct OnAir {
    url: String,
    listeners: Vec<Dbref>,
    air: Air,
    /// What the upstream said its bytes are, once known.
    content_type: Arc<Mutex<String>>,
    /// Set when the station cannot be reached, so the route can answer 503
    /// now rather than an open silence.
    down: Arc<std::sync::atomic::AtomicBool>,
    /// Ends the fetch task when the room goes off the air.
    stop: tokio::sync::watch::Sender<bool>,
}

/// Every room on the air. Held by the gate the way the Doom hall is.
#[derive(Default)]
pub struct Tuner {
    rooms: Mutex<HashMap<Dbref, OnAir>>,
}

impl Tuner {
    /// The world's whole table, replacing this one. Rooms that vanished stop;
    /// rooms that changed station restart; rooms that merely changed
    /// listeners keep their stream.
    pub fn retune(&self, table: Vec<RadioRoom>, config: &crate::config::Config) {
        let Ok(mut rooms) = self.rooms.lock() else { return };
        let wanted: HashMap<Dbref, RadioRoom> =
            table.into_iter().map(|r| (r.room, r)).collect();
        rooms.retain(|room, aired| {
            let keep = wanted.get(room).is_some_and(|w| w.url == aired.url);
            if !keep {
                let _ = aired.stop.send(true);
            }
            keep
        });
        for (room, entry) in wanted {
            match rooms.get_mut(&room) {
                Some(aired) => aired.listeners = entry.listeners,
                None => {
                    if !config.radio.enabled {
                        continue;
                    }
                    rooms.insert(room, Self::tune_in(entry, config));
                }
            }
        }
    }

    /// Everything off. A new world knows nothing of what was playing, and
    /// will say again what should be.
    pub fn stop_all(&self) {
        if let Ok(mut rooms) = self.rooms.lock() {
            for (_, aired) in rooms.drain() {
                let _ = aired.stop.send(true);
            }
        }
    }

    /// Whether this person may listen to this room's relay.
    pub fn may_listen(&self, room: Dbref, who: Dbref) -> bool {
        self.rooms
            .lock()
            .ok()
            .is_some_and(|rooms| rooms.get(&room).is_some_and(|a| a.listeners.contains(&who)))
    }

    /// A listener's own feed: the moments just played, the live chunks after
    /// them, the content type, and whether the station is reachable right now.
    pub fn listen(&self, room: Dbref) -> Option<Tuned> {
        let rooms = self.rooms.lock().ok()?;
        let aired = rooms.get(&room)?;
        let content_type = aired
            .content_type
            .lock()
            .map(|t| t.clone())
            .unwrap_or_else(|_| "audio/mpeg".to_string());
        let down = aired.down.load(std::sync::atomic::Ordering::Relaxed);
        let (burst, feed) = aired.air.join();
        Some(Tuned {
            burst,
            feed,
            content_type,
            down,
        })
    }

    /// Start one room's fetch task.
    fn tune_in(entry: RadioRoom, config: &crate::config::Config) -> OnAir {
        let air = Air::new();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let content_type = Arc::new(Mutex::new("audio/mpeg".to_string()));
        let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(relay(
            entry.url.clone(),
            air.clone(),
            Arc::clone(&content_type),
            Arc::clone(&down),
            stopped,
            config.radio.allow_private,
        ));
        OnAir {
            url: entry.url,
            listeners: entry.listeners,
            air,
            content_type,
            down,
            stop,
        }
    }
}

/// Fetch one station for as long as the room is on the air.
///
/// The stream drops sometimes — stations restart, networks hiccup — so this
/// tries again quickly a few times and then patiently for as long as the
/// room still wants it. While it is down the room's route answers 503, which
/// the page reads as "the station has gone quiet"; a listener already
/// connected simply waits, and hears the station again when it comes back.
async fn relay(
    url: String,
    air: Air,
    content_type: Arc<Mutex<String>>,
    down: Arc<std::sync::atomic::AtomicBool>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    allow_private: bool,
) {
    let mut pauses = [1u64, 2, 4].iter();
    loop {
        if *stopped.borrow() {
            return;
        }
        let played = tokio::select! {
            outcome = play_through(&url, &air, &content_type, &down, allow_private) => outcome,
            _ = stopped.changed() => return,
        };
        match played {
            // A stream that ran and then ended: start the quick retries over.
            Ok(()) => {
                pauses = [1u64, 2, 4].iter();
            }
            Err(why) => {
                tracing::info!(url, why, "a radio station could not be played");
            }
        }
        down.store(true, std::sync::atomic::Ordering::Relaxed);
        air.gap();
        let wait = std::time::Duration::from_secs(pauses.next().copied().unwrap_or(0))
            .max(std::time::Duration::from_secs(1))
            .min(RETRY_SLOWLY);
        let wait = if pauses.len() == 0 { RETRY_SLOWLY } else { wait };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = stopped.changed() => return,
        }
    }
}

/// One connection to the station, until it ends.
async fn play_through(
    url: &str,
    air: &Air,
    content_type: &Arc<Mutex<String>>,
    down: &std::sync::atomic::AtomicBool,
    allow_private: bool,
) -> Result<(), String> {
    let mut address = url.to_string();
    // Redirects by hand, each hop vetted like the first: an automatic
    // follow is the easiest way to be sent somewhere the vetting never saw.
    for _hop in 0..3 {
        let (host, pinned) = vetted(&address, allow_private).await?;
        let mut client = reqwest::Client::builder()
            .user_agent(concat!("gom/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(pin) = pinned {
            client = client.resolve(&host, pin);
        }
        let client = client.build().map_err(|e| e.to_string())?;
        let response = client.get(&address).send().await.map_err(|e| e.to_string())?;

        if response.status().is_redirection() {
            let Some(to) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err("a redirect with nowhere to go".into());
            };
            address = to.to_string();
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("the station answered {}", response.status()));
        }
        if let Some(said) = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            && let Ok(mut held) = content_type.lock()
        {
            // Only the type, never the station's other ideas.
            *held = said.split(';').next().unwrap_or("audio/mpeg").trim().to_string();
        }
        // Answering again. Without this a station that dropped once was
        // refused to every newcomer for as long as the room stayed on it.
        down.store(false, std::sync::atomic::Ordering::Relaxed);
        let mut response = response;
        loop {
            match tokio::time::timeout(QUIET_FOR, response.chunk()).await {
                Ok(Ok(Some(chunk))) => air.play(chunk),
                Ok(Ok(None)) => return Ok(()),
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => return Err("the station went quiet".into()),
            }
        }
    }
    Err("too many redirects".into())
}

/// The host of an address, and the resolved address to pin it to — refused
/// outright when any of its addresses is private.
async fn vetted(url: &str, allow_private: bool) -> Result<(String, Option<std::net::SocketAddr>), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "not a web address".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http and https play".into());
    }
    let Some(host) = parsed.host_str().map(str::to_string) else {
        return Err("an address with no host".into());
    };
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(literal) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !allow_private && !public(literal) {
            return Err("that station is not on the public internet".into());
        }
        // A literal needs no pin: there is no name to re-resolve.
        return Ok((host, None));
    }
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| format!("could not look up the station: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("the station's name has no address".into());
    }
    if !allow_private && addrs.iter().any(|a| !public(a.ip())) {
        return Err("that station is not on the public internet".into());
    }
    Ok((host, addrs.first().copied()))
}

/// Whether an address is on the public internet.
///
/// The relay fetches addresses players picked, so anything that could reach
/// the server's own neighbourhood — loopback, RFC 1918, link-local, unique
/// local, multicast, unspecified — is refused unless the operator has said
/// their LAN is fair game.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_documentation()
                // Carrier-grade NAT, 100.64/10: inside somebody's network.
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return public(IpAddr::V4(mapped));
            }
            !(v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unspecified()
                // fe80::/10 link-local and fc00::/7 unique local.
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || (v6.segments()[0] & 0xfe00) == 0xfc00)
        }
    }
}

// ---- Finding stations: the world's half ----
//
// The search runs in the world process, where the settings and the sessions
// are, through channels like the script fetcher's: asking never blocks the
// world lock, and answers are picked up on the tick.

/// One search somebody asked for.
#[derive(Debug)]
pub struct Ask {
    pub session: u64,
    pub query: String,
    /// The directory to ask, read from the settings at ask time.
    pub directory: String,
}

/// What came back for them.
#[derive(Debug)]
pub struct Found {
    pub session: u64,
    pub outcome: Result<Vec<Station>, String>,
}

/// One station, as the window lists it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Station {
    pub name: String,
    pub url: String,
    pub codec: String,
    pub bitrate: u32,
    pub country: String,
    pub votes: u64,
}

/// Carries searches out and stations back. The hub holds one.
pub struct Searcher {
    outgoing: tokio::sync::mpsc::UnboundedSender<Ask>,
    incoming: tokio::sync::mpsc::UnboundedReceiver<Found>,
}

impl Searcher {
    pub fn new() -> (
        Searcher,
        tokio::sync::mpsc::UnboundedReceiver<Ask>,
        tokio::sync::mpsc::UnboundedSender<Found>,
    ) {
        let (outgoing, requests) = tokio::sync::mpsc::unbounded_channel();
        let (answers, incoming) = tokio::sync::mpsc::unbounded_channel();
        (Searcher { outgoing, incoming }, requests, answers)
    }

    pub fn want(&self, ask: Ask) {
        let _ = self.outgoing.send(ask);
    }

    pub fn drain(&mut self) -> Vec<Found> {
        let mut found = Vec::new();
        while let Ok(answer) = self.incoming.try_recv() {
            found.push(answer);
        }
        found
    }
}

/// Serve searches for as long as the world runs.
pub async fn search(
    mut requests: tokio::sync::mpsc::UnboundedReceiver<Ask>,
    answers: tokio::sync::mpsc::UnboundedSender<Found>,
) {
    let client = reqwest::Client::builder()
        .user_agent(concat!("gom/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok();
    while let Some(ask) = requests.recv().await {
        let Some(client) = client.as_ref() else { break };
        let address = format!(
            "{}/json/stations/search?name={}&hidebroken=true&order=votes&reverse=true&limit=40",
            ask.directory.trim_end_matches('/'),
            urlencoded(&ask.query),
        );
        let outcome = match client.get(&address).send().await {
            Ok(response) if response.status().is_success() => match response.text().await {
                Ok(body) => Ok(parse_stations(&body)),
                Err(e) => Err(format!("the directory's answer broke off: {e}")),
            },
            Ok(response) => Err(format!("the directory answered {}", response.status())),
            Err(e) => Err(format!("could not reach the directory: {e}")),
        };
        let _ = answers.send(Found { session: ask.session, outcome });
    }
}

/// The handful of characters that would change what the request means.
fn urlencoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The directory's answer, kept to what a browser can actually play.
///
/// Radio Browser is community-run, so what comes back is data, not gospel:
/// only http(s) addresses survive, only codecs the audio element plays, and
/// only the first fifteen — a window of five hundred stations helps nobody.
pub fn parse_stations(body: &str) -> Vec<Station> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(body) else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|entry| {
            let url = entry["url_resolved"]
                .as_str()
                .filter(|u| !u.is_empty())
                .or_else(|| entry["url"].as_str())?
                .trim()
                .to_string();
            if !crate::net::music::playable_url(&url) {
                return None;
            }
            let codec = entry["codec"].as_str().unwrap_or_default().to_string();
            let plays = ["mp3", "aac", "aac+", "ogg", "opus"]
                .iter()
                .any(|c| codec.eq_ignore_ascii_case(c));
            if !plays {
                return None;
            }
            let name: String = entry["name"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            if name.is_empty() {
                return None;
            }
            Some(Station {
                name,
                url,
                codec,
                bitrate: entry["bitrate"].as_u64().unwrap_or(0) as u32,
                country: entry["countrycode"].as_str().unwrap_or_default().to_string(),
                votes: entry["votes"].as_u64().unwrap_or(0),
            })
        })
        .take(15)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(n: i64, url: &str, listeners: &[i64]) -> RadioRoom {
        RadioRoom {
            room: Dbref::new(n),
            url: url.to_string(),
            name: "Test FM".to_string(),
            listeners: listeners.iter().map(|d| Dbref::new(*d)).collect(),
        }
    }

    #[test]
    fn the_directorys_answer_is_kept_to_what_a_browser_plays() {
        let body = r#"[
            {"name":"Adroit Jazz","url":"http://x/a","url_resolved":"https://icecast.example/jazz","codec":"MP3","bitrate":320,"countrycode":"US","votes":183109},
            {"name":"Windows Media One","url_resolved":"https://wm.example/s","codec":"WMA","bitrate":64,"countrycode":"DE","votes":500},
            {"name":"Sneaky","url_resolved":"javascript:alert(1)","codec":"MP3","bitrate":128,"countrycode":"","votes":2},
            {"name":"  ","url_resolved":"https://blank.example/s","codec":"MP3","bitrate":128,"countrycode":"","votes":2},
            {"name":"Opus HD","url_resolved":"https://icecast.example/opus","codec":"OPUS","bitrate":192,"countrycode":"US","votes":75267}
        ]"#;
        let stations = parse_stations(body);
        assert_eq!(stations.len(), 2, "{stations:?}");
        assert_eq!(stations[0].name, "Adroit Jazz");
        assert_eq!(stations[0].url, "https://icecast.example/jazz");
        assert_eq!(stations[1].codec, "OPUS");
        assert!(parse_stations("not json at all").is_empty());
        assert!(parse_stations("{}").is_empty());
    }

    #[test]
    fn private_addresses_are_not_stations() {
        for bad in [
            "127.0.0.1", "10.0.0.1", "172.16.3.4", "192.168.2.6", "169.254.1.1",
            "100.64.0.1", "0.0.0.0", "255.255.255.255", "224.0.0.1", "192.0.2.5",
            "::1", "::", "fe80::1", "fc00::1", "fd12::34", "ff02::1", "::ffff:10.0.0.1",
        ] {
            assert!(!public(bad.parse().unwrap()), "{bad} passed as public");
        }
        for good in ["93.184.216.34", "8.8.8.8", "2606:2800:220:1::1", "::ffff:8.8.8.8"] {
            assert!(public(good.parse().unwrap()), "{good} read as private");
        }
    }

    #[tokio::test]
    async fn vetting_refuses_what_the_relay_must_never_fetch() {
        for bad in [
            "ftp://example.org/stream",
            "file:///etc/passwd",
            "http://127.0.0.1:8000/stream",
            "http://[::1]:8000/stream",
            "http://192.168.2.6/stream",
        ] {
            assert!(vetted(bad, false).await.is_err(), "{bad} was allowed");
        }
        // And the operator's own LAN, once they have said so.
        assert!(vetted("http://192.168.2.6:8000/s", true).await.is_ok());
    }

    fn chunk(n: u32) -> axum::body::Bytes {
        axum::body::Bytes::from(n.to_be_bytes().to_vec())
    }

    fn number(chunk: &axum::body::Bytes) -> u32 {
        u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
    }

    #[test]
    fn what_is_kept_for_a_newcomer_never_grows_past_the_burst() {
        let mut recent = Recent::default();
        for _ in 0..1000 {
            recent.keep(axum::body::Bytes::from(vec![1u8; 1000]));
        }
        assert!(recent.bytes <= BURST_BYTES, "{} kept", recent.bytes);
        assert!(recent.bytes > BURST_BYTES - 1000, "{} kept", recent.bytes);
        assert_eq!(recent.bytes, recent.chunks.iter().map(|c| c.len()).sum::<usize>());
        // One chunk larger than the whole burst is still the latest sound.
        recent.keep(axum::body::Bytes::from(vec![0u8; BURST_BYTES * 2]));
        assert_eq!(recent.chunks.len(), 1);
        assert_eq!(recent.bytes, BURST_BYTES * 2);
    }

    #[test]
    fn a_newcomer_hears_the_last_moments_and_then_the_live_feed() {
        let air = Air::new();
        for n in 0..10 {
            air.play(chunk(n));
        }
        let (burst, mut feed) = air.join();
        for n in 10..20 {
            air.play(chunk(n));
        }
        let mut heard: Vec<u32> = burst.iter().map(number).collect();
        while let Ok(c) = feed.try_recv() {
            heard.push(number(&c));
        }
        assert_eq!(heard, (0..20).collect::<Vec<u32>>());

        // After the station was lost and found, a newcomer starts afresh.
        air.gap();
        let (burst, _) = air.join();
        assert!(burst.is_empty());
    }

    #[test]
    fn joining_while_the_station_plays_misses_nothing_and_doubles_nothing() {
        // The reason keeping, sending, copying and subscribing share a lock.
        // The station plays flat out while a listener joins again and again;
        // wherever a join lands, the first live chunk must be the one right
        // after the burst's last.
        use std::sync::atomic::{AtomicBool, Ordering};
        fn big(n: u32) -> axum::body::Bytes {
            let mut bytes = vec![0u8; 32 * 1024];
            bytes[..4].copy_from_slice(&n.to_be_bytes());
            axum::body::Bytes::from(bytes)
        }
        let air = Air::new();
        let done = Arc::new(AtomicBool::new(false));
        let station = {
            let (air, done) = (air.clone(), Arc::clone(&done));
            std::thread::spawn(move || {
                let mut n = 0u32;
                while !done.load(Ordering::Relaxed) {
                    air.play(big(n));
                    n += 1;
                }
            })
        };
        let mut seams = 0;
        while seams < 20_000 {
            let (burst, mut feed) = air.join();
            let Some(last) = burst.last().map(number) else { continue };
            let numbers: Vec<u32> = burst.iter().map(number).collect();
            assert!(
                numbers.windows(2).all(|w| w[1] == w[0] + 1),
                "the burst itself has a hole"
            );
            let first_live = loop {
                match feed.try_recv() {
                    Ok(c) => break Some(number(&c)),
                    Err(broadcast::error::TryRecvError::Empty) => std::hint::spin_loop(),
                    // This thread was put to sleep while the station played a
                    // channel's worth on a busy machine: that join says
                    // nothing about the seam, so take another.
                    Err(broadcast::error::TryRecvError::Lagged(_)) => break None,
                    Err(e) => panic!("{e:?}"),
                }
            };
            let Some(first_live) = first_live else { continue };
            assert_eq!(first_live, last + 1, "the burst and the live feed do not meet");
            seams += 1;
        }
        done.store(true, Ordering::Relaxed);
        station.join().expect("the station fell over");
    }

    #[tokio::test]
    async fn the_table_replaces_and_listeners_follow() {
        let tuner = Tuner::default();
        let config = crate::config::Config::default();
        tuner.retune(vec![room(2, "http://a.example/s", &[5, 6])], &config);
        assert!(tuner.may_listen(Dbref::new(2), Dbref::new(5)));
        assert!(!tuner.may_listen(Dbref::new(2), Dbref::new(7)));
        assert!(tuner.listen(Dbref::new(2)).is_some());

        // Somebody walked out; the stream stays, the door closes on them.
        tuner.retune(vec![room(2, "http://a.example/s", &[6])], &config);
        assert!(!tuner.may_listen(Dbref::new(2), Dbref::new(5)));
        assert!(tuner.may_listen(Dbref::new(2), Dbref::new(6)));

        // A different station restarts the room; a missing room stops it.
        tuner.retune(vec![room(2, "http://b.example/s", &[6])], &config);
        assert!(tuner.may_listen(Dbref::new(2), Dbref::new(6)));
        tuner.retune(vec![], &config);
        assert!(tuner.listen(Dbref::new(2)).is_none());

        // Off means no new rooms come on the air.
        let mut off = crate::config::Config::default();
        off.radio.enabled = false;
        tuner.retune(vec![room(2, "http://a.example/s", &[6])], &off);
        assert!(tuner.listen(Dbref::new(2)).is_none());

        // And a new world silences everything.
        tuner.retune(vec![room(3, "http://a.example/s", &[6])], &config);
        tuner.stop_all();
        assert!(tuner.listen(Dbref::new(3)).is_none());
    }
}

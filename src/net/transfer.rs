//! Files handed from one person to another.
//!
//! Somebody drags a file out of their own machine and drops it on a face in
//! the title bar. The file is kept, a virus checker reads it, and only once the
//! checker has passed it is the person whose face it was told there is
//! anything to have. They take it or decline it; a picture, a sound or a video
//! they may look at first.
//!
//! ## Nothing here is part of the world
//!
//! The bytes are kept in a store of their own under `data/transfers/`, and the
//! records of who sent what to whom beside them as one small file each. Not in
//! the world, and not in the world's blob store, for three reasons that each
//! alone would have been enough:
//!
//! * The world's store is swept of anything the world does not name, and would
//!   delete a file on its way to somebody.
//! * It names a file by its contents, so the same bytes sent here and worn as
//!   somebody's picture are one file — and throwing away a declined offer
//!   would throw away the picture.
//! * What the world stores goes into the journal and the nightly snapshot. A
//!   file nobody has checked has no business in a backup.
//!
//! The records are files rather than something held only in memory because an
//! offer lasts a day and the world is replaced on every `@reload`.
//!
//! ## Who is told what
//!
//! The recipient hears nothing until the checker says the file is clean. A
//! file it refuses is thrown away and only the sender is told, with the name
//! of what was found; the person it was meant for never learns it existed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::blob::{BlobHash, Blobs};
use crate::db::object::{Dbref, ObjType};
use crate::ipc::protocol::{Reply, Span};
use crate::net::Hub;
use crate::perm;
use crate::scan::{Answer, Request, Scanner, Verdict};

/// How often offers are looked over for any that have run out.
const SWEEP_SECS: i64 = 60;

/// Where one transfer has got to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Being read by the checker. Only the sender knows it exists.
    Scanning,
    /// Passed, and waiting on the recipient.
    Offered,
    /// Taken, and there to be fetched again until it runs out.
    Accepted,
    // The rest are endings. A record in one of them is told to whoever
    // needs to hear it and then thrown away with its file.
    Declined,
    Withdrawn,
    Infected,
    Failed,
    Expired,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Scanning => "scanning",
            State::Offered => "offered",
            State::Accepted => "accepted",
            State::Declined => "declined",
            State::Withdrawn => "withdrawn",
            State::Infected => "infected",
            State::Failed => "failed",
            State::Expired => "expired",
        }
    }
}

/// One file on its way from one person to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    /// Random, and never the hash: an id somebody can read in a URL should
    /// say nothing about what the file is or whether anybody else has it.
    pub id: String,
    pub from: Dbref,
    pub to: Dbref,
    /// Made safe to show and to put in a download. See [`clean_name`].
    pub name: String,
    pub size: u64,
    pub hash: BlobHash,
    /// What it is, when the bytes say it is a picture, a sound or a video.
    #[serde(default)]
    pub kind: Option<String>,
    /// The copy of a picture made for looking at, and its type.
    #[serde(default)]
    pub view: Option<BlobHash>,
    #[serde(default)]
    pub view_type: Option<String>,
    pub state: State,
    pub created: i64,
    pub expires: i64,
    /// The secret in the link a recipient on a terminal is sent, which does
    /// the work a cookie does for a browser. Random and unrelated to the id,
    /// so the id in a page's address says nothing that would open the link.
    #[serde(default)]
    pub key: Option<String>,
}

impl Record {
    /// Whether there is anything the recipient may look at in the page.
    fn viewable(&self) -> bool {
        let kind = self.kind.as_deref().unwrap_or_default();
        match kind.split('/').next() {
            Some("image") => self.view.is_some(),
            Some("audio" | "video") => true,
            _ => false,
        }
    }
}

/// The numbers the configuration sets.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_bytes: usize,
    pub expire_secs: i64,
    pub outstanding: usize,
    /// How large a picture may be decoded to make the copy to look at.
    pub media: crate::media::Limits,
    /// This server's address from outside, with no trailing slash. Empty
    /// when nobody has said, and then no link can be sent as text.
    pub public_url: String,
}

impl Limits {
    pub fn from_config(config: &crate::config::Config) -> Limits {
        Limits {
            max_bytes: config.transfer.max_bytes,
            expire_secs: config.transfer.expire_secs as i64,
            outstanding: config.transfer.outstanding_per_sender,
            media: crate::media::Limits {
                max_bytes: config.transfer.max_bytes,
                max_pixels: config.web.max_upload_pixels,
                // A file sent to somebody is limited by what a file may weigh,
                // animated or not.
                max_animation_bytes: config.transfer.max_bytes,
                ..config.media_limits()
            },
            public_url: config.web.public_url.trim().trim_end_matches('/').to_string(),
        }
    }
}

/// Every transfer, and where their files are.
pub struct Transfers {
    store: Blobs,
    offers: PathBuf,
    records: HashMap<String, Record>,
    pub limits: Limits,
    last_swept: i64,
}

impl Transfers {
    /// Read what a previous world left, and clear away anything it left half
    /// done.
    pub fn open(dir: &Path, limits: Limits) -> anyhow::Result<Transfers> {
        let offers = dir.join("offers");
        std::fs::create_dir_all(&offers)?;
        let mut records = HashMap::new();
        for entry in std::fs::read_dir(&offers)?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                // A `.part` left by a write that never finished.
                let _ = std::fs::remove_file(&path);
                continue;
            }
            match std::fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(serde_json::from_slice::<Record>(&bytes)?))
            {
                Ok(record) if valid_id(&record.id) => {
                    records.insert(record.id.clone(), record);
                }
                _ => {
                    tracing::warn!(path = %path.display(), "an unreadable transfer was removed");
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let transfers = Transfers {
            store: Blobs::new(dir.join("blobs")),
            offers,
            records,
            limits,
            last_swept: 0,
        };
        // Files no record names: a send that was cut off between the file
        // being kept and its record being written, or a record that went and
        // took nothing with it. Either way nobody can ever be given them.
        for hash in transfers.store.list()? {
            if !transfers.uses(&hash) {
                let _ = transfers.store.purge(&hash);
            }
        }
        Ok(transfers)
    }

    fn uses(&self, hash: &BlobHash) -> bool {
        self.records
            .values()
            .any(|r| &r.hash == hash || r.view.as_ref() == Some(hash))
    }

    fn save(&self, record: &Record) -> anyhow::Result<()> {
        let path = self.offers.join(format!("{}.json", record.id));
        let temporary = path.with_extension("part");
        std::fs::write(&temporary, serde_json::to_vec(record)?)?;
        std::fs::rename(&temporary, &path)?;
        Ok(())
    }

    /// Throw one away, with its files unless another transfer has the same
    /// bytes.
    fn remove(&mut self, id: &str) -> Option<Record> {
        let record = self.records.remove(id)?;
        let _ = std::fs::remove_file(self.offers.join(format!("{id}.json")));
        for hash in [Some(&record.hash), record.view.as_ref()].into_iter().flatten() {
            if !self.uses(hash) {
                let _ = self.store.purge(hash);
            }
        }
        Some(record)
    }

    /// Files this person has being checked or waiting on an answer.
    fn outstanding_for(&self, from: Dbref) -> usize {
        self.records
            .values()
            .filter(|r| r.from == from)
            .filter(|r| matches!(r.state, State::Scanning | State::Offered))
            .count()
    }
}

/// Whether a string could be one of our ids: 32 lowercase hex characters.
///
/// Checked before an id is ever used to name a file, and by the gate before
/// the world is asked about one.
pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// A file's name, fit to show and to hand back in a download.
///
/// The browser's name for a file is somebody else's machine talking, and it
/// goes into a window and a `Content-Disposition` header on a third machine.
/// So: the last part of any path, nothing that is not printable, none of the
/// characters that reorder text on screen — `invoice\u{202e}gpj.exe` reads as
/// a JPEG and is not one — no quotes, and not too long. What is left keeps its
/// extension, because the person receiving it will want to know what it is.
pub fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let kept: String = last
        .chars()
        .filter(|c| !c.is_control())
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .filter(|c| !matches!(c, '"' | '\u{feff}'))
        .take(120)
        .collect();
    let kept = kept.trim().to_string();
    if kept.trim_matches('.').is_empty() {
        "file".to_string()
    } else {
        kept
    }
}

/// A `Content-Disposition` for a file of this name.
///
/// Both forms, as RFC 6266 recommends: `filename` with anything outside
/// printable ASCII replaced, for old clients, and `filename*` percent-encoded
/// as UTF-8 for everything else. Nothing that could end the header or the
/// quoted string survives into either.
pub fn content_disposition(kind: &str, name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("{kind}; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

/// What kind of thing the bytes say they are, if it is one that can be looked
/// at in a page.
pub(crate) fn kind_of(bytes: &[u8]) -> Option<String> {
    if let Some(t) = crate::net::pictures::audio_type(bytes)
        .or_else(|| crate::net::pictures::video_type(bytes))
    {
        return Some(t.to_string());
    }
    use image::ImageFormat;
    let format = image::guess_format(bytes).ok()?;
    let t = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        _ => return None,
    };
    Some(t.to_string())
}

fn refused(message: impl Into<String>) -> Reply {
    Reply::Refused {
        message: message.into(),
    }
}

/// Take a file somebody has dropped on somebody else.
///
/// The world's half of `POST /transfer/to/<n>`. The shape of
/// [`crate::net::pictures::answer_upload`]: everything that can be decided
/// without the file is decided under the lock, the file is written with the
/// lock let go, and the record is made under it again.
pub fn answer_transfer(
    hub: &crate::net::Shared,
    who: Dbref,
    to: Dbref,
    name: &str,
    bytes: Vec<u8>,
) -> Reply {
    let (store, limits, to_name) = {
        let Ok(hub) = hub.lock() else {
            return Reply::Away;
        };
        let (Some(transfers), Some(scanner)) = (hub.transfers.as_ref(), hub.scanner.as_ref())
        else {
            return refused("Sending files is not switched on here.");
        };
        if !scanner.configured() {
            return refused(
                "Sending files is not switched on here: there is nothing to check them for viruses.",
            );
        }
        let world = &hub.world;
        if !perm::may_run(world, who, "@upload") {
            return refused("You are not allowed to send files.");
        }
        if bytes.is_empty() {
            return refused("That file is empty.");
        }
        if bytes.len() > transfers.limits.max_bytes {
            return refused(format!(
                "That file is {}, and the most that can be sent is {}.",
                crate::media::bytes_in_words(bytes.len()),
                crate::media::bytes_in_words(transfers.limits.max_bytes)
            ));
        }
        let Some(recipient) = world.get(to).filter(|o| o.otype == ObjType::Player) else {
            return refused("Files can only be sent to people.");
        };
        if to == who {
            return refused("You already have that file.");
        }
        if !hub.presence.is_connected(to) {
            return refused(format!("{} is not connected.", recipient.name));
        }
        // A terminal has no Accept button. It can be sent a link instead, but
        // only if this server knows the address to put in one.
        if !hub.on_a_page(to) && transfers.limits.public_url.is_empty() {
            return refused(format!(
                "{} is on a terminal, which has nowhere to accept a file, and this \
                 server has no web address to send them a link with.",
                recipient.name
            ));
        }
        if world.get(who).map(|o| o.location) != Some(recipient.location) {
            return refused(format!("{} is not here.", recipient.name));
        }
        let waiting = transfers.outstanding_for(who);
        if waiting >= transfers.limits.outstanding {
            return refused(format!(
                "You already have {waiting} file{} on the way, and {} at a time is the limit.",
                if waiting == 1 { "" } else { "s" },
                transfers.limits.outstanding
            ));
        }
        (
            transfers.store.clone(),
            transfers.limits.clone(),
            recipient.name.clone(),
        )
    };

    // Written with nobody waiting on it: this can be sixty-four megabytes.
    let hash = match store.put(&bytes) {
        Ok(hash) => hash,
        Err(e) => {
            tracing::error!("a file sent could not be kept: {e:#}");
            return refused("The file could not be kept. Try again in a moment.");
        }
    };
    let kind = kind_of(&bytes);
    let picture = kind.as_deref().is_some_and(|k| k.starts_with("image/"));
    let size = bytes.len() as u64;
    drop(bytes);

    let Ok(mut hub) = hub.lock() else {
        return Reply::Away;
    };
    let created = now();
    let record = Record {
        id: new_id(),
        from: who,
        to,
        name: clean_name(name),
        size,
        hash: hash.clone(),
        kind,
        view: None,
        view_type: None,
        state: State::Scanning,
        created,
        expires: created + limits.expire_secs,
        key: Some(new_id()),
    };
    let id = record.id.clone();
    let Some(transfers) = hub.transfers.as_mut() else {
        return Reply::Away;
    };
    transfers.records.insert(id.clone(), record.clone());
    if let Err(e) = transfers.save(&record) {
        tracing::error!("a transfer could not be written down: {e:#}");
        transfers.remove(&id);
        return refused("The file could not be kept. Try again in a moment.");
    }
    let request = Request {
        id: id.clone(),
        store,
        hash,
        picture,
        limits: limits.media,
    };
    let sent = hub.scanner.as_ref().is_some_and(|s| s.send(request));
    if !sent {
        if let Some(transfers) = hub.transfers.as_mut() {
            transfers.remove(&id);
        }
        return refused("The virus checker is busy. Try again in a minute.");
    }
    hub.tell_transfer(&record, Role::Sender, None);
    tracing::info!(%who, %to, id, size, "a file is being checked on its way to {to_name}");
    Reply::Uploaded {
        body: serde_json::json!({ "ok": true, "id": id, "state": "scanning" }).to_string(),
    }
}

/// A file somebody was sent, or the copy of it to look at.
///
/// Only ever to the person it was sent to. Everybody else, including the
/// person who sent it, is told there is nothing there — the same answer as for
/// an id that was never issued, so asking cannot tell anybody which is which.
pub fn answer_get(
    hub: &crate::net::Shared,
    viewer: Option<Dbref>,
    id: &str,
    key: Option<&str>,
    view: bool,
    span: Option<Span>,
) -> Reply {
    let (errand, name) = {
        let Ok(mut hub) = hub.lock() else {
            return Reply::Away;
        };
        let Some(transfers) = hub.transfers.as_ref() else {
            return Reply::NotFound;
        };
        let Some(record) = transfers.records.get(id) else {
            return Reply::NotFound;
        };
        let by_cookie = viewer == Some(record.to);
        let by_link = !view
            && matches!((key, record.key.as_deref()), (Some(given), Some(kept)) if same(given, kept));
        if !by_cookie && !by_link {
            return Reply::NotFound;
        }
        // Following the link is saying yes: it is the only way somebody on a
        // terminal has of saying it, and the file is on its way to them.
        if by_link && record.state == State::Offered {
            hub.link_followed(id);
        }
        let Some(transfers) = hub.transfers.as_ref() else {
            return Reply::NotFound;
        };
        let Some(record) = transfers.records.get(id) else {
            return Reply::NotFound;
        };
        let (hash, content_type) = if view {
            if !matches!(record.state, State::Offered | State::Accepted) || !record.viewable() {
                return Reply::NotFound;
            }
            let kind = record.kind.clone().unwrap_or_default();
            if kind.starts_with("image/") {
                match (&record.view, &record.view_type) {
                    (Some(hash), Some(t)) => (hash.clone(), t.clone()),
                    _ => return Reply::NotFound,
                }
            } else {
                (record.hash.clone(), kind)
            }
        } else {
            // The file itself only once it has been taken. An offer can be
            // looked at, but saying yes is what puts it on somebody's disk.
            if record.state != State::Accepted {
                return Reply::NotFound;
            }
            (record.hash.clone(), "application/octet-stream".to_string())
        };
        (
            crate::net::pictures::Errand {
                store: transfers.store.clone(),
                hash,
                content_type,
            },
            record.name.clone(),
        )
    };
    // Looking at a film plays it in a media element, which asks for the next
    // piece as it goes; taking the file is a download, and gets what it asked.
    let reply = if view {
        crate::net::pictures::run_media_errand(Some(errand), span)
    } else {
        crate::net::pictures::run_errand(Some(errand), span)
    };
    match reply {
        Reply::Bytes {
            content_type,
            from,
            total,
            bytes,
            ..
        } => Reply::File {
            name,
            content_type,
            from,
            total,
            bytes,
        },
        other => other,
    }
}

/// Two secrets compared without stopping at the first difference, so how long
/// a wrong guess takes to refuse says nothing about how much of it was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// Which end of a transfer somebody is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Sender,
    Recipient,
}

impl Hub {
    /// Attach the transfers and the checker, and put back on the queue
    /// anything the last world was in the middle of checking.
    pub fn attach_transfers(&mut self, transfers: Transfers, scanner: Scanner) {
        let mut unfinished: Vec<Record> = transfers
            .records
            .values()
            .filter(|r| r.state == State::Scanning)
            .cloned()
            .collect();
        unfinished.sort_by_key(|r| r.created);
        let mut lost = Vec::new();
        for record in unfinished {
            let request = Request {
                id: record.id.clone(),
                store: transfers.store.clone(),
                hash: record.hash.clone(),
                picture: record.kind.as_deref().is_some_and(|k| k.starts_with("image/")),
                limits: transfers.limits.media,
            };
            // A queue already full at startup means a file nobody will now
            // check, and one nobody has checked is one nobody is given.
            if !scanner.configured() || !scanner.send(request) {
                lost.push(record.id);
            }
        }
        self.transfers = Some(transfers);
        self.scanner = Some(scanner);
        for id in lost {
            self.end_transfer(&id, State::Failed, Some("it could not be checked"));
        }
    }

    /// Tell one end of a transfer where it has got to.
    pub(crate) fn tell_transfer(&self, record: &Record, role: Role, reason: Option<&str>) {
        let name_of = |id: Dbref| {
            self.world
                .get(id)
                .map(|o| o.name.clone())
                .unwrap_or_else(|| "Somebody".to_string())
        };
        let mut event = serde_json::json!({
            "type": "transfer",
            "id": record.id,
            "role": if role == Role::Sender { "sender" } else { "recipient" },
            "state": record.state.word(),
            "name": record.name,
            "size": record.size,
            "from": name_of(record.from),
            "to": name_of(record.to),
            "expires": record.expires,
        });
        if role == Role::Recipient {
            if let Some(kind) = &record.kind
                && record.viewable()
            {
                event["kind"] = kind.clone().into();
                event["view_url"] = format!("/transfer/{}/view", record.id).into();
            }
            if record.state == State::Accepted {
                event["url"] = format!("/transfer/{}/file", record.id).into();
            }
        }
        if let Some(reason) = reason {
            event["reason"] = reason.into();
        }
        let who = if role == Role::Sender { record.from } else { record.to };
        for session in self.presence.sessions_for(who) {
            self.send_event(session.id, event.clone());
        }
    }

    /// Finish a transfer: tell whoever needs to know, and throw it away.
    fn end_transfer(&mut self, id: &str, state: State, reason: Option<&str>) {
        let Some(transfers) = self.transfers.as_mut() else {
            return;
        };
        let Some(mut record) = transfers.remove(id) else {
            return;
        };
        let offered_before = matches!(record.state, State::Offered | State::Accepted);
        record.state = state;
        self.tell_transfer(&record, Role::Sender, reason);
        // The recipient only ever hears of a file that passed. One that never
        // got that far ends without them knowing it began.
        if offered_before {
            self.tell_transfer(&record, Role::Recipient, reason);
        }
    }

    /// Take in whatever the checker has decided, and let offers that have
    /// waited too long go.
    pub(crate) fn take_scans(&mut self) {
        let answers: Vec<Answer> = match self.scanner.as_mut() {
            Some(scanner) => scanner.drain(),
            None => return,
        };
        for answer in answers {
            // The checker serves letters as well as transfers, and says which
            // by the id it was asked with.
            if let Some(token) = answer.id.strip_prefix("mail:") {
                let token = token.to_string();
                self.mail_scanned(&token, answer.verdict);
                continue;
            }
            self.scanned(answer);
        }
        let now = now();
        let due = self
            .transfers
            .as_ref()
            .is_some_and(|t| now - t.last_swept >= SWEEP_SECS);
        if due {
            self.expire_transfers(now);
        }
    }

    fn scanned(&mut self, answer: Answer) {
        let Some(transfers) = self.transfers.as_mut() else {
            return;
        };
        let Some(record) = transfers.records.get_mut(&answer.id) else {
            // Withdrawn while it was being read. Its file went with it; a copy
            // made to look at, if there was one, has nothing to belong to.
            if let Some((hash, _)) = answer.view
                && !transfers.uses(&hash)
            {
                let _ = transfers.store.purge(&hash);
            }
            return;
        };
        if record.state != State::Scanning {
            return;
        }
        match answer.verdict {
            Verdict::Clean => {
                record.state = State::Offered;
                if let Some((hash, t)) = answer.view {
                    record.view = Some(hash);
                    record.view_type = Some(t);
                }
                let record = record.clone();
                if let Err(e) = transfers.save(&record) {
                    tracing::error!("a transfer could not be written down: {e:#}");
                }
                self.tell_transfer(&record, Role::Sender, None);
                self.tell_transfer(&record, Role::Recipient, None);
                // In words as well. On a page it is a line beside the window;
                // on a terminal it is the whole offer, with the link that
                // takes the place of a button.
                self.offer_in_words(&record);
            }
            Verdict::Infected(found) => {
                let reason = format!("it contains {found}");
                self.end_transfer(&answer.id, State::Infected, Some(&reason));
            }
            Verdict::Failed(_) => {
                // Why is in the log. The sender is told plainly that it was
                // refused and that it was not their file's fault as far as
                // anybody knows.
                self.end_transfer(&answer.id, State::Failed, Some("it could not be checked"));
            }
        }
    }

    /// Let everything that has run out go.
    pub(crate) fn expire_transfers(&mut self, now: i64) {
        let Some(transfers) = self.transfers.as_mut() else {
            return;
        };
        transfers.last_swept = now;
        let mut due: Vec<String> = transfers
            .records
            .values()
            .filter(|r| r.expires <= now)
            .map(|r| r.id.clone())
            .collect();
        due.sort();
        for id in due {
            self.end_transfer(&id, State::Expired, None);
        }
    }

    /// Accept, decline or withdraw one, from the page.
    pub(crate) fn transfer_action(
        &mut self,
        who: Dbref,
        id: &str,
        action: &str,
    ) -> Option<serde_json::Value> {
        let nothing = || {
            Some(serde_json::json!({
                "type": "error",
                "text": "That file is no longer on offer.",
            }))
        };
        let Some(record) = self.transfers.as_ref().and_then(|t| t.records.get(id)).cloned() else {
            return nothing();
        };
        match action {
            "accept" if record.to == who && record.state == State::Offered => {
                let transfers = self.transfers.as_mut()?;
                let record = {
                    let r = transfers.records.get_mut(id)?;
                    r.state = State::Accepted;
                    r.clone()
                };
                if let Err(e) = transfers.save(&record) {
                    tracing::error!("a transfer could not be written down: {e:#}");
                }
                self.tell_transfer(&record, Role::Recipient, None);
                self.tell_transfer(&record, Role::Sender, None);
                None
            }
            "decline" if record.to == who && record.state == State::Offered => {
                self.end_transfer(id, State::Declined, None);
                None
            }
            "cancel"
                if record.from == who
                    && matches!(record.state, State::Scanning | State::Offered) =>
            {
                self.end_transfer(id, State::Withdrawn, None);
                None
            }
            _ => nothing(),
        }
    }

    /// Say again everything this person has on the way, in either direction.
    ///
    /// For a page that has just arrived or come back: the offer was sent to a
    /// window that no longer exists, or to a world that has been replaced.
    pub(crate) fn resend_transfers(&self, who: Dbref) {
        let Some(transfers) = self.transfers.as_ref() else {
            return;
        };
        let mut mine: Vec<&Record> = transfers
            .records
            .values()
            .filter(|r| r.from == who || r.to == who)
            .collect();
        mine.sort_by_key(|r| r.created);
        for record in mine {
            if record.from == who {
                self.tell_transfer(record, Role::Sender, None);
            }
            if record.to == who && matches!(record.state, State::Offered | State::Accepted) {
                self.tell_transfer(record, Role::Recipient, None);
            }
        }
    }

    /// Whether this person has a page open, rather than only a terminal.
    pub(crate) fn on_a_page(&self, who: Dbref) -> bool {
        self.presence
            .sessions_for(who)
            .iter()
            .any(|s| self.browsers.contains(&s.id))
    }

    /// The link sent to a recipient on a terminal, if there can be one.
    fn link_for(&self, record: &Record) -> Option<String> {
        let base = &self.transfers.as_ref()?.limits.public_url;
        let key = record.key.as_ref()?;
        if base.is_empty() {
            return None;
        }
        Some(format!("{base}/transfer/{}/file?key={key}", record.id))
    }

    /// An offer taken by following its link.
    fn link_followed(&mut self, id: &str) {
        let Some(transfers) = self.transfers.as_mut() else {
            return;
        };
        let Some(record) = transfers.records.get_mut(id) else {
            return;
        };
        record.state = State::Accepted;
        let record = record.clone();
        if let Err(e) = transfers.save(&record) {
            tracing::error!("a transfer could not be written down: {e:#}");
        }
        self.tell_transfer(&record, Role::Sender, None);
        self.tell_transfer(&record, Role::Recipient, None);
    }

    /// Say an offer to somebody in words, with its link if they need one.
    fn offer_in_words(&self, record: &Record) {
        let from = self.world.get(record.from).map(|o| o.name.clone()).unwrap_or_default();
        let size = crate::media::bytes_in_words(record.size as usize);
        let words = match self.link_for(record).filter(|_| !self.on_a_page(record.to)) {
            Some(link) => format!(
                "{from} would like to send you {} ({size}). It has been checked for \
                 viruses. To take it, open this link in a browser — it is yours \
                 alone, so do not pass it on: {link}",
                record.name
            ),
            None => format!(
                "{from} would like to send you {} ({size}). It has been checked for \
                 viruses. Accept it on the desktop.",
                record.name
            ),
        };
        self.send_text(record.to, &words);
    }

    /// Say again, in words, every offer waiting for somebody who has just
    /// arrived on a terminal — the link they were sent went with the
    /// connection it was sent on.
    pub(crate) fn remind_of_transfers(&self, who: Dbref) {
        let Some(transfers) = self.transfers.as_ref() else {
            return;
        };
        let mut waiting: Vec<&Record> = transfers
            .records
            .values()
            .filter(|r| r.to == who && r.state == State::Offered)
            .collect();
        waiting.sort_by_key(|r| r.created);
        for record in waiting {
            self.offer_in_words(record);
        }
    }

    /// Whether files can be sent here at all, for the page.
    pub(crate) fn transfers_enabled(&self) -> bool {
        self.transfers.is_some() && self.scanner.as_ref().is_some_and(|s| s.configured())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_only_its_last_part() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\Users\\me\\report.pdf"), "report.pdf");
        assert_eq!(clean_name("holiday.jpg"), "holiday.jpg");
    }

    #[test]
    fn a_name_cannot_turn_itself_round() {
        let sly = "invoice\u{202e}gpj.exe";
        assert_eq!(clean_name(sly), "invoicegpj.exe");
        assert!(clean_name(sly).ends_with(".exe"));
    }

    #[test]
    fn a_name_loses_quotes_and_control_characters() {
        assert_eq!(clean_name("a\"b\r\nc\u{0}.txt"), "abc.txt");
    }

    #[test]
    fn a_name_with_nothing_left_is_called_file() {
        assert_eq!(clean_name(""), "file");
        assert_eq!(clean_name(".."), "file");
        assert_eq!(clean_name("dir/"), "file");
        assert_eq!(clean_name("\u{202e}"), "file");
    }

    #[test]
    fn a_long_name_is_cut_short() {
        assert_eq!(clean_name(&"x".repeat(500)).chars().count(), 120);
    }

    #[test]
    fn a_disposition_cannot_escape_its_header() {
        let header = content_disposition("attachment", "naïve \"quote\"\r\nSet-Cookie: x.txt");
        assert!(!header.contains('\r') && !header.contains('\n'), "{header}");
        // One pair of quotes around the plain name, and none inside it.
        let plain = header.split("filename=\"").nth(1).unwrap();
        let plain = plain.split('"').next().unwrap();
        assert!(!plain.contains('"'));
        assert!(header.contains("filename*=UTF-8''na%C3%AFve"), "{header}");
        assert!(header.starts_with("attachment; "));
    }

    #[test]
    fn only_our_own_shape_of_id_is_valid() {
        assert!(valid_id(&new_id()));
        assert!(!valid_id("../../etc/passwd"));
        assert!(!valid_id(&"A".repeat(32)));
        assert!(!valid_id("abc"));
    }

    #[test]
    fn what_a_file_is_comes_from_its_bytes() {
        let png = tiny_png();
        assert_eq!(kind_of(&png).as_deref(), Some("image/png"));
        assert_eq!(kind_of(b"ID3\x04rest").as_deref(), Some("audio/mpeg"));
        assert_eq!(kind_of(b"MZ\x90\x00 a program").as_deref(), None);
        assert_eq!(kind_of(b"just some text").as_deref(), None);
    }

    pub(crate) fn tiny_png() -> Vec<u8> {
        let image = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 30, 30]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gom-transfer-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn limits() -> Limits {
        Limits {
            max_bytes: 1024,
            expire_secs: 60,
            outstanding: 3,
            media: crate::media::Limits::default(),
            public_url: String::new(),
        }
    }

    fn record(t: &Transfers, bytes: &[u8]) -> Record {
        Record {
            id: new_id(),
            from: Dbref::new(1),
            to: Dbref::new(2),
            name: "f".into(),
            size: bytes.len() as u64,
            hash: t.store.put(bytes).unwrap(),
            kind: None,
            view: None,
            view_type: None,
            state: State::Offered,
            created: 0,
            expires: 60,
            key: None,
        }
    }

    #[test]
    fn removing_one_keeps_a_file_another_still_has() {
        let dir = scratch();
        let mut t = Transfers::open(&dir, limits()).unwrap();
        let a = record(&t, b"same bytes");
        let b = record(&t, b"same bytes");
        assert_eq!(a.hash, b.hash);
        for r in [&a, &b] {
            t.records.insert(r.id.clone(), r.clone());
            t.save(r).unwrap();
        }
        t.remove(&a.id);
        assert!(t.store.has(&b.hash), "the other offer lost its file");
        t.remove(&b.id);
        assert!(!t.store.has(&b.hash), "the last one out left the file behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_outlive_the_world_and_strays_do_not() {
        let dir = scratch();
        let kept = {
            let mut t = Transfers::open(&dir, limits()).unwrap();
            let r = record(&t, b"kept");
            t.records.insert(r.id.clone(), r.clone());
            t.save(&r).unwrap();
            // A file with no record, as a send cut off halfway leaves.
            t.store.put(b"stray").unwrap();
            r
        };
        let t = Transfers::open(&dir, limits()).unwrap();
        assert_eq!(t.records.len(), 1);
        assert!(t.store.has(&kept.hash));
        assert!(!t.store.has(&BlobHash::of(b"stray")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- The whole journey, through a hub ----

    use crate::ipc::protocol::ToGate;
    use crate::net::{Shared, Wire};
    use crate::scan::Settings;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    struct Scene {
        hub: Shared,
        rx: mpsc::UnboundedReceiver<ToGate>,
        requests: mpsc::Receiver<Request>,
        answers: mpsc::UnboundedSender<Answer>,
        ada: Dbref,
        bob: Dbref,
        dir: PathBuf,
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Ada and Bob in Limbo, each on a browser: Ada on session 1, Bob on 2.
    fn scene(configured: bool) -> Scene {
        scene_with(configured, true, "")
    }

    /// The same, with Bob on a browser or only on a terminal, and this
    /// server's public address or none.
    fn scene_with(configured: bool, bob_on_a_page: bool, public_url: &str) -> Scene {
        let mut w = crate::db::world::World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let mut h = Hub::new(w);
        let (tx, rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        let bob = h.create_character("Bob", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.world.move_to(bob, Dbref::LIMBO).unwrap();
        let config = crate::config::Config::default();
        h.browser_opened(1, ada, "10.0.0.1", &config);
        if bob_on_a_page {
            h.browser_opened(2, bob, "10.0.0.2", &config);
        } else {
            h.log_in_as(bob, "10.0.0.2", 2);
            h.attach(2);
            h.stages.insert(2, crate::net::Stage::Playing { who: bob });
        }
        let settings = Settings {
            command: if configured { "clamdscan".into() } else { String::new() },
            args: vec!["{file}".into()],
            timeout: std::time::Duration::from_secs(5),
        };
        let (scanner, requests, answers) = Scanner::new(&settings);
        let dir = scratch();
        let mut limits = limits();
        limits.public_url = public_url.to_string();
        h.attach_transfers(Transfers::open(&dir, limits).unwrap(), scanner);
        let mut scene = Scene {
            hub: Arc::new(Mutex::new(h)),
            rx,
            requests,
            answers,
            ada,
            bob,
            dir,
        };
        scene.heard();
        scene
    }

    impl Scene {
        /// Every transfer event since last asked, with the session it went to.
        fn heard(&mut self) -> Vec<(u64, serde_json::Value)> {
            let mut out = Vec::new();
            while let Ok(frame) = self.rx.try_recv() {
                if let ToGate::Send {
                    session,
                    wire: Wire::Event(event),
                } = frame
                    && event["type"] == "transfer"
                {
                    out.push((session, event));
                }
            }
            out
        }

        fn send(&self, bytes: &[u8]) -> Reply {
            answer_transfer(&self.hub, self.ada, self.bob, "notes.bin", bytes.to_vec())
        }

        /// Send, and hand back the id and what the checker was asked.
        fn sent(&mut self, bytes: &[u8]) -> (String, Request) {
            let Reply::Uploaded { body } = self.send(bytes) else {
                panic!("refused");
            };
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            let request = self.requests.try_recv().expect("nothing was sent to be checked");
            (body["id"].as_str().unwrap().to_string(), request)
        }

        fn answer(&mut self, id: &str, verdict: Verdict) {
            self.answers
                .send(Answer {
                    id: id.to_string(),
                    verdict,
                    view: None,
                })
                .unwrap();
            self.hub.lock().unwrap().take_scans();
        }

        fn act(&self, who: Dbref, id: &str, action: &str) -> Option<serde_json::Value> {
            self.hub.lock().unwrap().transfer_action(who, id, action)
        }

        fn files(&self) -> usize {
            Blobs::new(self.dir.join("blobs")).list().unwrap().len()
        }
    }

    fn refusal(reply: Reply) -> String {
        match reply {
            Reply::Refused { message } => message,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_clean_file_is_offered_and_only_its_recipient_can_have_it() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"hello there");

        // Only the sender knows while it is being checked.
        let heard = s.heard();
        assert!(heard.iter().all(|(session, _)| *session == 1), "{heard:?}");
        assert_eq!(heard[0].1["state"], "scanning");

        s.answer(&id, Verdict::Clean);
        let heard = s.heard();
        let to_bob: Vec<_> = heard.iter().filter(|(session, _)| *session == 2).collect();
        assert_eq!(to_bob.len(), 1, "{heard:?}");
        assert_eq!(to_bob[0].1["state"], "offered");
        assert_eq!(to_bob[0].1["from"], "Ada");
        assert!(to_bob[0].1.get("url").is_none(), "a download link before it was accepted");

        // Nothing to fetch until it is taken, for anybody.
        assert_eq!(answer_get(&s.hub, Some(s.bob), &id, None, false, None), Reply::NotFound);

        // Ada cannot accept on Bob's behalf.
        assert!(s.act(s.ada, &id, "accept").is_some());
        assert!(s.act(s.bob, &id, "accept").is_none());
        let heard = s.heard();
        let bob = heard.iter().find(|(session, _)| *session == 2).unwrap();
        assert_eq!(bob.1["url"], format!("/transfer/{id}/file"));

        match answer_get(&s.hub, Some(s.bob), &id, None, false, None) {
            Reply::File {
                name,
                content_type,
                bytes,
                ..
            } => {
                assert_eq!(bytes, b"hello there");
                assert_eq!(name, "notes.bin");
                assert_eq!(content_type, "application/octet-stream");
            }
            other => panic!("{other:?}"),
        }
        // Not to the sender, and not to God either.
        assert_eq!(answer_get(&s.hub, Some(s.ada), &id, None, false, None), Reply::NotFound);
        assert_eq!(answer_get(&s.hub, Some(Dbref::GOD), &id, None, false, None), Reply::NotFound);
        // Not a view either: it is not a picture.
        assert_eq!(answer_get(&s.hub, Some(s.bob), &id, None, true, None), Reply::NotFound);
    }

    #[test]
    fn an_infected_file_is_never_mentioned_to_its_recipient() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"something nasty");
        s.heard();
        s.answer(&id, Verdict::Infected("Win.Test.EICAR_HDB-1".into()));
        let heard = s.heard();
        assert!(heard.iter().all(|(session, _)| *session == 1), "Bob heard: {heard:?}");
        assert_eq!(heard[0].1["state"], "infected");
        assert!(heard[0].1["reason"].as_str().unwrap().contains("EICAR"));
        assert_eq!(s.files(), 0, "the file was kept");
        assert!(s.act(s.bob, &id, "accept").is_some());
        assert_eq!(answer_get(&s.hub, Some(s.bob), &id, None, false, None), Reply::NotFound);
    }

    #[test]
    fn a_file_that_could_not_be_checked_is_refused() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"who knows");
        s.heard();
        s.answer(&id, Verdict::Failed("clamd is not running".into()));
        let heard = s.heard();
        assert!(heard.iter().all(|(session, _)| *session == 1), "{heard:?}");
        assert_eq!(heard[0].1["state"], "failed");
        assert_eq!(s.files(), 0);
    }

    #[test]
    fn declining_throws_the_file_away_and_tells_the_sender() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"hello");
        s.answer(&id, Verdict::Clean);
        s.heard();
        assert!(s.act(s.bob, &id, "decline").is_none());
        let heard = s.heard();
        assert!(heard.iter().any(|(session, e)| *session == 1 && e["state"] == "declined"));
        assert_eq!(s.files(), 0);
    }

    #[test]
    fn the_sender_can_take_it_back() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"hello");
        s.answer(&id, Verdict::Clean);
        s.heard();
        assert!(s.act(s.bob, &id, "cancel").is_some(), "the recipient withdrew it");
        assert!(s.act(s.ada, &id, "cancel").is_none());
        let heard = s.heard();
        assert!(heard.iter().any(|(session, e)| *session == 2 && e["state"] == "withdrawn"));
        assert_eq!(s.files(), 0);
    }

    #[test]
    fn an_offer_runs_out() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"hello");
        s.answer(&id, Verdict::Clean);
        s.heard();
        s.hub.lock().unwrap().expire_transfers(now() + 61);
        let heard = s.heard();
        assert!(heard.iter().any(|(session, e)| *session == 1 && e["state"] == "expired"));
        assert!(heard.iter().any(|(session, e)| *session == 2 && e["state"] == "expired"));
        assert_eq!(s.files(), 0);
    }

    #[test]
    fn a_picture_can_be_looked_at_as_the_copy_made_of_it() {
        let mut s = scene(true);
        let png = tiny_png();
        let (id, request) = s.sent(&png);
        assert!(request.picture, "a picture was not marked as one");
        // What the runner would do after a clean verdict.
        let (hash, t) = view_copy_for_test(&request);
        s.answers
            .send(Answer {
                id: id.clone(),
                verdict: Verdict::Clean,
                view: Some((hash, t)),
            })
            .unwrap();
        s.hub.lock().unwrap().take_scans();
        let heard = s.heard();
        let bob = heard.iter().find(|(session, _)| *session == 2).unwrap();
        assert_eq!(bob.1["view_url"], format!("/transfer/{id}/view"));
        match answer_get(&s.hub, Some(s.bob), &id, None, true, None) {
            Reply::File { content_type, bytes, .. } => {
                assert!(content_type.starts_with("image/"));
                assert_ne!(bytes, png, "the picture was shown as it arrived");
            }
            other => panic!("{other:?}"),
        }
    }

    fn view_copy_for_test(request: &Request) -> (BlobHash, String) {
        let bytes = request.store.get(&request.hash).unwrap().unwrap();
        let derived =
            crate::media::derive(&bytes, crate::media::Purpose::Picture, &request.limits).unwrap();
        (request.store.put(&derived.full).unwrap(), derived.content_type.to_string())
    }

    #[test]
    fn with_nothing_to_check_files_nothing_can_be_sent() {
        let s = scene(false);
        assert!(refusal(s.send(b"hello")).contains("not switched on"));
        assert!(!s.hub.lock().unwrap().transfers_enabled());
    }

    #[test]
    fn who_may_send_what_to_whom() {
        let mut s = scene(true);
        // Not to yourself.
        let reply = answer_transfer(&s.hub, s.ada, s.ada, "x", b"x".to_vec());
        assert!(refusal(reply).contains("already have"));
        // Not to a thing.
        let reply = answer_transfer(&s.hub, s.ada, Dbref::LIMBO, "x", b"x".to_vec());
        assert!(refusal(reply).contains("people"));
        // Not too much.
        assert!(refusal(s.send(&[7u8; 2000])).contains("most that can be sent"));
        // Not nothing.
        assert!(refusal(s.send(b"")).contains("empty"));
        // Not to somebody somewhere else.
        {
            let mut h = s.hub.lock().unwrap();
            let bob = s.bob;
            let elsewhere = h.world.create(ObjType::Room, "Elsewhere", Dbref::GOD).unwrap();
            h.world.move_to(bob, elsewhere).unwrap();
        }
        assert!(refusal(s.send(b"x")).contains("not here"));
        {
            let mut h = s.hub.lock().unwrap();
            let bob = s.bob;
            h.world.move_to(bob, Dbref::LIMBO).unwrap();
        }
        // Not more than three at once.
        for _ in 0..3 {
            s.sent(b"x");
        }
        assert!(refusal(s.send(b"x")).contains("limit"));
    }

    #[test]
    fn a_guest_cannot_send_files() {
        let s = scene(true);
        let guest = s.hub.lock().unwrap().guest_login("10.0.0.3").unwrap();
        {
            let mut h = s.hub.lock().unwrap();
            h.world.move_to(guest, Dbref::LIMBO).unwrap();
        }
        let reply = answer_transfer(&s.hub, guest, s.bob, "x", b"x".to_vec());
        assert!(refusal(reply).contains("not allowed"));
    }

    #[test]
    fn a_page_that_comes_back_is_offered_it_again() {
        let mut s = scene(true);
        let (id, _) = s.sent(b"hello");
        s.answer(&id, Verdict::Clean);
        s.heard();
        let bob = s.bob;
        s.hub
            .lock()
            .unwrap()
            .browser_opened(9, bob, "10.0.0.2", &crate::config::Config::default());
        let heard = s.heard();
        assert!(
            heard.iter().any(|(session, e)| *session == 9 && e["id"] == id.as_str()),
            "{heard:?}"
        );
    }

    impl Scene {
        /// Every line of text sent to one session since last asked, dropping
        /// everything else.
        fn said_to(&mut self, session: u64) -> Vec<String> {
            let mut out = Vec::new();
            while let Ok(frame) = self.rx.try_recv() {
                if let ToGate::Send {
                    session: to,
                    wire: Wire::Text(text),
                } = frame
                    && to == session
                {
                    out.push(text);
                }
            }
            out
        }
    }

    fn link_in(lines: &[String]) -> Option<String> {
        lines
            .iter()
            .flat_map(|l| l.split_whitespace())
            .find(|w| w.starts_with("https://"))
            .map(str::to_string)
    }

    #[test]
    fn nobody_on_only_a_terminal_is_sent_a_file_without_a_link_to_send_them() {
        let s = scene_with(true, false, "");
        let why = refusal(s.send(b"hello"));
        assert!(why.contains("terminal"), "{why}");
    }

    #[test]
    fn somebody_on_a_terminal_is_sent_a_link_that_takes_the_file() {
        let mut s = scene_with(true, false, "https://gom.example.org:4201");
        let (id, _) = s.sent(b"hello there");
        s.said_to(2);
        s.answer(&id, Verdict::Clean);
        let said = s.said_to(2);
        let link = link_in(&said).unwrap_or_else(|| panic!("no link in {said:?}"));
        let prefix = format!("https://gom.example.org:4201/transfer/{id}/file?key=");
        assert!(link.starts_with(&prefix), "{link}");
        let key = link[prefix.len()..].to_string();
        assert!(valid_id(&key));
        assert_ne!(key, id, "the key is the id");

        // A wrong key, or the right one for looking rather than taking, opens
        // nothing — and nobody's cookie stands in for Bob's.
        let wrong = "0".repeat(32);
        assert_eq!(answer_get(&s.hub, None, &id, Some(&wrong), false, None), Reply::NotFound);
        assert_eq!(answer_get(&s.hub, None, &id, Some(&key), true, None), Reply::NotFound);
        assert_eq!(answer_get(&s.hub, Some(s.ada), &id, None, false, None), Reply::NotFound);

        // The right one hands over the file, and counts as saying yes.
        s.heard();
        match answer_get(&s.hub, None, &id, Some(&key), false, None) {
            Reply::File { bytes, .. } => assert_eq!(bytes, b"hello there"),
            other => panic!("{other:?}"),
        }
        let heard = s.heard();
        assert!(
            heard.iter().any(|(session, e)| *session == 1 && e["state"] == "accepted"),
            "Ada was not told: {heard:?}"
        );
        // And keeps working until it runs out, for a download that broke.
        assert!(matches!(
            answer_get(&s.hub, None, &id, Some(&key), false, None),
            Reply::File { .. }
        ));
        s.hub.lock().unwrap().expire_transfers(now() + 61);
        assert_eq!(answer_get(&s.hub, None, &id, Some(&key), false, None), Reply::NotFound);
    }

    #[test]
    fn somebody_on_a_page_is_not_sent_the_link() {
        let mut s = scene_with(true, true, "https://gom.example.org");
        let (id, _) = s.sent(b"hello");
        s.said_to(2);
        s.answer(&id, Verdict::Clean);
        let said = s.said_to(2);
        assert!(link_in(&said).is_none(), "{said:?}");
        assert!(said.iter().any(|l| l.contains("Accept it on the desktop")), "{said:?}");
    }

    #[test]
    fn a_terminal_that_comes_back_is_given_the_link_again() {
        let mut s = scene_with(true, false, "https://gom.example.org");
        let (id, _) = s.sent(b"hello");
        s.answer(&id, Verdict::Clean);
        s.said_to(2);
        s.hub.lock().unwrap().remind_of_transfers(s.bob);
        let said = s.said_to(2);
        assert!(link_in(&said).is_some_and(|l| l.contains(&id)), "{said:?}");
    }
}

//! Messages: mail that waits for somebody who is not there.
//!
//! A page reaches only somebody connected. A letter is kept until its owner
//! deletes it, and they are told about it when they next arrive.
//!
//! Kept out of the world, the way transfers are, and for a sharper reason.
//! The journal records the whole of an attribute before and after every write,
//! so a mailbox in an attribute would be copied into the log twice every time
//! a letter arrived — the argument `history.rs` makes about transcripts, which
//! a mailbox is. So each letter is a small JSON file under `data/mail/`,
//! written beside itself and renamed into place, read back when the world
//! starts. It survives `@reload` and restarts, and costs the journal nothing.
//!
//! One file per *copy*: sending to three people writes four — one in each of
//! their inboxes and one in the sender's Sent. Each is its owner's to read,
//! mark and delete without touching anybody else's. Attached files are kept
//! once, by content, and shared between the copies that name them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::blob::{BlobHash, Blobs};
use crate::db::object::Dbref;

/// Which of a person's two folders a copy is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Folder {
    Inbox,
    Sent,
}

impl Folder {
    pub fn parse(word: &str) -> Option<Folder> {
        match word.trim().to_ascii_lowercase().as_str() {
            "inbox" | "" => Some(Folder::Inbox),
            "sent" => Some(Folder::Sent),
            _ => None,
        }
    }
}

/// A file sent with a letter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    pub content_type: String,
    /// The file, while it is kept. `None` once it has aged out.
    #[serde(default)]
    pub blob: Option<String>,
    /// When it was taken away, as seconds since 1970.
    #[serde(default)]
    pub gone_at: Option<i64>,
}

/// Where a file on its way into a letter has got to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Checking,
    Clean,
    /// Refused, and why, in words for the sender.
    Refused(String),
}

/// A file uploaded for a letter that has not been sent yet.
///
/// Held in memory only. A letter being written does not survive the world
/// being replaced — the page is told the upload is gone and can make it again
/// — and a file nothing names is cleared away the next time the store opens.
#[derive(Debug, Clone)]
pub struct Staged {
    pub owner: Dbref,
    pub name: String,
    pub size: u64,
    pub content_type: String,
    pub hash: BlobHash,
    pub check: Check,
    pub at: i64,
}

/// One copy of one letter, in one person's mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Letter {
    pub id: String,
    pub owner: Dbref,
    pub folder: Folder,
    pub from: Dbref,
    /// Names as they were when it was sent, so a rename later does not
    /// rewrite who a letter says it was from or to.
    pub from_name: String,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Seconds since 1970.
    pub sent_at: i64,
    pub read: bool,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// What a letter is before it has been put anywhere.
#[derive(Debug, Clone)]
pub struct Draft {
    pub from: Dbref,
    pub from_name: String,
    /// Everybody it goes to, already worked out from what was typed.
    pub recipients: Vec<Dbref>,
    /// What was typed in the To line, tidied: names and `@groups`.
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<Attachment>,
}

/// How much, and for how long.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Copies one person may hold, both folders together.
    pub mailbox_cap: usize,
    /// Days an attached file is kept.
    pub attachment_days: i64,
    pub max_subject: usize,
    pub max_body: usize,
    pub max_recipients: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            mailbox_cap: 500,
            attachment_days: 14,
            max_subject: 200,
            max_body: 20_000,
            max_recipients: 100,
        }
    }
}

impl Limits {
    pub fn from_config(config: &crate::config::Config) -> Self {
        Limits {
            mailbox_cap: config.mail.mailbox_cap.max(10),
            attachment_days: config.mail.attachment_days.max(1) as i64,
            max_subject: config.mail.max_subject.max(1),
            max_body: config.mail.max_body.max(1),
            max_recipients: config.mail.max_recipients.max(1),
        }
    }
}

/// Every letter in every mailbox, and the files they carry.
pub struct Mail {
    letters_dir: PathBuf,
    pub files: Blobs,
    letters: HashMap<String, Letter>,
    pub limits: Limits,
    /// When attachments were last looked at for their age.
    pub last_swept: i64,
    /// Files uploaded for letters not yet sent, by the token the page holds.
    pub staged: HashMap<String, Staged>,
}

impl Mail {
    /// Read what a previous world left, and clear away anything half done.
    pub fn open(dir: &Path, limits: Limits) -> anyhow::Result<Mail> {
        let letters_dir = dir.join("letters");
        std::fs::create_dir_all(&letters_dir)?;
        let mut letters = HashMap::new();
        for entry in std::fs::read_dir(&letters_dir)?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                // A `.part` from a write that never finished.
                let _ = std::fs::remove_file(&path);
                continue;
            }
            match std::fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(serde_json::from_slice::<Letter>(&bytes)?))
            {
                Ok(letter) if valid_id(&letter.id) => {
                    letters.insert(letter.id.clone(), letter);
                }
                _ => {
                    tracing::warn!(path = %path.display(), "an unreadable letter was removed");
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let mail = Mail {
            letters_dir,
            files: Blobs::new(dir.join("files")),
            letters,
            limits,
            last_swept: 0,
            staged: HashMap::new(),
        };
        // Files no letter names: a send cut off between the file and the
        // letters, or letters deleted by hand. Nobody can ever open them.
        if let Ok(hashes) = mail.files.list() {
            for hash in hashes {
                if !mail.uses(hash.as_str()) {
                    let _ = mail.files.purge(&hash);
                }
            }
        }
        Ok(mail)
    }

    fn uses(&self, hash: &str) -> bool {
        self.letters
            .values()
            .any(|l| l.attachments.iter().any(|a| a.blob.as_deref() == Some(hash)))
            || self.staged.values().any(|s| s.hash.as_str() == hash)
    }

    /// Put a file aside for a letter, under a new token.
    pub fn stage(&mut self, staged: Staged) -> String {
        let token = new_id();
        self.staged.insert(token.clone(), staged);
        token
    }

    /// Files one person has put aside and not yet sent: how many, and how much.
    pub fn staged_by(&self, owner: Dbref) -> (usize, u64) {
        self.staged
            .values()
            .filter(|s| s.owner == owner)
            .fold((0, 0), |(n, size), s| (n + 1, size + s.size))
    }

    /// Let go of a file put aside, and its bytes if nothing else has them.
    pub fn unstage(&mut self, token: &str) -> Option<Staged> {
        let staged = self.staged.remove(token)?;
        if !self.uses(staged.hash.as_str()) {
            let _ = self.files.purge(&staged.hash);
        }
        Some(staged)
    }

    /// Turn files put aside into a letter's attachments. Every one must be
    /// this person's and must have passed; otherwise nothing is taken.
    pub fn attach(&mut self, owner: Dbref, tokens: &[String]) -> Result<Vec<Attachment>, String> {
        for token in tokens {
            match self.staged.get(token) {
                Some(s) if s.owner == owner && s.check == Check::Clean => {}
                Some(s) if s.owner == owner => {
                    return Err(format!("\"{}\" has not been checked yet.", s.name));
                }
                _ => return Err("One of the files is no longer there. Attach it again.".into()),
            }
        }
        Ok(tokens
            .iter()
            .filter_map(|token| self.staged.remove(token))
            .map(|s| Attachment {
                name: s.name,
                size: s.size,
                content_type: s.content_type,
                blob: Some(s.hash.as_str().to_string()),
                gone_at: None,
            })
            .collect())
    }

    /// Files put aside and never sent, older than `before`.
    pub fn stale(&self, before: i64) -> Vec<String> {
        self.staged
            .iter()
            .filter(|(_, s)| s.at < before)
            .map(|(token, _)| token.clone())
            .collect()
    }

    fn save(&self, letter: &Letter) -> anyhow::Result<()> {
        let path = self.letters_dir.join(format!("{}.json", letter.id));
        let temporary = path.with_extension("part");
        std::fs::write(&temporary, serde_json::to_vec(letter)?)?;
        std::fs::rename(&temporary, &path)?;
        Ok(())
    }

    fn forget(&mut self, id: &str) -> Option<Letter> {
        let letter = self.letters.remove(id)?;
        let _ = std::fs::remove_file(self.letters_dir.join(format!("{id}.json")));
        for attachment in &letter.attachments {
            if let Some(hash) = attachment.blob.as_deref()
                && !self.uses(hash)
                && let Some(hash) = BlobHash::parse(hash)
            {
                let _ = self.files.purge(&hash);
            }
        }
        Some(letter)
    }

    /// Put a letter in everybody's inbox, and the sender's Sent.
    ///
    /// Returns the id of each recipient's copy, in the order given. A copy
    /// that could not be written is logged and left out; the others still go.
    pub fn deliver(&mut self, draft: Draft, now: i64) -> Vec<(Dbref, String)> {
        let mut owners: Vec<(Dbref, Folder)> =
            draft.recipients.iter().map(|who| (*who, Folder::Inbox)).collect();
        owners.push((draft.from, Folder::Sent));
        let mut delivered = Vec::new();
        for (owner, folder) in owners {
            let letter = Letter {
                id: new_id(),
                owner,
                folder,
                from: draft.from,
                from_name: draft.from_name.clone(),
                to: draft.to.clone(),
                subject: draft.subject.clone(),
                body: draft.body.clone(),
                sent_at: now,
                // Your own copy of something you wrote is not news to you.
                read: folder == Folder::Sent,
                attachments: draft.attachments.clone(),
            };
            if let Err(e) = self.save(&letter) {
                tracing::warn!(error = %e, "a letter could not be kept");
                continue;
            }
            let id = letter.id.clone();
            self.letters.insert(id.clone(), letter);
            self.keep_within_cap(owner);
            if folder == Folder::Inbox {
                delivered.push((owner, id));
            }
        }
        delivered
    }

    /// Past the cap, the oldest letters that have been read go. Never one
    /// that has not: a full mailbox does not get to lose somebody's news
    /// before they have seen it.
    fn keep_within_cap(&mut self, owner: Dbref) {
        let held = self.letters.values().filter(|l| l.owner == owner).count();
        if held <= self.limits.mailbox_cap {
            return;
        }
        let mut read: Vec<(i64, String)> = self
            .letters
            .values()
            .filter(|l| l.owner == owner && l.read)
            .map(|l| (l.sent_at, l.id.clone()))
            .collect();
        read.sort();
        for (_, id) in read.into_iter().take(held - self.limits.mailbox_cap) {
            self.forget(&id);
        }
    }

    /// One folder, newest first.
    pub fn folder(&self, owner: Dbref, folder: Folder) -> Vec<&Letter> {
        let mut letters: Vec<&Letter> = self
            .letters
            .values()
            .filter(|l| l.owner == owner && l.folder == folder)
            .collect();
        letters.sort_by(|a, b| b.sent_at.cmp(&a.sent_at).then_with(|| b.id.cmp(&a.id)));
        letters
    }

    /// A letter, if it is this person's.
    pub fn get(&self, owner: Dbref, id: &str) -> Option<&Letter> {
        self.letters.get(id).filter(|l| l.owner == owner)
    }

    pub fn mark(&mut self, owner: Dbref, id: &str, read: bool) -> bool {
        let Some(letter) = self.letters.get_mut(id).filter(|l| l.owner == owner) else {
            return false;
        };
        if letter.read != read {
            letter.read = read;
            let letter = letter.clone();
            let _ = self.save(&letter);
        }
        true
    }

    pub fn delete(&mut self, owner: Dbref, id: &str) -> bool {
        if self.get(owner, id).is_none() {
            return false;
        }
        self.forget(id).is_some()
    }

    pub fn unread(&self, owner: Dbref) -> usize {
        self.letters
            .values()
            .filter(|l| l.owner == owner && l.folder == Folder::Inbox && !l.read)
            .count()
    }

    /// Take away files kept longer than they are kept, leaving the letters.
    ///
    /// Each letter that loses one says so at the end of its text, so whoever
    /// reads it later knows there was something and why it is not there.
    /// Returns how many attachments were taken away.
    pub fn expire(&mut self, now: i64) -> usize {
        let keep_for = self.limits.attachment_days * 86_400;
        let mut gone = Vec::new();
        let mut expired = 0;
        for letter in self.letters.values_mut() {
            if now - letter.sent_at < keep_for {
                continue;
            }
            let mut notes = Vec::new();
            for attachment in letter.attachments.iter_mut().filter(|a| a.gone_at.is_none()) {
                if let Some(hash) = attachment.blob.take() {
                    gone.push(hash);
                }
                attachment.gone_at = Some(now);
                notes.push(format!(
                    "The attachment \"{}\" was removed on {}, {} days after it was sent.",
                    attachment.name,
                    day_of(now),
                    self.limits.attachment_days
                ));
                expired += 1;
            }
            if !notes.is_empty() {
                letter.body = format!("{}\n\n[{}]", letter.body.trim_end(), notes.join(" "));
            }
        }
        let changed: Vec<Letter> = self
            .letters
            .values()
            .filter(|l| l.attachments.iter().any(|a| a.gone_at == Some(now)))
            .cloned()
            .collect();
        for letter in &changed {
            let _ = self.save(letter);
        }
        for hash in gone {
            if !self.uses(&hash)
                && let Some(hash) = BlobHash::parse(&hash)
            {
                let _ = self.files.purge(&hash);
            }
        }
        expired
    }
}

/// A date as a person writes one: 2026-10-10.
fn day_of(secs: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(secs)
        .map(|t| t.date().to_string())
        .unwrap_or_default()
}

/// Whether a string could be one of our ids: 32 lowercase hex characters.
pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Seconds since 1970, now.
pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gom-mail-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn draft(from: i64, to: &[i64], subject: &str) -> Draft {
        Draft {
            from: Dbref::new(from),
            from_name: format!("P{from}"),
            recipients: to.iter().map(|n| Dbref::new(*n)).collect(),
            to: to.iter().map(|n| format!("P{n}")).collect(),
            subject: subject.into(),
            body: "hello".into(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn a_letter_goes_to_every_inbox_and_the_senders_sent() {
        let dir = scratch("deliver");
        let mut mail = Mail::open(&dir, Limits::default()).unwrap();
        let delivered = mail.deliver(draft(1, &[2, 3], "hi"), 100);
        assert_eq!(delivered.len(), 2);
        assert_eq!(mail.folder(Dbref::new(2), Folder::Inbox).len(), 1);
        assert_eq!(mail.folder(Dbref::new(3), Folder::Inbox).len(), 1);
        assert_eq!(mail.folder(Dbref::new(1), Folder::Sent).len(), 1);
        assert_eq!(mail.unread(Dbref::new(2)), 1);
        assert_eq!(mail.unread(Dbref::new(1)), 0, "your own letter is not unread");
        // Each copy is its owner's alone.
        let (_, id) = &delivered[0];
        assert!(mail.get(Dbref::new(3), id).is_none());
        assert!(mail.mark(Dbref::new(2), id, true));
        assert_eq!(mail.unread(Dbref::new(2)), 0);
        assert_eq!(mail.unread(Dbref::new(3)), 1);
        assert!(!mail.delete(Dbref::new(3), id), "somebody else's copy was deleted");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn letters_survive_the_world_being_replaced_and_leftovers_do_not() {
        let dir = scratch("reopen");
        let mut mail = Mail::open(&dir, Limits::default()).unwrap();
        let delivered = mail.deliver(draft(1, &[2], "kept"), 100);
        mail.mark(Dbref::new(2), &delivered[0].1, true);
        drop(mail);
        std::fs::write(dir.join("letters/abc.part"), b"half").unwrap();
        std::fs::write(dir.join("letters/0123456789abcdef0123456789abcdef.json"), b"not json").unwrap();

        let mail = Mail::open(&dir, Limits::default()).unwrap();
        let inbox = mail.folder(Dbref::new(2), Folder::Inbox);
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].subject, "kept");
        assert!(inbox[0].read, "being read did not survive");
        assert!(!dir.join("letters/abc.part").exists());
        assert!(!dir.join("letters/0123456789abcdef0123456789abcdef.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_full_mailbox_lets_go_of_old_read_letters_and_never_unread_ones() {
        let dir = scratch("cap");
        let limits = Limits { mailbox_cap: 3, ..Limits::default() };
        let mut mail = Mail::open(&dir, limits).unwrap();
        let ada = Dbref::new(2);
        let mut ids = Vec::new();
        for n in 0..3 {
            ids.push(mail.deliver(draft(9, &[2], &format!("letter {n}")), 100 + n).remove(0).1);
        }
        // The oldest is read, the others are not.
        mail.mark(ada, &ids[0], true);
        mail.deliver(draft(9, &[2], "letter 3"), 200);
        let kept: Vec<String> = mail.folder(ada, Folder::Inbox).iter().map(|l| l.subject.clone()).collect();
        assert_eq!(kept, ["letter 3", "letter 2", "letter 1"]);

        // Nothing read left to let go: the mailbox grows rather than losing news.
        mail.deliver(draft(9, &[2], "letter 4"), 300);
        assert_eq!(mail.folder(ada, Folder::Inbox).len(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_attachment_goes_and_the_letter_says_so() {
        let dir = scratch("expire");
        let limits = Limits { attachment_days: 14, ..Limits::default() };
        let mut mail = Mail::open(&dir, limits).unwrap();
        let hash = mail.files.put(b"the report").unwrap();
        let mut letter = draft(1, &[2], "report");
        letter.attachments.push(Attachment {
            name: "report.pdf".into(),
            size: 10,
            content_type: "application/pdf".into(),
            blob: Some(hash.as_str().to_string()),
            gone_at: None,
        });
        let sent = 1_000_000;
        mail.deliver(letter, sent);

        // Thirteen days: nothing happens.
        assert_eq!(mail.expire(sent + 13 * 86_400), 0);
        assert!(mail.files.get(&hash).unwrap().is_some());

        // Fourteen: both copies lose it, keep the letter, and say why.
        let later = sent + 14 * 86_400;
        assert_eq!(mail.expire(later), 2);
        assert!(mail.files.get(&hash).unwrap().is_none(), "the file was left behind");
        let inbox = mail.folder(Dbref::new(2), Folder::Inbox);
        assert_eq!(inbox.len(), 1, "the letter went with the attachment");
        let letter = inbox[0];
        assert!(letter.attachments[0].blob.is_none());
        assert_eq!(letter.attachments[0].gone_at, Some(later));
        assert!(letter.body.starts_with("hello"));
        assert!(letter.body.contains("\"report.pdf\" was removed on"), "{}", letter.body);
        // Only once.
        assert_eq!(mail.expire(later + 86_400), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_shared_by_two_letters_stays_until_neither_needs_it() {
        let dir = scratch("shared");
        let mut mail = Mail::open(&dir, Limits::default()).unwrap();
        let hash = mail.files.put(b"shared").unwrap();
        let mut letter = draft(1, &[2], "one");
        letter.attachments.push(Attachment {
            name: "a.txt".into(),
            size: 6,
            content_type: "text/plain".into(),
            blob: Some(hash.as_str().to_string()),
            gone_at: None,
        });
        let delivered = mail.deliver(letter, 100);
        let ada = Dbref::new(2);
        assert!(mail.delete(ada, &delivered[0].1));
        assert!(mail.files.get(&hash).unwrap().is_some(), "the sender's copy still names it");
        let sent = mail.folder(Dbref::new(1), Folder::Sent)[0].id.clone();
        assert!(mail.delete(Dbref::new(1), &sent));
        assert!(mail.files.get(&hash).unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}

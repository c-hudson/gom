//! Messages: the world's half.
//!
//! The store is [`crate::mail`]. This is everything that needs the world:
//! turning what somebody typed in a To line into people, deciding who may send
//! what to whom, and telling people — now if they are here, when they arrive if
//! they are not.

use crate::db::object::{Dbref, ObjType};
use crate::ipc::protocol::{Reply, Span};
use crate::mail::{Check, Draft, Folder, Letter, Staged};

use super::Hub;

/// What an object has to say about itself to be a mailbox window.
pub const VIEW: &str = "messages";

/// How long the send limit looks back.
const RATE_WINDOW_SECS: i64 = 600;

/// How long a file uploaded for a letter waits to be sent before it is let go.
const STAGED_SECS: i64 = 3600;

/// A letter that is waiting for its attachments to be checked.
///
/// Everything about it was settled when it was sent — who it is to, what it
/// says — so a check that finishes after somebody has changed their name or
/// left a profile still sends the letter that was written.
#[derive(Debug, Clone)]
pub struct Held {
    who: Dbref,
    recipients: Vec<Dbref>,
    written: Vec<String>,
    subject: String,
    body: String,
    tokens: Vec<String>,
}

/// What somebody asked of their mail, from a page or a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    List { folder: Folder },
    Read { id: String },
    Send { to: String, subject: String, body: String, attachments: Vec<String> },
    Delete { id: String },
    Mark { id: String, read: bool },
}

/// One letter as a list shows it.
fn summary(letter: &Letter) -> serde_json::Value {
    serde_json::json!({
        "id": letter.id,
        "from": letter.from_name,
        "to": letter.to,
        "subject": letter.subject,
        "sent_at": letter.sent_at,
        "read": letter.read,
        "attachments": letter.attachments.len(),
    })
}

/// One letter as the reading pane shows it.
fn whole(letter: &Letter) -> serde_json::Value {
    let mut shown = summary(letter);
    shown["body"] = serde_json::json!(letter.body);
    shown["attachments"] = serde_json::json!(letter
        .attachments
        .iter()
        .enumerate()
        .map(|(n, a)| serde_json::json!({
            "n": n,
            "name": a.name,
            "size": a.size,
            "type": a.content_type,
            "gone": a.gone_at.is_some(),
        }))
        .collect::<Vec<_>>());
    shown
}

/// A date and time as a terminal line shows one.
pub(crate) fn when(secs: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(secs)
        .map(|t| format!("{} {:02}:{:02}", t.date(), t.hour(), t.minute()))
        .unwrap_or_default()
}

impl Hub {
    /// Say where letters are kept, and how much is allowed.
    pub fn attach_mail(&mut self, mail: crate::mail::Mail, settings: crate::config::Mail) {
        self.mail = Some(mail);
        self.mail_settings = settings;
    }

    /// Whether somebody is a guest, who can neither send nor receive: guest
    /// characters are emptied out and handed to the next visitor.
    fn is_guest(&self, who: Dbref) -> bool {
        self.world.get(who).is_some_and(|o| o.has_flag("GUEST"))
    }

    /// Everybody a To line means.
    ///
    /// Names are separated by commas or spaces. A name is a character's, in
    /// full; `@name` is everybody holding that profile, which only somebody
    /// allowed to speak to everyone may use. Everything wrong is said at once,
    /// not the first thing only.
    pub fn address(&self, who: Dbref, line: &str) -> Result<(Vec<Dbref>, Vec<String>), String> {
        let mut people: Vec<Dbref> = Vec::new();
        let mut written: Vec<String> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        let mut refused: Vec<String> = Vec::new();
        let holders = crate::net::profiles::holders(&self.world);
        for word in line.split(|c: char| c == ',' || c.is_whitespace()).filter(|w| !w.is_empty()) {
            if let Some(group) = word.strip_prefix('@') {
                if !crate::perm::may_run(&self.world, who, "@wall") {
                    refused.push(format!(
                        "You may not write to everybody holding a profile, as with {word}."
                    ));
                    continue;
                }
                let canon = crate::perm::profile::canon(group);
                if crate::perm::profile::get(&self.world, &canon).is_none() {
                    unknown.push(word.to_string());
                    continue;
                }
                written.push(format!("@{canon}"));
                for member in holders.get(&canon).into_iter().flatten() {
                    if *member != who && !self.is_guest(*member) && !people.contains(member) {
                        people.push(*member);
                    }
                }
                continue;
            }
            match self.world.player_by_name(word) {
                Some(found) if self.is_guest(found) => {
                    refused.push(format!("{word} is a guest, and guests have no mailbox."));
                }
                Some(found) => {
                    let name = self.world.get(found).map_or_else(|| word.to_string(), |o| o.name.clone());
                    if !written.contains(&name) {
                        written.push(name);
                    }
                    if !people.contains(&found) {
                        people.push(found);
                    }
                }
                None => unknown.push(word.to_string()),
            }
        }
        let mut problems = refused;
        if !unknown.is_empty() {
            problems.push(format!(
                "There is nobody called {}.",
                unknown.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
            ));
        }
        if !problems.is_empty() {
            return Err(problems.join(" "));
        }
        if people.is_empty() {
            return Err(if written.is_empty() {
                "Who is it to?".to_string()
            } else {
                "Nobody holds that profile yet.".to_string()
            });
        }
        let most = self.mail.as_ref().map_or(100, |m| m.limits.max_recipients);
        if people.len() > most {
            return Err(format!("That is {} people, and a letter may go to {most} at most.", people.len()));
        }
        Ok((people, written))
    }

    /// Send a letter. The answer is what to tell the sender.
    pub fn send_mail(
        &mut self,
        who: Dbref,
        to: &str,
        subject: &str,
        body: &str,
        attachments: &[String],
    ) -> Result<String, String> {
        if self.mail.is_none() {
            return Err("Messages are not kept on this server.".into());
        }
        if self.is_guest(who) {
            return Err("Guests cannot send messages. Make a character to keep one.".into());
        }
        let limits = self.mail.as_ref().map(|m| m.limits).unwrap_or_default();
        let subject = subject.trim();
        let body = body.trim_end();
        if subject.chars().count() > limits.max_subject {
            return Err(format!("A subject may be {} characters at most.", limits.max_subject));
        }
        if body.chars().count() > limits.max_body {
            return Err(format!("A message may be {} characters at most.", limits.max_body));
        }
        if subject.is_empty() && body.trim().is_empty() {
            return Err("There is nothing in it to send.".into());
        }
        let (recipients, written) = self.address(who, to)?;

        // The files, if any: this person's, not refused, and few and small
        // enough. Checked before the rate limit is spent on a letter that
        // cannot go.
        let mut tokens: Vec<String> = Vec::new();
        for token in attachments {
            if !tokens.contains(token) {
                tokens.push(token.clone());
            }
        }
        if tokens.len() > self.mail_settings.max_attachments {
            return Err(format!(
                "A letter may carry {} files at most.",
                self.mail_settings.max_attachments
            ));
        }
        let mut total = 0u64;
        for token in &tokens {
            let staged = self.mail.as_ref().and_then(|m| m.staged.get(token));
            match staged {
                Some(s) if s.owner == who => {
                    if let Check::Refused(why) = &s.check {
                        return Err(format!("\"{}\" cannot be sent: {why}", s.name));
                    }
                    total += s.size;
                }
                _ => return Err("One of the files is no longer there. Attach it again.".into()),
            }
        }
        if total > self.mail_settings.max_letter_bytes as u64 {
            return Err(format!(
                "Those files come to {}, and a letter may carry {} in all.",
                crate::media::bytes_in_words(total as usize),
                crate::media::bytes_in_words(self.mail_settings.max_letter_bytes)
            ));
        }

        // Held for ten minutes, per sender, and forgotten by a new world.
        let now = crate::mail::now();
        let most = self.mail_settings.per_ten_minutes.max(1);
        let sent = self.mail_sent.entry(who).or_default();
        sent.retain(|at| now - at < RATE_WINDOW_SECS);
        if sent.len() >= most {
            return Err(format!(
                "That is {most} messages in ten minutes, which is the most. Try again shortly."
            ));
        }
        sent.push(now);

        let held = Held {
            who,
            recipients,
            written: written.clone(),
            subject: if subject.is_empty() { "(no subject)".into() } else { subject.into() },
            body: body.into(),
            tokens,
        };
        let heading = held.subject.clone();
        // Anything still being checked holds the letter until it has been.
        let waiting = held.tokens.iter().any(|t| {
            self.mail.as_ref().and_then(|m| m.staged.get(t)).is_some_and(|s| s.check == Check::Checking)
        });
        if waiting {
            self.mail_held.push(held);
            return Ok(format!(
                "Your message \"{heading}\" will go to {} as soon as its files have been checked.",
                written.join(", ")
            ));
        }
        self.deliver_held(held)?;
        Ok(format!("Your message \"{heading}\" was sent to {}.", written.join(", ")))
    }

    /// Put a letter whose files have all passed into everybody's mailbox.
    fn deliver_held(&mut self, held: Held) -> Result<(), String> {
        let from_name = self.world.get(held.who).map_or_else(|| "Someone".into(), |o| o.name.clone());
        let attachments = match self.mail.as_mut() {
            Some(mail) => mail.attach(held.who, &held.tokens)?,
            None => return Err("Messages are not kept on this server.".into()),
        };
        let draft = Draft {
            from: held.who,
            from_name: from_name.clone(),
            recipients: held.recipients,
            to: held.written,
            subject: held.subject.clone(),
            body: held.body,
            attachments,
        };
        let delivered = match self.mail.as_mut() {
            Some(mail) => mail.deliver(draft, crate::mail::now()),
            None => Vec::new(),
        };
        for (owner, _) in &delivered {
            self.tell_new_mail(*owner, &from_name, &held.subject);
        }
        Ok(())
    }

    /// The checker's answer about a file for a letter.
    ///
    /// The sender's page is told, so the file shows as ready or refused; then
    /// any letter that was waiting on it goes, or is not sent at all.
    pub(crate) fn mail_scanned(&mut self, token: &str, verdict: crate::scan::Verdict) {
        let Some(staged) = self.mail.as_mut().and_then(|m| m.staged.get_mut(token)) else {
            return;
        };
        staged.check = match verdict {
            crate::scan::Verdict::Clean => Check::Clean,
            crate::scan::Verdict::Infected(name) => Check::Refused(format!("the virus checker found {name} in it.")),
            crate::scan::Verdict::Failed(_) => Check::Refused("the virus checker could not read it.".into()),
        };
        let (owner, name, check) = (staged.owner, staged.name.clone(), staged.check.clone());
        let (state, reason) = match &check {
            Check::Clean => ("clean", String::new()),
            Check::Refused(why) => ("refused", why.clone()),
            Check::Checking => ("checking", String::new()),
        };
        let event = serde_json::json!({
            "type": "mail_attachment", "token": token, "name": name, "state": state, "reason": reason,
        });
        for session in self.presence.sessions_for(owner).to_vec() {
            if self.browsers.contains(&session.id) {
                self.send_event(session.id, event.clone());
            }
        }
        self.settle_held();
    }

    /// Send, or give up on, every held letter whose files are all decided.
    fn settle_held(&mut self) {
        let held = std::mem::take(&mut self.mail_held);
        for letter in held {
            let checks: Vec<(String, Option<Check>)> = letter
                .tokens
                .iter()
                .map(|t| {
                    let staged = self.mail.as_ref().and_then(|m| m.staged.get(t));
                    (staged.map(|s| s.name.clone()).unwrap_or_default(), staged.map(|s| s.check.clone()))
                })
                .collect();
            let refused = checks.iter().find_map(|(name, check)| match check {
                Some(Check::Refused(why)) => Some(format!("\"{name}\" was refused: {why}")),
                None => Some("one of its files is no longer there".to_string()),
                _ => None,
            });
            if let Some(why) = refused {
                let said = format!("Your message \"{}\" was not sent: {why}", letter.subject);
                for token in &letter.tokens {
                    if let Some(mail) = self.mail.as_mut() {
                        mail.unstage(token);
                    }
                }
                self.show_dialog(letter.who, "", &said);
                continue;
            }
            if checks.iter().any(|(_, c)| *c == Some(Check::Checking)) {
                self.mail_held.push(letter);
                continue;
            }
            let (who, subject) = (letter.who, letter.subject.clone());
            match self.deliver_held(letter) {
                Ok(()) => self.send_text(who, &format!("Your message \"{subject}\" has been sent.")),
                Err(why) => self.show_dialog(who, "", &format!("Your message \"{subject}\" was not sent: {why}")),
            }
        }
    }

    /// Somebody has a new letter. Told now if they are here; if they are not,
    /// they are told how many are waiting when they arrive.
    fn tell_new_mail(&mut self, owner: Dbref, from: &str, subject: &str) {
        if !self.presence.is_connected(owner) {
            return;
        }
        // Somebody who asked not to be disturbed still gets the letter, and
        // sees the count, but is not interrupted.
        if self.world.get(owner).is_some_and(|o| o.has_flag("HAVEN")) {
            self.push_views();
            return;
        }
        let said = format!("New message from {from}: {subject}");
        for session in self.presence.sessions_for(owner).to_vec() {
            if self.browsers.contains(&session.id) {
                self.send_event(session.id, super::notice(&said));
                self.send_event(session.id, serde_json::json!({ "type": "mail_arrived" }));
            }
        }
        self.send_text(owner, &format!("{said}. Type @mail to read it."));
        self.push_views();
    }

    /// Said on arrival: how many letters are waiting, if any.
    /// Said on arrival, to the connection that arrived: how many letters are
    /// waiting. Not to every window — the ones already open were told when
    /// they opened, and keep the bell's count.
    pub(super) fn remind_of_mail(&mut self, who: Dbref, session: u64) {
        let Some(count) = self.mail.as_ref().map(|m| m.unread(who)) else { return };
        if count == 0 {
            return;
        }
        let said = if count == 1 {
            "You have 1 unread message.".to_string()
        } else {
            format!("You have {count} unread messages.")
        };
        self.send_text_to_session(session, &format!("{said} Type @mail to read, or open Messages."));
    }

    /// How many unread letters each person has, for the badge on Messages.
    pub(super) fn unread_mail(&self, who: Dbref) -> usize {
        self.mail.as_ref().map_or(0, |m| m.unread(who))
    }

    /// What a page asked of its mailbox. The answer is for that page only.
    pub fn mail_asked(&mut self, who: Dbref, ask: Ask) -> Option<serde_json::Value> {
        let error = |text: &str| Some(serde_json::json!({ "type": "error", "text": text }));
        if self.mail.is_none() {
            return error("Messages are not kept on this server.");
        }
        // The same question `@mail` is asked at a terminal and the shortcut
        // bar asks before showing Messages. It was not asked here, so somebody
        // without it could still open the window from the object itself —
        // and send from it.
        if !crate::perm::may_run(&self.world, who, "@mail") {
            return error("You are not allowed to use Messages.");
        }
        match ask {
            Ask::List { folder } => Some(self.mail_event(who, folder, None)),
            Ask::Read { id } => {
                let folder = self.mail.as_ref()?.get(who, &id)?.folder;
                self.mail.as_mut()?.mark(who, &id, true);
                self.push_views();
                Some(self.mail_event(who, folder, Some(&id)))
            }
            Ask::Mark { id, read } => {
                let folder = self.mail.as_ref()?.get(who, &id)?.folder;
                self.mail.as_mut()?.mark(who, &id, read);
                self.push_views();
                Some(self.mail_event(who, folder, None))
            }
            Ask::Delete { id } => {
                let folder = self.mail.as_ref()?.get(who, &id)?.folder;
                self.mail.as_mut()?.delete(who, &id);
                self.push_views();
                Some(self.mail_event(who, folder, None))
            }
            Ask::Send { to, subject, body, attachments } => match self.send_mail(who, &to, &subject, &body, &attachments) {
                Ok(said) => {
                    let mut event = self.mail_event(who, Folder::Sent, None);
                    event["sent"] = serde_json::json!(said);
                    Some(event)
                }
                Err(why) => error(&why),
            },
        }
    }

    /// A folder's list, and perhaps one letter open.
    fn mail_event(&self, who: Dbref, folder: Folder, open: Option<&str>) -> serde_json::Value {
        let Some(mail) = self.mail.as_ref() else {
            return serde_json::json!({ "type": "mail", "letters": [] });
        };
        let letters: Vec<serde_json::Value> = mail.folder(who, folder).into_iter().map(summary).collect();
        serde_json::json!({
            "type": "mail",
            "folder": folder,
            "letters": letters,
            "unread": mail.unread(who),
            "open": open.and_then(|id| mail.get(who, id)).map(whole),
            "groups": crate::perm::may_run(&self.world, who, "@wall"),
        })
    }

    /// `@mail` at a terminal, or anywhere else a line is typed. The answer is
    /// lines of text.
    pub(super) fn mail_typed(&mut self, who: Dbref, ask: crate::cmd::MailAsk) -> Vec<String> {
        use crate::cmd::MailAsk;
        if self.mail.is_none() {
            return vec!["Messages are not kept on this server.".into()];
        }
        let numbered = |hub: &Hub, folder: Folder, n: usize| -> Option<String> {
            hub.mail.as_ref()?.folder(who, folder).get(n.checked_sub(1)?).map(|l| l.id.clone())
        };
        match ask {
            MailAsk::List(folder) => {
                let mail = self.mail.as_ref().expect("checked above");
                let letters = mail.folder(who, folder);
                if letters.is_empty() {
                    return vec![match folder {
                        Folder::Inbox => "Your inbox is empty.".into(),
                        Folder::Sent => "You have not sent anything.".into(),
                    }];
                }
                let mut lines = vec![match folder {
                    Folder::Inbox => format!("Inbox — {} unread:", mail.unread(who)),
                    Folder::Sent => "Sent:".to_string(),
                }];
                for (n, letter) in letters.iter().enumerate() {
                    let other = match folder {
                        Folder::Inbox => letter.from_name.clone(),
                        Folder::Sent => format!("to {}", letter.to.join(", ")),
                    };
                    lines.push(format!(
                        "{:>3}{} {:<16} {}  {}{}",
                        n + 1,
                        if letter.read { ' ' } else { '*' },
                        other,
                        when(letter.sent_at),
                        letter.subject,
                        if letter.attachments.is_empty() { String::new() } else {
                            format!("  [{} attached]", letter.attachments.len())
                        },
                    ));
                }
                lines.push("@mail <number> to read one.".into());
                lines
            }
            MailAsk::Read(folder, n) => {
                let Some(id) = numbered(self, folder, n) else {
                    return vec![format!("There is no message {n}.")];
                };
                self.mail.as_mut().expect("checked above").mark(who, &id, true);
                self.push_views();
                let letter = self.mail.as_ref().and_then(|m| m.get(who, &id)).cloned();
                let Some(letter) = letter else { return vec![] };
                let mut lines = vec![
                    format!("From: {}", letter.from_name),
                    format!("To: {}", letter.to.join(", ")),
                    format!("Date: {}", when(letter.sent_at)),
                    format!("Subject: {}", letter.subject),
                    String::new(),
                ];
                lines.extend(letter.body.lines().map(str::to_string));
                for attachment in &letter.attachments {
                    lines.push(if attachment.gone_at.is_some() {
                        format!("[{} — removed]", attachment.name)
                    } else {
                        format!(
                            "[attached: {} ({}) — open Messages on the desktop to download it]",
                            attachment.name,
                            crate::media::bytes_in_words(attachment.size as usize)
                        )
                    });
                }
                lines
            }
            MailAsk::Send { to, subject, body } => match self.send_mail(who, &to, &subject, &body, &[]) {
                Ok(said) | Err(said) => vec![said],
            },
            MailAsk::Reply { n, body } => {
                let Some(id) = numbered(self, Folder::Inbox, n) else {
                    return vec![format!("There is no message {n}.")];
                };
                let Some(letter) = self.mail.as_ref().and_then(|m| m.get(who, &id)).cloned() else {
                    return vec![];
                };
                let to = self.world.get(letter.from).map_or(letter.from_name.clone(), |o| o.name.clone());
                let subject = if letter.subject.starts_with("Re: ") {
                    letter.subject.clone()
                } else {
                    format!("Re: {}", letter.subject)
                };
                match self.send_mail(who, &to, &subject, &body, &[]) {
                    Ok(said) | Err(said) => vec![said],
                }
            }
            MailAsk::Delete(folder, n) => {
                let Some(id) = numbered(self, folder, n) else {
                    return vec![format!("There is no message {n}.")];
                };
                self.mail.as_mut().expect("checked above").delete(who, &id);
                self.push_views();
                vec![format!("Message {n} deleted.")]
            }
        }
    }

    /// Take away attached files past their time. From the upkeep loop.
    pub(super) fn expire_mail(&mut self) {
        let now = crate::mail::now();
        let Some(mail) = self.mail.as_mut() else { return };
        // Once an hour is plenty for a limit counted in days.
        if now - mail.last_swept < 3600 {
            return;
        }
        mail.last_swept = now;
        // Files uploaded for a letter that was never sent. Any letter still
        // held for its checks keeps what it names.
        let held: Vec<String> = self.mail_held.iter().flat_map(|h| h.tokens.clone()).collect();
        for token in mail.stale(now - STAGED_SECS) {
            if !held.contains(&token) {
                mail.unstage(&token);
            }
        }
        let gone = mail.expire(now);
        if gone > 0 {
            tracing::info!(gone, "attachments past their time were removed");
        }
    }
}

/// Whether an object is a mailbox window. Its `VIEW`, like the others.
pub fn is_messages(world: &crate::db::world::World, id: Dbref) -> bool {
    world.get(id).is_some_and(|o| o.otype == ObjType::Thing)
        && world
            .attr_value(id, "VIEW")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(VIEW))
}

/// The world's half of `POST /mail/attach`: keep a file aside for a letter and
/// have it checked. Runs on a blocking task, taking the lock twice and not
/// holding it while the bytes are written.
pub fn answer_attach(hub: &crate::net::Shared, who: Dbref, name: &str, bytes: Vec<u8>) -> Reply {
    let refused = |message: String| Reply::Refused { message };
    let (files, settings) = {
        let Ok(hub) = hub.lock() else { return Reply::Away };
        let (Some(mail), Some(scanner)) = (hub.mail.as_ref(), hub.scanner.as_ref()) else {
            return refused("Files cannot be sent with letters here.".into());
        };
        if !scanner.configured() {
            return refused(
                "Files cannot be sent with letters here: there is nothing to check them for viruses.".into(),
            );
        }
        if hub.is_guest(who) || !crate::perm::may_run(&hub.world, who, "@mail") {
            return refused("You cannot send messages.".into());
        }
        let settings = hub.mail_settings.clone();
        if bytes.is_empty() {
            return refused("That file is empty.".into());
        }
        if bytes.len() > settings.max_attachment_bytes {
            return refused(format!(
                "That file is {}, and the most a letter's file may be is {}.",
                crate::media::bytes_in_words(bytes.len()),
                crate::media::bytes_in_words(settings.max_attachment_bytes)
            ));
        }
        let (count, size) = mail.staged_by(who);
        if count >= settings.max_attachments {
            return refused(format!("A letter may carry {} files at most.", settings.max_attachments));
        }
        if size + bytes.len() as u64 > settings.max_letter_bytes as u64 {
            return refused(format!(
                "That would make {} of files, and a letter may carry {} in all.",
                crate::media::bytes_in_words(size as usize + bytes.len()),
                crate::media::bytes_in_words(settings.max_letter_bytes)
            ));
        }
        (mail.files.clone(), settings)
    };
    let _ = settings;

    let hash = match files.put(&bytes) {
        Ok(hash) => hash,
        Err(e) => {
            tracing::error!("a letter's file could not be kept: {e:#}");
            return refused("The file could not be kept. Try again in a moment.".into());
        }
    };
    let content_type = crate::net::transfer::kind_of(&bytes).unwrap_or_else(|| "application/octet-stream".into());
    let size = bytes.len() as u64;
    drop(bytes);

    let Ok(mut hub) = hub.lock() else { return Reply::Away };
    let name = crate::net::transfer::clean_name(name);
    let Some(mail) = hub.mail.as_mut() else { return Reply::Away };
    let token = mail.stage(Staged {
        owner: who,
        name: name.clone(),
        size,
        content_type,
        hash: hash.clone(),
        check: Check::Checking,
        at: crate::mail::now(),
    });
    let request = crate::scan::Request {
        id: format!("mail:{token}"),
        store: files,
        hash,
        picture: false,
        limits: crate::media::Limits::default(),
    };
    if !hub.scanner.as_ref().is_some_and(|s| s.send(request)) {
        if let Some(mail) = hub.mail.as_mut() {
            mail.unstage(&token);
        }
        return refused("The virus checker is busy. Try again in a minute.".into());
    }
    Reply::Uploaded {
        body: serde_json::json!({ "token": token, "name": name, "size": size }).to_string(),
    }
}

/// The world's half of `/mail/<letter>/file/<n>`: a file from a letter, for
/// the owner of that copy and nobody else, and only while it is kept.
pub fn answer_file(hub: &crate::net::Shared, viewer: Dbref, letter: &str, n: usize, span: Option<Span>) -> Reply {
    let (errand, name) = {
        let Ok(hub) = hub.lock() else { return Reply::Away };
        let Some(mail) = hub.mail.as_ref() else { return Reply::NotFound };
        let Some(attachment) = mail.get(viewer, letter).and_then(|l| l.attachments.get(n)) else {
            return Reply::NotFound;
        };
        let Some(hash) = attachment.blob.as_deref().and_then(crate::db::blob::BlobHash::parse) else {
            return Reply::NotFound;
        };
        (
            crate::net::pictures::Errand {
                store: mail.files.clone(),
                hash,
                // Always a download: somebody else's file, never shown.
                content_type: "application/octet-stream".into(),
            },
            attachment.name.clone(),
        )
    };
    match crate::net::pictures::run_errand(Some(errand), span) {
        Reply::Bytes { content_type, from, total, bytes, .. } => Reply::File { name, content_type, from, total, bytes },
        other => other,
    }
}

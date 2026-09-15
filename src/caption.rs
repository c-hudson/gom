//! A description written by looking at the picture.
//!
//! Somebody right-clicks a picture and asks for a description; a program the
//! operator has configured looks at it and writes one. The program is not part
//! of this server and this server does not care what it is: it is handed the
//! path to an image and a prompt, and whatever it prints is the answer. A
//! llama.cpp build with a vision model, `ollama run`, or a shell script that
//! does something else entirely all work the same way.
//!
//! It is a subprocess rather than a model compiled in, and that is a trade made
//! deliberately. Carrying one would mean several large crates and several
//! gigabytes of weights in a repository that argues about its dependencies, and
//! it would fix the choice of model at build time. Handing the job to a command
//! costs one config line and leaves the choice where it belongs.
//!
//! ## A caption is not a description
//!
//! `DESC` is the description: what a person wrote, and what `look` shows. A
//! **caption** is a machine's draft of one, kept in `_CAPTION` until somebody
//! reads it and says yes. They have different names so that no code and no
//! player ever has to work out which they are looking at, and accepting a
//! caption is the one moment the two meet.
//!
//! ## The shape
//!
//! The same shape as the script fetcher in [`crate::lang::net`], because it is
//! the same problem: work that takes a long time, must not hold the world lock
//! for a moment of it, and has to deliver an answer back into a world that has
//! carried on without it. Requests go out through a channel, one runner serves
//! them, answers come back through another channel and are drained under the
//! lock on the script tick.
//!
//! It differs from the fetcher in two ways, both on purpose. The runner is a
//! single loop rather than a task per request, because a machine has one model
//! and running two at once would finish neither sooner. And the request channel
//! is bounded, because a fetch is rate-limited by the scripts that make them
//! while a right-click is limited by nothing at all.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::db::blob::BlobHash;
use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;

/// How many may be waiting before the next is refused.
///
/// Small, because each one is seconds to minutes of one machine's attention and
/// a queue longer than this is a queue nobody is still waiting on. Refusing is
/// kinder than accepting and being slow: the person is told now rather than
/// wondering later.
pub const WAITING: usize = 8;

/// Which picture on an object would be looked at, and what names it.
///
/// Two kinds, because this server holds pictures two ways. One was uploaded and
/// lives in the blob store under the hash of its own bytes. The other shipped
/// with the server — the five room scenes in `web/assets/backgrounds`, and
/// anything else a builder has pointed an attribute at under `/assets/` — and
/// lives as an ordinary file under the web root.
///
/// Both are bytes this server can open, which is the only thing that matters
/// here. What cannot be described is a picture that is somewhere else entirely:
/// an attribute holding `https://…` names a file on another machine, and this
/// server has nothing to hand over.
///
/// It doubles as the answer to "is this still the same picture?". A caption can
/// take a minute to write and the picture may be replaced inside it, so the
/// subject is carried out and back and asked for again before the words are
/// written down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// An uploaded picture, named by the hash of its bytes.
    Uploaded(BlobHash),
    /// One the server itself holds, named by the path it is served at.
    Shipped(String),
    /// An uploaded sound, named by the hash of its bytes.
    ///
    /// A different program listens to it — `--image` means nothing to
    /// something reading audio — so which of the two ran is a property of the
    /// subject rather than a flag beside it.
    Sound(BlobHash),
}

/// Where an object keeps its picture, in the order the question is worth asking.
///
/// A room wears one as `BACKGROUND` and everything else as `PICTURE`, with
/// `ICON` behind that — which is how a player with a portrait and no picture
/// object still has something to look at. The order only ever decides anything
/// for a shipped picture: an uploaded one is stored once per object, so
/// whichever attribute points at it, the bytes are the same bytes.
fn picture_attrs(otype: ObjType) -> &'static [&'static str] {
    if otype == ObjType::Room {
        &["BACKGROUND", "PICTURE", "ICON"]
    } else {
        &["PICTURE", "ICON", "BACKGROUND"]
    }
}

/// The picture on an object that could be described, if there is one.
///
/// Here rather than in the command, because three places need the same answer
/// and they must not disagree: the command that starts the work, the window
/// that decides whether to offer it, and the tick that decides whether the
/// words that came back still belong to what is there now.
pub fn subject_of(world: &World, id: Dbref) -> Option<Subject> {
    let object = world.get(id)?;
    // An uploaded picture first and regardless of which attribute shows it.
    // `_PIC_FULL` is the one place the bytes are recorded, so an object that
    // has one has exactly one.
    if let Some(hash) = BlobHash::parse(object.attr_value("_PIC_FULL").unwrap_or_default()) {
        return Some(Subject::Uploaded(hash));
    }
    // Then a sound, which only a jukebox has and which is described by a
    // different program. After the picture rather than before: an object
    // wearing both is a thing you can see, and what it looks like is what a
    // description of it is usually about.
    if let Some(hash) = BlobHash::parse(object.attr_value("_SND_FULL").unwrap_or_default()) {
        return Some(Subject::Sound(hash));
    }
    for name in picture_attrs(object.otype) {
        let value = object.attr_value(name).unwrap_or_default().trim();
        // Under this server's own web root, and said as a plain relative path.
        // Anything else — another host, a scheme, a climb out of the directory
        // — is not ours to open.
        if value.starts_with("/assets/") && !value.contains("..") {
            return Some(Subject::Shipped(value.to_string()));
        }
    }
    None
}

/// Whether this object is waiting for words rather than having some.
///
/// "Has a description" cannot be "DESC is not empty", because it never is: the
/// registry gives every object "You see nothing special." the moment it is
/// created. Asked naively, a batch found that everything in a room was already
/// described and did nothing at all — which is how this function came to
/// exist rather than being two lines at a call site.
///
/// The default is read from the registry rather than written here, so the one
/// place that decides what an undescribed object says is the place that says
/// it.
///
/// A draft already waiting counts as described too. It is somebody's to accept
/// or throw away, and spending another minute of the machine on a second
/// opinion nobody asked for would be the wrong kind of helpful.
pub fn undescribed(world: &World, id: Dbref) -> bool {
    let said = world.attr_value(id, "DESC").unwrap_or_default().trim();
    let stock = crate::db::attr::spec("DESC").map_or("", |s| s.default).trim();
    if !said.is_empty() && said != stock {
        return false;
    }
    world.attr_value(id, "_CAPTION").unwrap_or_default().trim().is_empty()
}

/// What to run, and what to say to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The program. Empty means the feature is switched off.
    pub command: String,
    /// Its arguments, with `{image}` and `{prompt}` standing in.
    pub args: Vec<String>,
    /// What to ask for.
    pub prompt: String,
    pub timeout: Duration,
    pub max_chars: usize,
    /// The program that listens to a sound, if the operator has one.
    ///
    /// The timeout and the length cap are shared — they are about how long
    /// anybody should wait and how much a window can hold, which are the same
    /// questions whatever is being described.
    pub sound: Program,
}

/// One program and what to say to it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    pub command: String,
    pub args: Vec<String>,
    pub prompt: String,
}

impl Program {
    pub fn configured(&self) -> bool {
        !self.command.trim().is_empty()
    }
}

impl Settings {
    /// The program for one kind of subject, and what it wants to be told.
    ///
    /// The picture half is still spelled out at the top level rather than
    /// being a `Program` of its own: it is what the `[caption]` section has
    /// always been, and moving it would rename four settings in every
    /// operator's file to say nothing new.
    fn program_for(&self, subject: &Subject) -> Program {
        match subject {
            Subject::Sound(_) => self.sound.clone(),
            Subject::Uploaded(_) | Subject::Shipped(_) => self.picture(),
        }
    }

    /// The program that looks at pictures.
    pub fn picture(&self) -> Program {
        Program {
            command: self.command.clone(),
            args: self.args.clone(),
            prompt: self.prompt.clone(),
        }
    }
}

/// One picture to look at.
#[derive(Debug, Clone)]
pub struct Request {
    /// What the caption will be written on.
    pub about: Dbref,
    /// Where the bytes are.
    pub image: PathBuf,
    /// What the picture was when it was asked for.
    ///
    /// Carried all the way out and back so that a caption which took a minute
    /// to write cannot be pinned on a picture that was replaced in the middle
    /// of it. See the check where the answer is applied.
    pub subject: Subject,
    /// Who asked, so they can be told.
    pub who: Dbref,
    /// The object's name when it was asked for, for the sentence they get back.
    pub name: String,
    /// What the picture is, as a media type — `image/jpeg` and the like.
    ///
    /// Carried because a blob's name is its hash and has no extension, and a
    /// program asked to look at a picture may well decide what it is from one.
    pub media_type: String,
}

/// What came of it.
#[derive(Debug, Clone)]
pub struct Answer {
    pub about: Dbref,
    pub subject: Subject,
    pub who: Dbref,
    pub name: String,
    /// The caption, or why there is not one.
    pub result: Result<String, String>,
}

/// Carries pictures out and captions back.
pub struct Captioner {
    outgoing: mpsc::Sender<Request>,
    incoming: mpsc::UnboundedReceiver<Answer>,
}

impl Captioner {
    /// Build one, and the channels a runner needs to serve it.
    pub fn new() -> (
        Captioner,
        mpsc::Receiver<Request>,
        mpsc::UnboundedSender<Answer>,
    ) {
        let (outgoing, requests) = mpsc::channel(WAITING);
        let (answers, incoming) = mpsc::unbounded_channel();
        (Captioner { outgoing, incoming }, requests, answers)
    }

    /// Ask for one. Whether there was room to ask.
    ///
    /// Never waits: the caller is holding the world lock, and a queue that made
    /// it wait would be a queue that stopped everybody else from typing.
    pub fn send(&self, request: Request) -> bool {
        self.outgoing.try_send(request).is_ok()
    }

    /// How many are queued but not yet started.
    ///
    /// Asked before handing over the next of a batch, so a roomful does not
    /// fill the queue and be refused for the rest of it. `capacity` is what is
    /// *left*, which is the question turned round.
    pub fn waiting(&self) -> usize {
        WAITING.saturating_sub(self.outgoing.capacity())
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
/// One at a time, and that is the whole design: a machine has one model, and
/// two of it running at once would finish neither sooner while making the rest
/// of the server share what is left.
pub async fn run(
    mut requests: mpsc::Receiver<Request>,
    answers: mpsc::UnboundedSender<Answer>,
    settings: Settings,
    scratch: PathBuf,
) {
    while let Some(request) = requests.recv().await {
        let program = settings.program_for(&request.subject);
        let job = match request.subject {
            Subject::Sound(_) => "listen to a sound",
            _ => "look at a picture",
        };
        let result = match &request.subject {
            // The blob is named by its hash and has no extension. `Handed` puts
            // a name a program will recognise beside it and takes it away again
            // when this iteration ends, however it ends.
            //
            // A sound wants the same treatment and for a stronger reason: a
            // decoder that cannot tell an mp3 from a flac by its name will not
            // guess, where a picture library usually sniffs the bytes.
            Subject::Uploaded(hash) | Subject::Sound(hash) => {
                match Handed::new(&request.image, &scratch, hash.as_str(), &request.media_type) {
                    Ok(handed) => {
                        describe(handed.path(), &program, &settings, job).await
                    }
                    Err(e) => {
                        Err(format!("The file could not be put somewhere to look at: {e}"))
                    }
                }
            }
            // A file the server already serves, under a name that already ends
            // in what it is. Nothing to link and nothing to clean up — only the
            // same lesson `Handed` learned the hard way, which is that the path
            // has to be absolute before anybody else is asked to resolve it.
            Subject::Shipped(_) => match std::fs::canonicalize(&request.image) {
                Ok(path) => describe(&path, &program, &settings, job).await,
                Err(e) => Err(format!(
                    "{} is not where this server keeps its pictures: {e}",
                    request.image.display()
                )),
            },
        };
        if let Err(reason) = &result {
            tracing::warn!(about = %request.about, reason, "no caption");
        }
        let _ = answers.send(Answer {
            about: request.about,
            subject: request.subject,
            who: request.who,
            name: request.name,
            result,
        });
    }
}

/// Run the configured program against one image and read what it says.
pub async fn describe(
    image: &Path,
    program: &Program,
    settings: &Settings,
    job: &str,
) -> Result<String, String> {
    if !program.configured() {
        return Err(format!("Nobody has told this server how to {job}."));
    }

    let args: Vec<String> = program
        .args
        .iter()
        .map(|arg| fill(arg, image, &program.prompt))
        .collect();

    // Arguments, not a command line. Nothing here is ever handed to a shell:
    // the path is this server's own and the prompt is the operator's, but a
    // program that is spelled out once as a list of words cannot be persuaded
    // to be a different program by anything in either of them.
    let mut command = tokio::process::Command::new(&program.command);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // The supervisor sets this the other way for the world process, which
        // it means to stop politely and wait for. A model is the other case:
        // `@reload` replaces this process, and a caption left running would be
        // gigabytes and every core, orphaned, answering to nobody.
        .kill_on_drop(true);

    let child = command
        .spawn()
        .map_err(|e| format!("{} would not start: {e}", program.command))?;

    let finished = tokio::time::timeout(settings.timeout, child.wait_with_output()).await;
    let output = match finished {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(format!("{} could not be read: {e}", program.command)),
        Err(_) => {
            // The timeout drops the future that was waiting; it does not end
            // the process. Without this the model carries on to the end of
            // whatever it was doing, holding the card, answering to nobody.
            //
            // `wait_with_output` took the child by value, so the kill goes
            // through `kill_on_drop` above as this returns — which is exactly
            // what that flag is there for.
            return Err(format!(
                "That took longer than {} seconds.",
                settings.timeout.as_secs()
            ));
        }
    };

    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().next_back().unwrap_or("").trim();
        let ended = match output.status.code() {
            Some(code) => format!("ended with {code}"),
            None => "was stopped".to_string(),
        };
        return Err(if said.is_empty() {
            format!("{} {ended}.", program.command)
        } else {
            format!("{} {ended}: {said}", program.command)
        });
    }

    let said = clean(&String::from_utf8_lossy(&output.stdout), settings.max_chars);
    if said.is_empty() {
        return Err(format!("{} said nothing about it.", program.command));
    }
    Ok(said)
}

/// One argument with the stand-ins filled in.
///
/// `{sound}` as well as `{image}`, and both always: a program is handed one
/// file and the two names are two ways of saying "the one you were given". An
/// operator who writes the wrong one still gets a working command rather than a
/// program told nothing, and the startup check still asks for the right one so
/// a file that mentions neither is caught before anybody waits on it.
fn fill(arg: &str, image: &Path, prompt: &str) -> String {
    let path = image.to_string_lossy();
    arg.replace("{image}", &path)
        .replace("{sound}", &path)
        .replace("{prompt}", prompt)
}

/// What a program said, made fit to keep.
///
/// The order of these four is not arbitrary and swapping any two of them is a
/// bug:
///
/// 1. Escape sequences go first, whole. A program that writes to a terminal for
///    a living may well dress its output up, and `ollama` does: it moves the
///    cursor about to re-wrap what it has already printed. Dropping the escape
///    character alone would leave `[3D` and `[K` sitting in the middle of
///    somebody's description as letters. This was found by running one.
/// 2. Then control characters, **except newline**. The precedent is the one
///    used on an uploaded track's name, which drops every control character —
///    but doing that here would take the paragraph breaks with it, and a
///    paragraph or two is the entire point.
/// 3. Then every `%` is doubled, because output now passes through
///    [`crate::colour::to_ansi`] on its way to a screen and `%x` and a letter
///    there is a colour. A model that wrote `%xr` would otherwise be painting
///    somebody's description red. Doubled, `100%` stays `100%` and `%xr` stays
///    `%xr`.
/// 4. Then it is cut to length — *after* the doubling, because cutting first
///    could leave a `%%` with one half missing, which is a colour code again.
/// 5. Then trimmed, because cutting mid-sentence tends to leave a space.
fn clean(said: &str, max_chars: usize) -> String {
    let kept: String = undress(said)
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let spoken = in_your_own_voice(kept.trim(), rand::random::<u32>() as usize);
    let doubled = spoken.replace('%', "%%");
    let mut cut: String = doubled.chars().take(max_chars).collect();
    // Cutting can land between the two halves of a doubled per cent. A lone
    // `%` at the very end happens to be harmless — there is nothing after it
    // for `%x` to be made of — but that is a fact about another module, and
    // leaving the pair broken here means this one is only correct as long as
    // that stays true. So the odd half goes.
    if cut.chars().rev().take_while(|c| *c == '%').count() % 2 == 1 {
        cut.pop();
    }
    cut.trim().to_string()
}

/// Take the terminal dressing off, sequence by sequence.
///
/// `ESC [` then parameters then one letter that names it, which is every colour
/// code, cursor move and line-erase a program is likely to emit; and `ESC ]`
/// then a string ended by a bell or `ESC \\`, which is how a terminal is told
/// things like a window title. Anything else after an escape is one character
/// long, and goes with it.
///
/// Written here rather than reached for from the page's renderer because they
/// answer opposite questions: that one asks what a sequence *means* so it can
/// draw it, and this one only needs to know where it ends.
fn undress(said: &str) -> String {
    let mut out = String::with_capacity(said.len());
    let mut chars = said.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // Up to and including the letter that ends it.
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // Up to a bell, or an escape and a backslash.
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // A lone escape, or one of the short two-character sequences.
            _ => {}
        }
    }
    out
}

/// The stock phrases a model opens with, and what they are worth.
///
/// Asked to describe a picture, a model answers as though asked *about* one:
/// "The scene depicts a futuristic control room." The prompt already tells it
/// not to mention that it is looking at a picture and it stops short of that,
/// but the shape of the sentence stays — a caption about a room rather than a
/// description of one. The words after it are usually right; it is the first
/// four that are the wrong voice.
///
/// Matched longest-first, so "The scene depicts" is taken before "The scene".
const STOCK_OPENINGS: &[&str] = &[
    "the image appears to depict",
    "this image appears to show",
    "the picture appears to show",
    "the scene appears to be",
    "the image depicts",
    "this image depicts",
    "the image shows",
    "this image shows",
    "the scene depicts",
    "the scene shows",
    "the photo shows",
    "the photograph shows",
    "this picture shows",
    "the picture shows",
    "the image features",
    "the scene features",
    "the image is of",
    "the scene is",
    "depicted here is",
    "shown here is",
];

/// What a description can begin with instead.
///
/// Each is followed by whatever the model said next, which is a noun phrase
/// — "a futuristic control room with a raised console" — so every one of these
/// has to read properly in front of an "a" or an "an", and none of them may
/// need the sentence to be about a room in particular: half the pictures
/// anybody hangs up are of outdoors.
const OPENINGS: &[&str] = &[
    "You see",
    "Before you is",
    "Around you is",
    "Here you find",
    "You find yourself looking at",
    "Laid out before you is",
    "In front of you is",
];

/// Put a description in the second person, if it began in the wrong voice.
///
/// Returns the text unchanged when it does not start with one of the stock
/// phrases, which is the safe answer: something that begins "Standing at the
/// water's edge" is already a description and gluing "You see" to the front of
/// it would make it nonsense.
fn in_your_own_voice(said: &str, pick: usize) -> String {
    let lowered = said.to_lowercase();
    let mut found: Option<&str> = None;
    for stock in STOCK_OPENINGS {
        if !lowered.starts_with(stock) {
            continue;
        }
        // Longest wins, so a phrase that is the start of a longer one does not
        // take it first.
        if found.is_none_or(|had: &str| stock.len() > had.len()) {
            found = Some(stock);
        }
    }
    let Some(stock) = found else {
        return said.to_string();
    };

    let rest = said[stock.len()..].trim_start();
    if rest.is_empty() {
        return said.to_string();
    }
    let opening = OPENINGS[pick % OPENINGS.len()];
    // The remainder keeps whatever case it had — it was the middle of a
    // sentence and reads as the middle of one — except where the model
    // capitalised a proper noun, which lowercasing would spoil. So it is left
    // exactly alone.
    format!("{opening} {rest}")
}

/// The file extension a stored picture should be handed over with.
///
/// `_PIC_TYPE` holds a media type, because that is what a browser is told. A
/// program reading a file off disk often wants the other spelling, and a blob
/// has no extension at all — its name is its hash. Nothing in the server went
/// this direction before.
pub fn extension_for(media_type: &str) -> &'static str {
    match media_type.trim() {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        // Sound, where the name matters more than it does for a picture: a
        // decoder that cannot tell an mp3 from a flac by its name will refuse
        // rather than guess, where an image library usually sniffs the bytes.
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" | "application/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/webm" => "weba",
        // Everything the picture uploader produces is one of the four above,
        // and JPEG is what it produces unless transparency was actually used.
        // A type from somewhere else is guessed at rather than refused: the
        // program is going to look at the bytes, and the name is a courtesy.
        _ => "jpg",
    }
}

/// A picture put where a program can be pointed at it.
///
/// A blob is named by its hash and has no extension, and a program may well
/// sniff by one. A hard link costs nothing and shares the bytes; where that
/// cannot be done — another filesystem, a platform that will not — the bytes
/// are copied instead.
///
/// The file goes away when this does, including by way of an error return or a
/// panic, which is the reason it is a type and not two lines at a call site.
pub struct Handed {
    path: PathBuf,
}

impl Handed {
    pub fn new(blob: &Path, into: &Path, stem: &str, media_type: &str) -> std::io::Result<Handed> {
        std::fs::create_dir_all(into)?;
        // **Absolute**, and this is the whole reason `into` is canonicalised
        // rather than used as given. The database directory is configured as
        // `data` by default — a relative path, which this server resolves
        // against its own working directory. The program at the other end
        // resolves it against *its* own, finds nothing there, and, in the case
        // of the one most people will use, says nothing about it and describes
        // a picture it never saw. The answer that came back was a confident,
        // fluent paragraph about a market that did not exist.
        //
        // A program that cannot find the file should say so; several will not.
        // So the file is handed over by a name that means the same thing to
        // everybody, which is the only part of it this server controls.
        let into = std::fs::canonicalize(into)?;
        let path = into.join(format!("{}.{}", stem, extension_for(media_type)));
        if path.exists() {
            // Left behind by a run that was killed between the link and the
            // unlink. The bytes are named by their own hash, so what is there
            // is already the right thing.
            return Ok(Handed { path });
        }
        if std::fs::hard_link(blob, &path).is_err() {
            std::fs::copy(blob, &path)?;
        }
        Ok(Handed { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Handed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_with(otype: ObjType, name: &str, attr: &str, value: &str) -> (World, Dbref) {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let id = w.create(otype, name, Dbref::GOD).unwrap();
        w.set_attr_internal(id, attr, value).unwrap();
        (w, id)
    }

    #[test]
    fn an_uploaded_picture_is_named_by_its_own_bytes() {
        let hash = BlobHash::of(b"a photograph");
        let (w, lamp) = world_with(ObjType::Thing, "Lamp", "_PIC_FULL", hash.as_str());
        assert_eq!(subject_of(&w, lamp), Some(Subject::Uploaded(hash)));
    }

    #[test]
    fn a_scene_the_server_ships_is_a_picture_like_any_other() {
        // The five room scenes are files on this disk. Treating them as
        // undescribable was a rule about the blob store, not about pictures,
        // and it refused every room nobody had dropped a photograph on.
        let (w, room) = world_with(
            ObjType::Room,
            "Library",
            "BACKGROUND",
            "/assets/backgrounds/library.jpg",
        );
        assert_eq!(
            subject_of(&w, room),
            Some(Subject::Shipped("/assets/backgrounds/library.jpg".to_string()))
        );
    }

    #[test]
    fn the_stock_description_does_not_count_as_a_description() {
        // The bug this exists for: `DESC` is never empty, because the registry
        // gives every object "You see nothing special." the moment it is made.
        // Asked naively, a batch found that everything in a room was already
        // described and did nothing whatsoever.
        let (mut w, lamp) = world_with(ObjType::Thing, "Lamp", "_PIC_FULL", &"a".repeat(64));
        assert!(
            undescribed(&w, lamp),
            "a brand new object counted as already described"
        );

        w.set_attr_internal(lamp, "DESC", "A dented brass lamp.").unwrap();
        assert!(!undescribed(&w, lamp));

        // And a draft waiting counts too: it is somebody's to accept or throw
        // away, and a second opinion nobody asked for is the wrong kind of
        // helpful.
        w.set_attr_internal(lamp, "DESC", "").unwrap();
        w.set_attr_internal(lamp, "_CAPTION", "Waiting to be read.").unwrap();
        assert!(!undescribed(&w, lamp));
    }

    #[test]
    fn a_sound_is_a_subject_of_its_own() {
        // A different program listens to it, so which one ran has to be a
        // property of the subject rather than a flag somebody remembers to
        // pass beside it.
        let hash = BlobHash::of(b"a song");
        let (w, jukebox) = world_with(ObjType::Thing, "Jukebox", "_SND_FULL", hash.as_str());
        assert_eq!(subject_of(&w, jukebox), Some(Subject::Sound(hash)));
    }

    #[test]
    fn the_program_that_runs_is_chosen_by_what_is_being_described() {
        let mut s = settings("/bin/look", &["--image", "{image}"]);
        s.sound = Program {
            command: "/bin/listen".into(),
            args: vec!["-f".into(), "{sound}".into()],
            prompt: "What can you hear?".into(),
        };
        assert_eq!(s.program_for(&Subject::Sound(BlobHash::of(b"x"))).command, "/bin/listen");
        assert_eq!(s.program_for(&Subject::Uploaded(BlobHash::of(b"x"))).command, "/bin/look");
        assert_eq!(s.program_for(&Subject::Shipped("/assets/a.jpg".into())).command, "/bin/look");
    }

    #[tokio::test]
    async fn a_listener_that_is_not_configured_says_so_rather_than_running_the_looker() {
        // The worst available failure: handing an audio file to a vision model
        // because the sound half was left empty. It is refused instead, and
        // the sentence says which half is missing.
        let s = settings("/bin/echo", &["{image}"]);
        let refused = super::describe(Path::new("/tmp/x.mp3"), &s.sound, &s, "listen to a sound")
            .await
            .unwrap_err();
        assert!(refused.contains("listen to a sound"), "{refused}");
    }

    #[tokio::test]
    async fn a_recording_reaches_the_program_that_was_told_to_listen() {
        let mut s = settings("", &[]);
        s.sound = Program {
            command: "/bin/echo".into(),
            args: vec!["heard:".into(), "{sound}".into()],
            prompt: "what is it".into(),
        };
        let said = super::describe(Path::new("/tmp/song.mp3"), &s.sound, &s, "listen to a sound")
            .await
            .unwrap();
        assert!(said.contains("/tmp/song.mp3"), "{said}");
    }

    #[test]
    fn a_recording_is_handed_over_by_a_name_that_says_what_it_is() {
        // More important than it is for a picture: a decoder that cannot tell
        // an mp3 from a flac by its name refuses rather than guessing, where
        // an image library usually sniffs the bytes.
        for (media, want) in [
            ("audio/mpeg", "mp3"),
            ("audio/ogg", "ogg"),
            ("audio/wav", "wav"),
            ("audio/flac", "flac"),
            ("audio/mp4", "m4a"),
            ("audio/webm", "weba"),
        ] {
            assert_eq!(extension_for(media), want, "{media}");
        }
    }

    #[test]
    fn a_picture_somewhere_else_is_not_ours_to_hand_over() {
        for address in [
            "https://example.com/hall.jpg",
            "//example.com/hall.jpg",
            "/assets/../../etc/passwd",
            "assets/backgrounds/library.jpg",
            "",
        ] {
            let (w, room) = world_with(ObjType::Room, "Away", "BACKGROUND", address);
            assert_eq!(subject_of(&w, room), None, "{address:?} was accepted");
        }
    }

    #[test]
    fn an_uploaded_picture_wins_over_whatever_the_attribute_says() {
        // The public attribute holds a URL the page fetches; `_PIC_FULL` holds
        // the bytes. A room with a scene on it and a photograph dropped over
        // the top is showing the photograph, so that is what gets described.
        let hash = BlobHash::of(b"a photograph");
        let (mut w, room) = world_with(
            ObjType::Room,
            "Solar",
            "BACKGROUND",
            "/assets/backgrounds/library.jpg",
        );
        w.set_attr_internal(room, "_PIC_FULL", hash.as_str()).unwrap();
        assert_eq!(subject_of(&w, room), Some(Subject::Uploaded(hash)));
    }

    #[test]
    fn a_player_with_a_portrait_and_no_picture_still_has_one() {
        // A person's picture is their ICON. Looking only where a thing keeps
        // its picture would have left every player out.
        let (w, alice) = world_with(ObjType::Player, "Alice", "ICON", "/assets/portrait.jpg");
        assert_eq!(
            subject_of(&w, alice),
            Some(Subject::Shipped("/assets/portrait.jpg".to_string()))
        );
    }

    /// Look at a picture with whatever the settings name, which is what every
    /// test here is doing.
    async fn describe(path: &Path, settings: &Settings) -> Result<String, String> {
        super::describe(path, &settings.picture(), settings, "look at a picture").await
    }

    fn settings(command: &str, args: &[&str]) -> Settings {
        Settings {
            command: command.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            prompt: "What is this?".to_string(),
            timeout: Duration::from_secs(5),
            max_chars: 1200,
            sound: Program::default(),
        }
    }

    #[test]
    fn an_argument_learns_where_the_picture_is() {
        let filled = fill("{image}", Path::new("/tmp/a.jpg"), "ask");
        assert_eq!(filled, "/tmp/a.jpg");
        // And inside a longer argument, which is how some programs take it.
        assert_eq!(
            fill("--image={image}", Path::new("/tmp/a.jpg"), "ask"),
            "--image=/tmp/a.jpg"
        );
        assert_eq!(fill("{prompt}", Path::new("/tmp/a.jpg"), "ask"), "ask");
        // An argument mentioning neither is left exactly alone.
        assert_eq!(fill("-ngl", Path::new("/tmp/a.jpg"), "ask"), "-ngl");
    }

    #[test]
    fn nothing_is_handed_to_a_shell() {
        // The one line of this module that would matter most if it were wrong.
        // A prompt is the operator's and a path is the server's, but a program
        // spelled out as a list of words cannot be talked into being another.
        // Only the half above the tests. `include_str!` takes this module
        // too, and the first version of this read its own assertion and
        // failed on the line that was looking for the fault.
        let source = include_str!("caption.rs");
        let working = source.split("#[cfg(test)]").next().unwrap_or_default();
        let code = working
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("sh\", \"-c") && !code.contains("\"-c\""),
            "a shell crept in"
        );
        assert!(
            code.contains("Command::new(&program.command)"),
            "the program is no longer named directly"
        );
    }

    #[test]
    fn a_caption_cannot_colour_itself() {
        // Output passes through `colour::to_ansi` on its way to a screen, where
        // `%x` and a letter is a colour code. A model that wrote one would be
        // painting somebody's description red.
        let said = clean("a %xred%xn sign, 50% faded", 1200);
        assert_eq!(said, "a %%xred%%xn sign, 50%% faded");
        assert_eq!(crate::colour::strip(&said), "a %xred%xn sign, 50% faded");
    }

    #[test]
    fn cutting_happens_after_doubling_and_never_splits_a_pair() {
        // Cut first and a `%%` can lose half of itself, which turns the tail of
        // a description back into a colour code — the exact thing the doubling
        // was for.
        for limit in 1..12 {
            let said = clean("%%%%%%", limit);
            assert_eq!(
                said.matches('%').count() % 2,
                0,
                "a per cent was left on its own at {limit}: {said:?}"
            );
        }
    }

    #[test]
    fn a_stock_opening_is_traded_for_one_in_the_second_person() {
        // "The scene depicts a futuristic control room" is an answer about a
        // picture. A description is what somebody standing there would read.
        let said = in_your_own_voice("The scene depicts a futuristic control room.", 0);
        assert_eq!(said, "You see a futuristic control room.");
    }

    #[test]
    fn there_are_several_openings_and_they_are_not_all_the_same_one() {
        // Seven, so a room full of described pictures does not read like a
        // form letter.
        assert!(OPENINGS.len() >= 7, "only {} to choose from", OPENINGS.len());
        let seen: std::collections::HashSet<String> = (0..OPENINGS.len())
            .map(|pick| in_your_own_voice("The image shows a brass lamp.", pick))
            .collect();
        assert_eq!(seen.len(), OPENINGS.len(), "two of them come out the same");
        for said in &seen {
            assert!(
                said.ends_with("a brass lamp."),
                "the description itself was changed: {said:?}"
            );
        }
    }

    #[test]
    fn every_opening_reads_in_front_of_what_follows_it() {
        // Each is glued to a noun phrase, so none of them may end in a word
        // that needs something else after it, and none may assume the picture
        // is of a room — half of them are of outdoors.
        for opening in OPENINGS {
            // Not "in" and not "on": those say the reader is *inside* what
            // follows, and half the pictures anybody hangs up are of
            // outdoors — "You are standing in a rugged coastline" is not a
            // sentence. "Looking at" one is fine, which is why the rule names
            // the two words it means rather than prepositions in general.
            assert!(
                !opening.ends_with(" in") && !opening.ends_with(" on"),
                "{opening:?} puts the reader inside whatever follows, and a \
                 picture may be of a hillside"
            );
            assert!(
                opening.chars().next().is_some_and(|c| c.is_uppercase()),
                "{opening:?} does not start a sentence"
            );
        }
    }

    #[test]
    fn the_longest_stock_phrase_wins() {
        // "The scene depicts" starts with "The scene". Taking the shorter one
        // would leave "depicts a control room" glued to "You see".
        let said = in_your_own_voice("The scene depicts a control room.", 0);
        assert_eq!(said, "You see a control room.");
    }

    #[test]
    fn a_description_that_is_already_in_the_right_voice_is_left_alone() {
        // The safe answer. Gluing "You see" onto something that already reads
        // as a description makes nonsense of both.
        for said in [
            "Standing at the water's edge, the rocks are slick with rain.",
            "A brass lamp sits on the table.",
            "Tall windows let in a grey light.",
        ] {
            assert_eq!(in_your_own_voice(said, 3), said);
        }
    }

    #[test]
    fn a_stock_phrase_with_nothing_after_it_is_left_alone() {
        // Reading past the end of what was said is how this would crash.
        assert_eq!(in_your_own_voice("The image shows", 0), "The image shows");
        assert_eq!(in_your_own_voice("The image shows   ", 0), "The image shows   ");
    }

    #[test]
    fn a_program_that_dresses_its_output_up_does_not_dress_the_description_up() {
        // Found by running `ollama`, which moves the cursor about to re-wrap
        // what it has already printed. Dropping the escape character alone
        // leaves `[3D` and `[K` in the middle of a sentence as letters.
        let said = clean(
            "\u{1b}[?25la group of people\u{1b}[3D\u{1b}[K around a fire\u{1b}[0m",
            1200,
        );
        assert_eq!(said, "a group of people around a fire");
    }

    #[test]
    fn a_window_title_a_program_sets_does_not_become_the_description() {
        // The other family: `ESC ]` and a string, ended by a bell.
        assert_eq!(clean("\u{1b}]0;some title\u{7}a lamp", 1200), "a lamp");
        // And the same ended the other legal way.
        assert_eq!(clean("\u{1b}]0;t\u{1b}\\a lamp", 1200), "a lamp");
    }

    #[test]
    fn paragraphs_survive_but_control_characters_do_not() {
        // The precedent for cleaning free text drops every control character.
        // Doing that here would take the paragraph breaks with it, and a
        // paragraph or two is what this feature is for.
        let said = clean("First line.\n\nSecond line.\u{7}\u{1b}[31m", 1200);
        assert_eq!(said, "First line.\n\nSecond line.");
    }

    #[test]
    fn a_media_type_becomes_a_name_a_program_will_recognise() {
        assert_eq!(extension_for("image/png"), "png");
        assert_eq!(extension_for("image/jpeg"), "jpg");
        assert_eq!(extension_for("image/webp"), "webp");
        // Anything unexpected is guessed rather than refused: the program is
        // going to read the bytes, and the name is a courtesy.
        assert_eq!(extension_for(""), "jpg");
        assert_eq!(extension_for("application/octet-stream"), "jpg");
    }

    #[test]
    fn a_picture_is_handed_over_by_a_name_that_means_the_same_to_everybody() {
        // The bug this exists for: the database directory is `data` by
        // default, so the staged picture was handed over as
        // `data/scratch/<hash>.jpg`. This server resolved that against its own
        // working directory; the program resolved it against its own, found
        // nothing, and described a picture it had never seen without
        // mentioning that it had not seen one.
        let dir = std::env::temp_dir().join(format!("gom-abs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blob = dir.join("blob");
        std::fs::write(&blob, b"bytes").unwrap();
        let hash = BlobHash::of(b"bytes");

        // Asked for with a relative directory, which is what the configuration
        // gives by default.
        let here = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let handed = Handed::new(Path::new("blob"), Path::new("."), hash.as_str(), "image/png").unwrap();
        let path = handed.path().to_path_buf();
        std::env::set_current_dir(here).unwrap();

        assert!(
            path.is_absolute(),
            "the picture is handed over as {path:?}, which means one thing \
             here and another wherever the program runs"
        );
        drop(handed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_handed_over_goes_away_again() {
        let dir = std::env::temp_dir().join(format!("gom-caption-{}", std::process::id()));
        let blob = dir.join("blob");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&blob, b"not really a picture").unwrap();
        let hash = BlobHash::of(b"not really a picture");

        let path = {
            let handed = Handed::new(&blob, &dir, hash.as_str(), "image/png").unwrap();
            assert!(handed.path().exists());
            assert!(
                handed.path().extension().is_some_and(|e| e == "png"),
                "a program sniffing by extension would not know what it had"
            );
            handed.path().to_path_buf()
        };
        assert!(!path.exists(), "the picture was left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_program_that_says_something_is_believed() {
        let out = describe(Path::new("/tmp/x.png"), &settings("/bin/echo", &["a lamp"]))
            .await
            .expect("echo said nothing");
        assert_eq!(out, "a lamp");
    }

    #[tokio::test]
    async fn the_picture_reaches_the_program() {
        // The point of the whole exercise: whatever runs is told where to look.
        let out = describe(
            Path::new("/tmp/a-picture.png"),
            &settings("/bin/echo", &["{image}"]),
        )
        .await
        .unwrap();
        assert_eq!(out, "/tmp/a-picture.png");
    }

    #[tokio::test]
    async fn a_program_that_fails_is_reported_rather_than_believed() {
        let refused = describe(Path::new("/tmp/x.png"), &settings("/bin/false", &[]))
            .await
            .unwrap_err();
        assert!(refused.contains("ended with 1"), "{refused}");
    }

    #[tokio::test]
    async fn a_program_that_is_not_there_is_reported() {
        let refused = describe(
            Path::new("/tmp/x.png"),
            &settings("/nowhere/no-such-describer", &[]),
        )
        .await
        .unwrap_err();
        assert!(refused.contains("would not start"), "{refused}");
    }

    #[tokio::test]
    async fn a_program_that_says_nothing_is_not_a_caption() {
        // An empty description is worse than none: it would sit in the window
        // as a draft somebody had to decide about.
        let refused = describe(Path::new("/tmp/x.png"), &settings("/bin/true", &[]))
            .await
            .unwrap_err();
        assert!(refused.contains("said nothing"), "{refused}");
    }

    #[tokio::test]
    async fn a_program_that_never_finishes_is_cut_off_and_killed() {
        // Dropping the future that was waiting does not end the process, which
        // is why `kill_on_drop` is set. Without both, a model that hung would
        // hold the card until the machine was rebooted.
        let mut slow = settings("/bin/sleep", &["30"]);
        slow.timeout = Duration::from_millis(120);
        let started = std::time::Instant::now();
        let refused = describe(Path::new("/tmp/x.png"), &slow).await.unwrap_err();
        assert!(refused.contains("longer than"), "{refused}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "it waited for the program rather than cutting it off"
        );
    }

    #[tokio::test]
    async fn with_nothing_configured_it_says_so_rather_than_trying() {
        let refused = describe(Path::new("/tmp/x.png"), &settings("", &[]))
            .await
            .unwrap_err();
        assert!(refused.contains("how to look at a picture"), "{refused}");
        assert!(!settings("", &[]).picture().configured());
        assert!(settings("/bin/echo", &[]).picture().configured());
    }

    #[tokio::test]
    async fn a_full_queue_is_refused_rather_than_joined() {
        // A fetch is rate-limited by the scripts making them; a right-click is
        // limited by nothing, and each of these is minutes of one machine.
        let (captioner, _requests, _answers) = Captioner::new();
        let asking = || Request {
            about: Dbref(5),
            image: PathBuf::from("/tmp/x.png"),
            subject: Subject::Uploaded(BlobHash::of(b"x")),
            who: Dbref(1),
            name: "Lamp".to_string(),
            media_type: "image/png".to_string(),
        };
        for at in 0..WAITING {
            assert!(captioner.send(asking()), "refused at {at}, before it was full");
        }
        assert!(!captioner.send(asking()), "the queue grew past its bound");
    }

    #[tokio::test]
    async fn an_answer_comes_back_to_whoever_asked() {
        let (mut captioner, requests, answers) = Captioner::new();
        let settings = settings("/bin/echo", &["a brass lamp, dented"]);
        let scratch = std::env::temp_dir().join(format!("gom-run-{}", std::process::id()));
        tokio::spawn(run(requests, answers, settings, scratch.clone()));

        // A real file, because the runner now stages the picture under a name
        // a program will recognise before it runs anything — which is most of
        // what is being tested here.
        let bytes = b"not really a picture";
        let blob = scratch.join("blob");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(&blob, bytes).unwrap();

        assert!(captioner.send(Request {
            about: Dbref(5),
            image: blob,
            subject: Subject::Uploaded(BlobHash::of(bytes)),
            who: Dbref(1),
            name: "Lamp".to_string(),
            media_type: "image/png".to_string(),
        }));

        // The runner is a task; give it a moment rather than a fixed sleep.
        let mut back = Vec::new();
        for _ in 0..100 {
            back = captioner.drain();
            if !back.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(back.len(), 1, "nothing came back");
        assert_eq!(back[0].about, Dbref(5));
        assert_eq!(back[0].who, Dbref(1));
        assert_eq!(back[0].result.as_deref(), Ok("a brass lamp, dented"));
        let _ = std::fs::remove_dir_all(&scratch);
    }
}

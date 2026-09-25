//! A file checked for viruses before anybody else is offered it.
//!
//! Somebody drops a file on somebody else's face, and before the second person
//! hears a word about it a program the operator has configured reads it. That
//! program is ClamAV's `clamdscan` in every setup this was written for, but
//! nothing here knows so: it is handed a path, and its exit status is the
//! answer, which is the convention every command-line scanner worth using
//! follows — 0 clean, 1 found something, anything else could not tell.
//!
//! The same shape as [`crate::caption`], for the same reasons: work that takes
//! seconds, must not hold the world lock for any of them, and has to report
//! back into a world that has carried on. Requests go out on a bounded
//! channel, one runner serves them, answers come back on another and are
//! drained on the script tick.
//!
//! ## Failing closed
//!
//! The one rule this file exists to keep: **nothing is clean unless the
//! scanner said so, plainly.** A scanner that could not start, that ran out of
//! time, that ended with a status nobody documented, or that exited 0 while
//! printing a detection, has not said so — and every one of those becomes a
//! refusal. Being wrong in that direction costs somebody sending a file again;
//! being wrong in the other costs somebody their machine.

use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::db::blob::{BlobHash, Blobs};

/// How many may be waiting before the next is refused.
///
/// The number the captioner uses and for the same reason: somebody told "try
/// again in a minute" now is better served than somebody left watching a file
/// that is tenth in a queue.
pub const WAITING: usize = 8;

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    /// The program. Empty means files cannot be sent at all.
    pub command: String,
    /// Its arguments, with `{file}` standing in for the path.
    pub args: Vec<String>,
    pub timeout: Duration,
}

impl Settings {
    pub fn configured(&self) -> bool {
        !self.command.trim().is_empty()
    }
}

/// One file to check.
#[derive(Debug, Clone)]
pub struct Request {
    /// The transfer it belongs to.
    pub id: String,
    /// Where the bytes are kept, and under what name.
    pub store: Blobs,
    pub hash: BlobHash,
    /// Whether it is a picture, and so wants a copy made to be looked at.
    ///
    /// Made here rather than on the tick, because decoding a large picture is
    /// exactly the kind of work the world lock must not be held through, and
    /// made only once the scanner has passed it, because a decoder is the last
    /// thing that should be the first to read a file nobody has checked.
    pub picture: bool,
    pub limits: crate::media::Limits,
}

/// What the scanner decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    /// Found something, and what it was called.
    Infected(String),
    /// Could not say, and why. Treated exactly as `Infected` is by everything
    /// that reads it, except in what the sender is told.
    Failed(String),
}

/// What came of one request.
#[derive(Debug, Clone)]
pub struct Answer {
    pub id: String,
    pub verdict: Verdict,
    /// The re-encoded copy of a clean picture, and its type, if one was made.
    pub view: Option<(BlobHash, String)>,
}

/// Carries files out and verdicts back.
pub struct Scanner {
    outgoing: mpsc::Sender<Request>,
    incoming: mpsc::UnboundedReceiver<Answer>,
    configured: bool,
}

impl Scanner {
    /// Build one, and the channels a runner needs to serve it.
    pub fn new(
        settings: &Settings,
    ) -> (Scanner, mpsc::Receiver<Request>, mpsc::UnboundedSender<Answer>) {
        let (outgoing, requests) = mpsc::channel(WAITING);
        let (answers, incoming) = mpsc::unbounded_channel();
        (
            Scanner {
                outgoing,
                incoming,
                configured: settings.configured(),
            },
            requests,
            answers,
        )
    }

    /// Whether there is anything to check files with.
    pub fn configured(&self) -> bool {
        self.configured
    }

    /// Ask for one. Whether there was room to ask.
    ///
    /// Never waits, because the caller holds the world lock.
    pub fn send(&self, request: Request) -> bool {
        self.outgoing.try_send(request).is_ok()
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

/// Serve requests until the channel closes, one at a time.
///
/// One at a time because `clamd` is one daemon with one set of signatures in
/// memory, and a second file handed to it at once finishes neither sooner.
pub async fn run(
    mut requests: mpsc::Receiver<Request>,
    answers: mpsc::UnboundedSender<Answer>,
    settings: Settings,
) {
    while let Some(request) = requests.recv().await {
        let verdict = match std::fs::canonicalize(request.store.path_of(&request.hash)) {
            // Absolute, because the scanner may resolve a relative path against
            // a working directory that is not this server's — `clamd` does.
            Ok(path) => scan(&path, &settings).await,
            Err(e) => Verdict::Failed(format!("the file had gone before it was checked: {e}")),
        };
        match &verdict {
            Verdict::Clean => {}
            Verdict::Infected(what) => {
                tracing::warn!(id = %request.id, found = %what, "a file sent was refused");
            }
            Verdict::Failed(why) => {
                tracing::warn!(id = %request.id, why, "a file sent could not be checked");
            }
        }
        let view = if verdict == Verdict::Clean && request.picture {
            view_copy(&request)
        } else {
            None
        };
        let _ = answers.send(Answer {
            id: request.id,
            verdict,
            view,
        });
    }
}

/// A picture made again from its pixels, for looking at in the page.
///
/// What is shown is a file this server wrote, not the one that arrived: the
/// same bargain every uploaded picture makes, and the reason anything tucked
/// into a picture's metadata or appended after its last byte never reaches the
/// person looking at it. What they *download* is still exactly what was sent.
fn view_copy(request: &Request) -> Option<(BlobHash, String)> {
    let bytes = request.store.get(&request.hash).ok()??;
    let derived = crate::media::derive(&bytes, crate::media::Purpose::Background, &request.limits)
        .map_err(|e| tracing::debug!(id = %request.id, "no view copy: {e}"))
        .ok()?;
    let hash = request.store.put(&derived.full).ok()?;
    Some((hash, derived.content_type.to_string()))
}

/// Run the configured program against one file and read its verdict.
pub async fn scan(path: &Path, settings: &Settings) -> Verdict {
    if !settings.configured() {
        return Verdict::Failed("nothing is configured to check files".into());
    }
    let args: Vec<String> = settings.args.iter().map(|arg| fill(arg, path)).collect();

    // A list of words and never a command line, as with the captioner: the
    // path is this server's own, but a program spelled out once as a list
    // cannot be talked into being a different one by anything inside it.
    let mut command = tokio::process::Command::new(&settings.command);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return Verdict::Failed(format!("{} would not start: {e}", settings.command)),
    };
    match tokio::time::timeout(settings.timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => verdict(
            output.status.code(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        ),
        Ok(Err(e)) => Verdict::Failed(format!("{} could not be read: {e}", settings.command)),
        // Dropping the wait kills the child, through `kill_on_drop`.
        Err(_) => Verdict::Failed(format!(
            "checking took longer than {} seconds",
            settings.timeout.as_secs()
        )),
    }
}

/// What an exit status and a report add up to.
///
/// Apart from running anything so it can be tested on its own, because it is
/// the whole of the decision and it has to be right in every corner.
///
/// Clean needs both halves to agree: status 0 *and* no line reporting a
/// detection. `clamdscan` never disagrees with itself, but the command is the
/// operator's and may be a wrapper, and a wrapper that swallowed the status
/// would otherwise pass everything.
pub fn verdict(code: Option<i32>, stdout: &str, stderr: &str) -> Verdict {
    let found = stdout
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_suffix(" FOUND"))
        // `path: Signature FOUND` — the signature is what follows the last
        // colon, since a path may contain colons of its own.
        .map(|rest| rest.rsplit(": ").next().unwrap_or(rest).trim().to_string());
    match (code, found) {
        (_, Some(what)) if code == Some(0) || code == Some(1) => Verdict::Infected(what),
        (Some(0), None) => Verdict::Clean,
        (Some(1), None) => Verdict::Infected("something unnamed".into()),
        (code, _) => {
            let said = stderr.lines().next_back().unwrap_or("").trim();
            let ended = match code {
                Some(code) => format!("the checker ended with {code}"),
                None => "the checker was stopped".to_string(),
            };
            Verdict::Failed(if said.is_empty() {
                ended
            } else {
                format!("{ended}: {said}")
            })
        }
    }
}

/// One argument with the path filled in.
fn fill(arg: &str, path: &Path) -> String {
    arg.replace("{file}", &path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_found_and_a_zero_is_clean() {
        assert_eq!(verdict(Some(0), "/tmp/x: OK\n", ""), Verdict::Clean);
        assert_eq!(verdict(Some(0), "", ""), Verdict::Clean);
    }

    #[test]
    fn a_detection_names_what_was_found() {
        let said = "/data/transfers/ab/abcd: Win.Test.EICAR_HDB-1 FOUND\n";
        assert_eq!(
            verdict(Some(1), said, ""),
            Verdict::Infected("Win.Test.EICAR_HDB-1".into())
        );
    }

    #[test]
    fn a_path_with_colons_in_it_does_not_confuse_the_name() {
        let said = "/odd: dir/file: Eicar-Signature FOUND";
        assert_eq!(
            verdict(Some(1), said, ""),
            Verdict::Infected("Eicar-Signature".into())
        );
    }

    #[test]
    fn a_zero_that_reports_a_detection_is_not_believed() {
        // A wrapper that lost the status on the way out.
        assert!(matches!(
            verdict(Some(0), "/x: Gom.Test FOUND", ""),
            Verdict::Infected(_)
        ));
    }

    #[test]
    fn a_file_too_large_to_read_is_refused() {
        // What `AlertExceedsMax` makes of a file past clamd's limits. Without
        // that setting clamd skips the file and says OK, which is why the
        // README insists on it.
        assert!(matches!(
            verdict(Some(1), "/x: Heuristics.Limits.Exceeded.MaxFileSize FOUND", ""),
            Verdict::Infected(_)
        ));
    }

    #[test]
    fn a_one_with_no_name_is_still_a_detection() {
        assert!(matches!(verdict(Some(1), "", ""), Verdict::Infected(_)));
    }

    #[test]
    fn an_error_is_never_clean() {
        match verdict(Some(2), "", "ERROR: Could not connect to clamd\n") {
            Verdict::Failed(why) => assert!(why.contains("clamd"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(verdict(None, "", ""), Verdict::Failed(_)));
        assert!(matches!(verdict(Some(40), "/x: OK", ""), Verdict::Failed(_)));
        // A detection alongside a status nobody documented is still a failure
        // to say anything, not a clean bill.
        assert!(matches!(verdict(Some(2), "/x: Thing FOUND", ""), Verdict::Failed(_)));
    }

    #[test]
    fn the_path_is_filled_in_and_nothing_else_is_touched() {
        let path = Path::new("/a b/$(rm -rf)/c;d");
        assert_eq!(fill("{file}", path), "/a b/$(rm -rf)/c;d");
        assert_eq!(fill("--fdpass", path), "--fdpass");
    }

    #[tokio::test]
    async fn nothing_configured_fails() {
        let settings = Settings::default();
        assert!(matches!(
            scan(Path::new("/etc/hostname"), &settings).await,
            Verdict::Failed(_)
        ));
    }

    #[tokio::test]
    async fn a_program_that_will_not_start_fails() {
        let settings = Settings {
            command: "/nonexistent/scanner".into(),
            args: vec!["{file}".into()],
            timeout: Duration::from_secs(5),
        };
        assert!(matches!(
            scan(Path::new("/etc/hostname"), &settings).await,
            Verdict::Failed(_)
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_scanner_that_takes_too_long_fails() {
        let settings = Settings {
            command: "sleep".into(),
            args: vec!["5".into()],
            timeout: Duration::from_millis(200),
        };
        let started = std::time::Instant::now();
        assert!(matches!(
            scan(Path::new("/etc/hostname"), &settings).await,
            Verdict::Failed(_)
        ));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_program_is_asked() {
        let clean = Settings {
            command: "true".into(),
            args: vec!["{file}".into()],
            timeout: Duration::from_secs(5),
        };
        assert_eq!(scan(Path::new("/etc/hostname"), &clean).await, Verdict::Clean);
        let dirty = Settings {
            command: "false".into(),
            ..clean
        };
        assert!(matches!(
            scan(Path::new("/etc/hostname"), &dirty).await,
            Verdict::Infected(_)
        ));
    }
}

//! A copy of a YouTube video, for a media player.
//!
//! Some videos will not play anywhere but on YouTube's own site: the owner of
//! the music has said so, and the embedded player refuses. This gets a copy
//! instead — the sound, or the video with its sound — with a program the
//! operator has installed, `yt-dlp`, and hands it back to be kept like any file
//! somebody uploaded. From there it plays from this server like any other
//! track: waiting for approval, within the same limits, and the same for
//! everybody in the room.
//!
//! The same shape as [`crate::caption`]: requests go out through a channel,
//! one runner serves them, answers come back through another channel and are
//! taken in under the world lock on the script tick. One at a time, because a
//! download is a minute of somebody's bandwidth and two at once finish neither
//! sooner.
//!
//! ## What reaches the program
//!
//! The address is rebuilt from the video id rather than passed on as somebody
//! typed it, and follows `--`. Nothing anybody wrote can become a flag, a
//! playlist or another site — the most it can be is a different eleven
//! characters of id.
//!
//! ## Stopping it
//!
//! yt-dlp starts ffmpeg to put a picture and its sound together, and killing
//! yt-dlp leaves ffmpeg running. So it is started as the first process of a
//! group of its own, and the whole group is killed when a download is given
//! up — run out of time, or abandoned because the world is being replaced.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::db::object::Dbref;

/// How many may be waiting before the next is refused.
pub const WAITING: usize = 4;

/// What a copy keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// The sound alone, as AAC in an M4A — which every browser plays.
    Audio,
    /// The picture and its sound, as H.264 and AAC in an MP4.
    Video,
}

impl Keep {
    pub fn parse(word: &str) -> Option<Keep> {
        match word.trim().to_ascii_lowercase().as_str() {
            "audio" => Some(Keep::Audio),
            "video" => Some(Keep::Video),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Keep::Audio => "audio",
            Keep::Video => "video",
        }
    }

    /// What the stored file is. Decided by what was asked for rather than
    /// sniffed: a sound fresh from YouTube is an MP4 whose brand says nothing
    /// useful until ffmpeg has tidied it, and this side knows what it asked.
    pub fn content_type(self) -> &'static str {
        match self {
            Keep::Audio => "audio/mp4",
            Keep::Video => "video/mp4",
        }
    }
}

/// What the runner needs to know.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// yt-dlp. Empty means nobody has said how to download.
    pub command: String,
    pub max_height: u32,
    pub max_seconds: u64,
    pub timeout: Duration,
    pub extra_args: Vec<String>,
    /// The same limits an upload is held to.
    pub max_audio_bytes: usize,
    pub max_video_bytes: usize,
}

impl Settings {
    pub fn configured(&self) -> bool {
        !self.command.trim().is_empty()
    }

    fn limit(&self, keep: Keep) -> usize {
        match keep {
            Keep::Audio => self.max_audio_bytes,
            Keep::Video => self.max_video_bytes,
        }
    }
}

/// One video to get a copy of.
#[derive(Debug, Clone)]
pub struct Request {
    /// Who asked, to be told how it went.
    pub who: Dbref,
    /// The media player the copy goes into.
    pub player: Dbref,
    /// The YouTube id — the only part of the address that travels.
    pub video: String,
    pub keep: Keep,
}

/// The copy itself.
#[derive(Debug)]
pub struct Copy {
    /// What YouTube calls it, made fit to show.
    pub title: String,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// What came of it.
#[derive(Debug)]
pub struct Answer {
    pub who: Dbref,
    pub player: Dbref,
    pub video: String,
    pub keep: Keep,
    pub result: Result<Copy, String>,
}

/// Carries requests out and copies back.
pub struct Downloader {
    outgoing: mpsc::Sender<Request>,
    incoming: mpsc::UnboundedReceiver<Answer>,
    configured: bool,
}

impl Downloader {
    /// Build one, and the channels a runner needs to serve it.
    pub fn new(settings: &Settings) -> (Downloader, mpsc::Receiver<Request>, mpsc::UnboundedSender<Answer>) {
        let (outgoing, requests) = mpsc::channel(WAITING);
        let (answers, incoming) = mpsc::unbounded_channel();
        let downloader = Downloader {
            outgoing,
            incoming,
            configured: settings.configured(),
        };
        (downloader, requests, answers)
    }

    /// Whether the operator has named a program, which is whether the page
    /// offers a copy at all.
    pub fn configured(&self) -> bool {
        self.configured
    }

    /// Ask for one. Whether there was room to ask. Never waits: the caller is
    /// holding the world lock.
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
pub async fn run(
    mut requests: mpsc::Receiver<Request>,
    answers: mpsc::UnboundedSender<Answer>,
    settings: Settings,
    scratch: PathBuf,
) {
    let mut count = 0u64;
    while let Some(request) = requests.recv().await {
        count += 1;
        let dir = scratch.join(format!("download-{}-{count}", std::process::id()));
        let result = download(&request, &settings, &dir).await;
        if let Err(reason) = &result {
            tracing::warn!(video = %request.video, reason, "no copy");
        }
        let _ = answers.send(Answer {
            who: request.who,
            player: request.player,
            video: request.video,
            keep: request.keep,
            result,
        });
    }
}

/// Say in the log what will be doing the downloading, once, at start.
///
/// yt-dlp goes out of date as YouTube changes, and "which version is it?" is
/// the first question when copies stop arriving. ffmpeg is what puts a video's
/// picture and sound together; without it a video copy is the small ready-made
/// kind, which is worth knowing before somebody asks why it looks like 2009.
pub async fn report(settings: Settings, keep: Keep) {
    match version_of(&settings.command, "--version").await {
        Some(version) => tracing::info!(
            command = %settings.command,
            %version,
            keep = keep.name(),
            "copies from YouTube are on"
        ),
        None => tracing::warn!(
            command = %settings.command,
            "copies from YouTube are on, but the program would not say what version it is"
        ),
    }
    match version_of("ffmpeg", "-version").await {
        Some(version) => tracing::info!(%version, "ffmpeg is here to put copies together"),
        None if keep == Keep::Video => tracing::warn!(
            "no ffmpeg: video copies will be the small ready-made kind, about 360 lines tall"
        ),
        None => tracing::info!("no ffmpeg, which copies of sound do not need"),
    }
}

/// The first line a program prints when asked its version, if it will say.
async fn version_of(program: &str, flag: &str) -> Option<String> {
    let mut command = tokio::process::Command::new(program);
    command
        .arg(flag)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// The only address yt-dlp is ever given: rebuilt from the id.
pub fn address(video: &str) -> String {
    format!("https://www.youtube.com/watch?v={video}")
}

/// Whether this could be a YouTube id: what [`crate::net::music`] accepts.
fn plausible_id(video: &str) -> bool {
    (6..=20).contains(&video.chars().count())
        && video.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Every argument yt-dlp is given, in order.
pub fn arguments(video: &str, keep: Keep, settings: &Settings, dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        // Nothing from a config file somebody left in the home directory: the
        // output has to be exactly the one file this expects to find.
        "--ignore-config",
        // A link with `&list=` on the end is still one video.
        "--no-playlist",
        "--no-progress",
        "--no-warnings",
        "--restrict-filenames",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push("--max-filesize".into());
    args.push(settings.limit(keep).to_string());
    args.push("--match-filter".into());
    args.push(format!("duration <= {}", settings.max_seconds));
    // Two lines on stdout: what it is called, before anything is fetched, and
    // where the finished file is, once it is finished.
    args.push("--no-simulate".into());
    args.push("--print".into());
    args.push("%(title)s".into());
    args.push("--print".into());
    args.push("after_move:filepath".into());
    args.push("-o".into());
    args.push(dir.join("copy.%(ext)s").to_string_lossy().into_owned());
    match keep {
        // AAC rather than YouTube's Opus: an M4A plays everywhere, Safari
        // included, and needs no converting.
        Keep::Audio => {
            args.push("-f".into());
            args.push("ba[ext=m4a]/ba[acodec^=mp4a]".into());
        }
        // H.264 and AAC in an MP4, no taller than asked. Without ffmpeg only
        // the ready-made files with both in already are left, which is the
        // second half of the choice.
        Keep::Video => {
            let height = settings.max_height;
            args.push("-f".into());
            args.push(format!(
                "bv*[vcodec^=avc1][height<={height}]+ba[ext=m4a]/b[ext=mp4][height<={height}]"
            ));
            args.push("--merge-output-format".into());
            args.push("mp4".into());
        }
    }
    args.extend(settings.extra_args.iter().cloned());
    args.push("--".into());
    args.push(address(video));
    args
}

/// Get one copy.
pub async fn download(request: &Request, settings: &Settings, dir: &Path) -> Result<Copy, String> {
    if !settings.configured() {
        return Err("Nobody has told this server how to download from YouTube.".into());
    }
    if !plausible_id(&request.video) {
        return Err(format!("{:?} is not a YouTube video.", request.video));
    }
    let workspace = Workspace::new(dir)?;
    let args = arguments(&request.video, request.keep, settings, workspace.path());

    let mut command = tokio::process::Command::new(&settings.command);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // The first of a group of its own, so the ffmpeg it starts can be stopped
    // with it. See the module comment.
    #[cfg(unix)]
    command.process_group(0);

    let child = command
        .spawn()
        .map_err(|e| format!("{} would not start: {e}", settings.command))?;
    let group = Group::of(child.id());

    let finished = tokio::time::timeout(settings.timeout, child.wait_with_output()).await;
    let output = match finished {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(format!("{} could not be read: {e}", settings.command)),
        // `group` goes as this returns, and takes ffmpeg with it.
        Err(_) => {
            return Err(format!(
                "That took longer than {} seconds.",
                settings.timeout.as_secs()
            ));
        }
    };
    // Finished, so there is nothing left to stop — and a number that is no
    // longer this download's must not be signalled.
    group.finished();

    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
        let said = said.strip_prefix("ERROR:").unwrap_or(said).trim();
        return Err(if said.is_empty() {
            format!("{} could not get a copy.", settings.command)
        } else {
            format!("YouTube would not give a copy: {said}")
        });
    }

    let printed = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = printed.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let limit = settings.limit(request.keep);
    // Skipped rather than failed: yt-dlp reports a video that is too long or
    // too large by printing a line and fetching nothing.
    let nothing = || {
        format!(
            "Nothing came of it: it may be longer than {} minutes, or larger than {} MB.",
            settings.max_seconds / 60,
            limit / (1024 * 1024)
        )
    };
    let (Some(title), Some(path)) = (lines.first(), lines.last()) else {
        return Err(nothing());
    };
    if lines.len() < 2 {
        return Err(nothing());
    }
    let path = PathBuf::from(path);
    // Only ever a file in the folder it was told to write into.
    let inside = std::fs::canonicalize(&path)
        .ok()
        .zip(std::fs::canonicalize(workspace.path()).ok())
        .is_some_and(|(file, folder)| file.starts_with(folder));
    if !inside {
        return Err(nothing());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("The copy could not be read: {e}"))?;
    if bytes.len() > limit {
        return Err(nothing());
    }
    // An MP4 starts with a box called `ftyp`, four bytes in. Anything else is
    // not what was asked for, whatever its name says.
    if bytes.get(4..8) != Some(b"ftyp".as_slice()) {
        return Err("What came back was not an MP4 file.".into());
    }
    Ok(Copy {
        title: title_of(title),
        content_type: request.keep.content_type(),
        bytes,
    })
}

/// A title made fit to show: one line, no control characters, not too long.
fn title_of(said: &str) -> String {
    let cleaned: String = said.chars().filter(|c| !c.is_control()).take(100).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "a video".to_string()
    } else {
        cleaned.to_string()
    }
}

/// The folder a download works in, gone again when the job ends however it
/// ends.
struct Workspace {
    path: PathBuf,
}

impl Workspace {
    fn new(path: &Path) -> Result<Workspace, String> {
        let _ = std::fs::remove_dir_all(path);
        std::fs::create_dir_all(path)
            .map_err(|e| format!("There is nowhere to put a copy: {e}"))?;
        // Absolute, because yt-dlp is told to write here and prints back
        // where it wrote, and the two are compared.
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(Workspace { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The process group a download runs in, killed unless it has finished.
struct Group {
    leader: Option<u32>,
}

impl Group {
    fn of(leader: Option<u32>) -> Group {
        Group { leader }
    }

    fn finished(mut self) {
        self.leader = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(leader) = self.leader.take() {
            kill_group(leader);
        }
    }
}

/// SIGKILL to every process in a group.
///
/// Spelled out rather than pulled in with a crate, as the supervisor does for
/// the one signal it sends: a negative number to `kill` names a group.
#[cfg(unix)]
fn kill_group(leader: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    let Ok(group) = i32::try_from(leader) else { return };
    if group <= 1 {
        return;
    }
    unsafe {
        kill(-group, SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(command: &str) -> Settings {
        Settings {
            command: command.to_string(),
            max_height: 720,
            max_seconds: 1200,
            timeout: Duration::from_secs(10),
            extra_args: Vec::new(),
            max_audio_bytes: 12 * 1024 * 1024,
            max_video_bytes: 64 * 1024 * 1024,
        }
    }

    fn request(keep: Keep) -> Request {
        Request {
            who: Dbref::new(5),
            player: Dbref::new(9),
            video: "GWOIDN-akrY".to_string(),
            keep,
        }
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gom-download-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A stand-in for yt-dlp: prints a title and writes a tiny MP4 where it
    /// was told to, or does whatever `body` says instead.
    #[cfg(unix)]
    fn fake(dir: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("yt-dlp");
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script.to_string_lossy().into_owned()
    }

    /// The happy path: find `-o`, write an `ftyp` box there as `.m4a`, print.
    #[cfg(unix)]
    const WRITES_A_COPY: &str = r#"
out=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"
done
file="${out%.%(ext)s}.m4a"
printf '\000\000\000\030ftypM4A \000\000\000\000M4A isom' > "$file"
echo "Volbeat - Lola Montez"
echo "$file"
"#;

    #[test]
    fn the_address_is_rebuilt_from_the_id_and_comes_last_after_a_stop() {
        let dir = Path::new("/tmp/somewhere");
        let args = arguments("GWOIDN-akrY", Keep::Audio, &settings("yt-dlp"), dir);
        let n = args.len();
        assert_eq!(args[n - 2], "--", "{args:?}");
        assert_eq!(args[n - 1], "https://www.youtube.com/watch?v=GWOIDN-akrY");
        assert!(args.contains(&"--no-playlist".to_string()));
        assert!(args.contains(&"--ignore-config".to_string()));
        // The limit an upload has, and the length the operator chose.
        let at = args.iter().position(|a| a == "--max-filesize").unwrap();
        assert_eq!(args[at + 1], (12 * 1024 * 1024).to_string());
        assert!(args.contains(&"duration <= 1200".to_string()));
    }

    #[test]
    fn audio_asks_for_aac_and_video_for_h264_no_taller_than_asked() {
        let dir = Path::new("/tmp/x");
        let mut s = settings("yt-dlp");
        let audio = arguments("abcdefghijk", Keep::Audio, &s, dir);
        assert!(audio.contains(&"ba[ext=m4a]/ba[acodec^=mp4a]".to_string()), "{audio:?}");
        assert!(!audio.contains(&"--merge-output-format".to_string()));

        s.max_height = 480;
        let video = arguments("abcdefghijk", Keep::Video, &s, dir);
        assert!(
            video.iter().any(|a| a.contains("vcodec^=avc1") && a.contains("height<=480")),
            "{video:?}"
        );
        let at = video.iter().position(|a| a == "--merge-output-format").unwrap();
        assert_eq!(video[at + 1], "mp4");
        let at = video.iter().position(|a| a == "--max-filesize").unwrap();
        assert_eq!(video[at + 1], (64 * 1024 * 1024).to_string());
    }

    #[test]
    fn what_the_operator_adds_goes_before_the_address() {
        let mut s = settings("yt-dlp");
        s.extra_args = vec!["--cookies".into(), "/srv/cookies.txt".into()];
        let args = arguments("abcdefghijk", Keep::Audio, &s, Path::new("/tmp/x"));
        let cookies = args.iter().position(|a| a == "--cookies").unwrap();
        let stop = args.iter().position(|a| a == "--").unwrap();
        assert!(cookies < stop);
    }

    #[test]
    fn nothing_configured_says_so() {
        let dir = scratch("off");
        let said = futures_lite(download(&request(Keep::Audio), &Settings::default(), &dir.join("w")));
        assert_eq!(
            said.unwrap_err(),
            "Nobody has told this server how to download from YouTube."
        );
    }

    #[test]
    fn a_program_that_is_not_there_says_so() {
        let dir = scratch("missing");
        let said = futures_lite(download(
            &request(Keep::Audio),
            &settings("/nonexistent/yt-dlp"),
            &dir.join("w"),
        ));
        assert!(said.unwrap_err().contains("would not start"));
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_comes_back_with_its_title_and_the_folder_is_gone() {
        let dir = scratch("copy");
        let program = fake(&dir, WRITES_A_COPY);
        let work = dir.join("work");
        let copy = futures_lite(download(&request(Keep::Audio), &settings(&program), &work)).unwrap();
        assert_eq!(copy.title, "Volbeat - Lola Montez");
        assert_eq!(copy.content_type, "audio/mp4");
        assert_eq!(&copy.bytes[4..8], b"ftyp");
        assert!(!work.exists(), "the working folder was left behind");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_video_too_long_or_too_large_fetches_nothing_and_says_why() {
        // What yt-dlp does with a filter it fails: says so, fetches nothing,
        // and finishes happily.
        let dir = scratch("skipped");
        let program = fake(&dir, "echo \"Some Long Concert\"");
        let said = futures_lite(download(&request(Keep::Video), &settings(&program), &dir.join("w")));
        assert!(said.unwrap_err().starts_with("Nothing came of it"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_refusal_from_youtube_is_passed_on() {
        let dir = scratch("refused");
        let program = fake(
            &dir,
            "echo \"ERROR: [youtube] GWOIDN-akrY: Sign in to confirm you are not a bot\" >&2\nexit 1",
        );
        let said = futures_lite(download(&request(Keep::Audio), &settings(&program), &dir.join("w")));
        let said = said.unwrap_err();
        assert!(said.contains("Sign in to confirm"), "{said}");
        assert!(!said.contains("ERROR:"), "{said}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn something_that_is_not_an_mp4_is_refused() {
        let dir = scratch("notmp4");
        let program = fake(
            &dir,
            r#"out=""; prev=""; for a in "$@"; do if [ "$prev" = "-o" ]; then out="$a"; fi; prev="$a"; done
file="${out%.%(ext)s}.m4a"; echo "<html>nope</html>" > "$file"; echo "A Page"; echo "$file""#,
        );
        let said = futures_lite(download(&request(Keep::Audio), &settings(&program), &dir.join("w")));
        assert_eq!(said.unwrap_err(), "What came back was not an MP4 file.");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn running_out_of_time_stops_it_and_everything_it_started() {
        // ffmpeg, in the real thing. A `sleep` started in the background
        // stands in for it; it writes its pid where the test can find it.
        let dir = scratch("timeout");
        let marker = dir.join("child.pid");
        let program = fake(
            &dir,
            &format!("sleep 30 &\necho $! > {}\nwait", marker.display()),
        );
        let mut s = settings(&program);
        s.timeout = Duration::from_millis(400);
        let started = std::time::Instant::now();
        let said = futures_lite(download(&request(Keep::Audio), &s, &dir.join("w")));
        assert!(said.unwrap_err().contains("longer than"));
        assert!(started.elapsed() < Duration::from_secs(5));
        let child: i32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
        // Signal 0 asks only whether the process is there.
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let mut gone = false;
        for _ in 0..50 {
            if unsafe { kill(child, 0) } != 0 {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gone, "the program it started outlived it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_title_is_one_clean_line() {
        assert_eq!(title_of("AC/DC - Thunderstruck"), "AC/DC - Thunderstruck");
        assert_eq!(title_of("Mr. Brightside"), "Mr. Brightside");
        assert_eq!(title_of("bell\u{7}ring"), "bellring");
        assert_eq!(title_of("   "), "a video");
        assert_eq!(title_of(&"x".repeat(300)).chars().count(), 100);
    }

    #[test]
    fn keep_reads_its_two_words() {
        assert_eq!(Keep::parse("Audio"), Some(Keep::Audio));
        assert_eq!(Keep::parse(" video "), Some(Keep::Video));
        assert_eq!(Keep::parse("pictures"), None);
    }

    /// Run a future to its end on a runtime of its own.
    fn futures_lite<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }
}

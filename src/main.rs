//! GOM — a Graphical OS MUD server.
//!
//! A TinyMUSH-style text world that simultaneously serves a desktop-metaphor
//! GUI to web browsers, with telnet, TLS-telnet, HTTP and HTTPS all multiplexed
//! onto a single port.

mod caption;
mod cmd;
mod colour;
mod web_assets;
mod freedoom;
mod download;
mod config;
mod db;
mod exe;
mod history;
mod lang;
mod mail;
mod media;
mod ipc;
mod keys;
mod net;
mod perm;
mod scan;
mod session;
mod settings;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};

use std::sync::{Arc, Mutex};

use crate::config::Config;
use crate::db::bootstrap;
use crate::db::world::World;
use crate::db::journal::Journal;
use crate::db::{restore, snapshot};
use crate::perm::profile;
use crate::net::Hub;

pub const DEFAULT_CONFIG: &str = "gom.toml";

const USAGE: &str = "\
gom — Graphical OS MUD server

USAGE:
    gom [OPTIONS]
    gom restore --to <TIMESTAMP> [--out <DIR>]
    gom standby --from <JOURNAL DIR> [--out <DIR>] [--every <SECONDS>]
    gom show <DBREF> [<ATTRIBUTE>] --user <NAME> [--server <URL>]
    gom program <DBREF> --file <PATH> --user <NAME> [--server <URL>] [--expect <NAME>]
    gom set <DBREF> <ATTRIBUTE> --file <PATH>|--value <TEXT> --user <NAME>

OPTIONS:
    -c, --config <PATH>    Configuration file [default: gom.toml]
        --check            Load and validate configuration, then exit
    -h, --help             Print this help
    -V, --version          Print version

RESTORE:
    Reconstructs the world as it stood at a moment and reports what it found.
    Nothing is written unless --out is given, and --out never touches the
    live database — it writes a snapshot into a directory of its own, which
    you then point a server at.

        --to <TIMESTAMP>   RFC 3339, e.g. 2026-08-30T03:55:00Z
        --out <DIR>        Write the reconstructed world here

STANDBY:
    Keeps a copy of another server's world current by reading its change
    files. Every file is checked before it is applied, and anything missing
    or damaged stops the standby rather than being skipped: a copy that
    quietly diverged would be worse than none, because it would look ready.

        --from <DIR>       The primary's journal directory
        --out <DIR>        Where to keep the copy [default: standby]
        --every <SECONDS>  How often to look for new changes [default: 30]

SHOW and PROGRAM:
    Maintenance on a server that is running, over its own port, as a
    character that would be allowed to do it by hand. The password is read
    from GOM_PASSWORD rather than taken on the command line, where it would
    be visible to anybody who can list processes.

    `show` says who an object is and what it carries, and changes nothing;
    given an attribute it prints that attribute's value and nothing else, so
    it can be piped to a file, edited, and put back. `program` replaces a
    script and `set` any other attribute, both printing who the object is
    before asking to go ahead — a dbref is four characters and the difference
    between the right object and somebody else's is one of them.

    `set` applies the same rules as `@set`: a number outside its range or a
    setting that does not belong on this kind of thing is refused, and the
    server's own `_` attributes are not reachable at all. An empty value puts
    a registered attribute back to its default.

        <DBREF>            The object, as #18 or 18
        <ATTRIBUTE>        DESC, VIEW, ICON_SIZE — anything `@set` takes
        --file <PATH>      What to upload; - reads standard input
        --value <TEXT>     A short value, instead of --file
        --user <NAME>      Who to connect as
        --server <URL>     Where it is [default: http://127.0.0.1:4201]
        --expect <NAME>    Refuse unless the object is called this
        --yes              Do not ask; for scripts, and needs --expect
";

/// Parsed command line.
struct Args {
    config: PathBuf,
    check_only: bool,
}

/// `gom restore`, which reconstructs the world at a past moment.
struct RestoreArgs {
    config: PathBuf,
    /// The moment to reconstruct.
    to: String,
    /// Where to write the result. Without it, nothing is written.
    out: Option<PathBuf>,
}

/// Which of the three maintenance things is being asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Remote {
    Show,
    Program,
    Set,
}

/// `gom show`, `gom program` and `gom set`, which work on a running server.
struct RemoteArgs {
    /// What to do: look, replace a script, or set an attribute.
    what: Remote,
    /// The object to look at or write to.
    dbref: i64,
    /// The attribute to read or write. Required by `set`.
    attr: Option<String>,
    /// Where the new value comes from. `None` for `show`, which only looks.
    file: Option<PathBuf>,
    /// The new value given directly, instead of a file.
    value: Option<String>,
    user: String,
    server: String,
    /// Refuse unless the object is called this.
    expect: Option<String>,
    /// Go ahead without asking. Only with `--expect`, which is then the check.
    yes: bool,
}

/// `gom standby`, which keeps a copy of another world current.
struct StandbyArgs {
    /// The primary's journal directory.
    from: PathBuf,
    /// Where the copy is kept.
    out: PathBuf,
    every: u64,
}

enum Parsed {
    Run(Args),
    /// The half that holds the world, talking to a gate over a socket.
    ///
    /// Not something an operator types. The gate starts it, and starts another
    /// when `@reload` replaces this one — which is the whole reason the two
    /// halves are separate processes: a thread cannot be replaced with new
    /// machine code, and a process can.
    World(WorldArgs),
    Restore(RestoreArgs),
    Standby(StandbyArgs),
    Remote(RemoteArgs),
    /// Print this text and exit successfully.
    Exit(String),
}

/// `#18` or `18`, and nothing else — so a mistyped option is still reported as
/// one rather than being swallowed as an object number.
fn parse_dbref(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.starts_with('-') {
        return None;
    }
    text.strip_prefix('#').unwrap_or(text).parse().ok()
}

/// Where the world half finds its gate.
#[derive(Debug, Clone, PartialEq)]
struct WorldArgs {
    config: PathBuf,
    gate: PathBuf,
}

fn parse_args(argv: impl IntoIterator<Item = String>) -> Result<Parsed> {
    let mut config = PathBuf::from(DEFAULT_CONFIG);
    let mut check_only = false;
    let mut world = false;
    let mut gate: Option<PathBuf> = None;
    let mut restoring = false;
    let mut following = false;
    let mut to: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut from: Option<PathBuf> = None;
    let mut every: Option<u64> = None;
    let mut remote: Option<Remote> = None;
    let mut attr: Option<String> = None;
    let mut value: Option<String> = None;
    let mut file: Option<PathBuf> = None;
    let mut user: Option<String> = None;
    let mut server: Option<String> = None;
    let mut expect: Option<String> = None;
    let mut yes = false;
    let mut dbref: Option<i64> = None;
    let mut it = argv.into_iter();

    while let Some(arg) = it.next() {
        match arg.as_str() {
            // Accepted wherever it appears, so `gom -c world.toml restore` and
            // `gom restore -c world.toml` both work. It cannot be mistaken for
            // an option's value, because values are consumed as they are seen.
            "restore" => restoring = true,
            "standby" | "follow" => following = true,
            "world" => world = true,
            "show" => remote = Some(Remote::Show),
            "program" => remote = Some(Remote::Program),
            "set" => remote = Some(Remote::Set),
            "--value" => {
                value = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--value requires the text to set"))?,
                );
            }
            "--file" => {
                file = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--file requires a path"))?
                        .into(),
                );
            }
            "--user" => {
                user = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--user requires a name"))?,
                );
            }
            "--server" => {
                server = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--server requires a URL"))?,
                );
            }
            "--expect" => {
                expect = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--expect requires a name"))?,
                );
            }
            "--yes" => yes = true,
            // A bare `#18` or `18`, once a maintenance word has been seen.
            other if remote.is_some() && dbref.is_none() && parse_dbref(other).is_some() => {
                dbref = parse_dbref(other);
            }
            // And a bare word after it is the attribute. Only after the
            // object, so a mistyped option before one is still reported as a
            // mistyped option rather than taken for a name.
            other
                if remote.is_some()
                    && dbref.is_some()
                    && attr.is_none()
                    && !other.starts_with('-') =>
            {
                attr = Some(other.to_string());
            }
            "--gate" => {
                gate = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--gate requires a socket path"))?
                        .into(),
                );
            }
            "-h" | "--help" => return Ok(Parsed::Exit(USAGE.to_string())),
            "-V" | "--version" => {
                return Ok(Parsed::Exit(format!("gom {}", env!("CARGO_PKG_VERSION"))));
            }
            "--check" => check_only = true,
            "-c" | "--config" => {
                config = it
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("{arg} requires a path"))?
                    .into();
            }
            "--to" => {
                to = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--to requires a timestamp"))?,
                );
            }
            "--out" => {
                out = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--out requires a directory"))?
                        .into(),
                );
            }
            "--from" => {
                from = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--from requires a directory"))?
                        .into(),
                );
            }
            "--every" => {
                every = Some(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--every requires a number of seconds"))?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--every takes a number of seconds"))?,
                );
            }
            other => anyhow::bail!("unrecognized argument: {other}\n\n{USAGE}"),
        }
    }

    if let Some(what) = remote {
        let word = match what {
            Remote::Show => "show",
            Remote::Program => "program",
            Remote::Set => "set",
        };
        let dbref = dbref.ok_or_else(|| {
            anyhow::anyhow!("`gom {word}` needs an object, as #18 or 18\n\n{USAGE}")
        })?;
        let user = user.ok_or_else(|| {
            anyhow::anyhow!("`gom {word}` needs --user <NAME>\n\n{USAGE}")
        })?;
        match what {
            Remote::Show => {
                if file.is_some() || value.is_some() {
                    anyhow::bail!(
                        "`gom show` only looks; --file and --value belong to `program` and `set`"
                    );
                }
            }
            Remote::Program => {
                if attr.is_some() {
                    anyhow::bail!("`gom program` writes the script; for anything else use `gom set`");
                }
                if value.is_some() {
                    anyhow::bail!("`gom program` takes --file; a script is not a one-liner");
                }
                if file.is_none() {
                    anyhow::bail!("`gom program` needs --file <PATH>\n\n{USAGE}");
                }
            }
            Remote::Set => {
                if attr.is_none() {
                    anyhow::bail!("`gom set` needs an attribute, as `gom set 18 DESC …`\n\n{USAGE}");
                }
                // One or the other, never both: two sources for one value is
                // an instruction with two answers, and guessing which was
                // meant is how the wrong one gets written.
                if file.is_some() && value.is_some() {
                    anyhow::bail!("--file and --value are two ways to say the same thing; use one");
                }
                if file.is_none() && value.is_none() {
                    anyhow::bail!("`gom set` needs --file <PATH> or --value <TEXT>\n\n{USAGE}");
                }
            }
        }
        // Without a name to check against there is nothing for `--yes` to be
        // sure of, and being sure is the whole point of it.
        if yes && expect.is_none() {
            anyhow::bail!("--yes needs --expect <NAME>, or there is nothing it is agreeing to");
        }
        return Ok(Parsed::Remote(RemoteArgs {
            what,
            dbref,
            attr,
            file,
            value,
            user,
            server: server.unwrap_or_else(|| "http://127.0.0.1:4201".to_string()),
            expect,
            yes,
        }));
    }

    if world {
        let gate = gate.ok_or_else(|| {
            anyhow::anyhow!("`gom world` is started by the gate and needs --gate <SOCKET>")
        })?;
        return Ok(Parsed::World(WorldArgs { config, gate }));
    }
    anyhow::ensure!(
        gate.is_none(),
        "--gate belongs to `gom world`, which the gate starts for you\n\n{USAGE}"
    );

    if restoring && following {
        anyhow::bail!("restore and standby are different things; ask for one of them");
    }
    if restoring {
        let to = to.ok_or_else(|| anyhow::anyhow!("restore needs --to <TIMESTAMP>"))?;
        return Ok(Parsed::Restore(RestoreArgs { config, to, out }));
    }
    if following {
        let from = from.ok_or_else(|| {
            anyhow::anyhow!("standby needs --from <the primary's journal directory>")
        })?;
        return Ok(Parsed::Standby(StandbyArgs {
            from,
            out: out.unwrap_or_else(|| PathBuf::from("standby")),
            every: every.unwrap_or(30),
        }));
    }
    // Restore's options mean nothing to the server, so passing one without the
    // subcommand is a mistake rather than a flag to ignore.
    anyhow::ensure!(
        to.is_none() && out.is_none() && from.is_none() && every.is_none(),
        "--to, --out, --from and --every belong to `gom restore` or `gom standby`\n\n{USAGE}"
    );
    Ok(Parsed::Run(Args { config, check_only }))
}

fn init_tracing() {
    use tracing_subscriber::{EnvFilter, fmt};

    let filter = EnvFilter::try_from_env("GOM_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    fmt().with_env_filter(filter).with_target(false).init();
}

fn main() -> ExitCode {
    // Asked before the runtime starts any threads, because the system will
    // only say what time zone it is in to a process that has one. The split
    // telnet screen's clock is the only thing that wants it.
    net::screen::remember_local_offset();
    serve()
}

#[tokio::main]
async fn serve() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Tracing may not be initialized yet if argument parsing failed.
            eprintln!("gom: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Maintenance on a server that is running.
///
/// Over its own port, as a character that would be allowed to do this by hand
/// — so there is no second set of rules about who may change what, and nothing
/// here can be done that could not be done from a prompt. What it adds is a
/// whole file at once and a look before the leap.
async fn run_remote(args: RemoteArgs) -> Result<()> {
    let password = std::env::var("GOM_PASSWORD").map_err(|_| {
        anyhow::anyhow!(
            "set GOM_PASSWORD to the password for {}.\n\
             It is read from the environment rather than taken as an argument, \
             where anybody who can list processes could read it.",
            args.user
        )
    })?;

    let base = args.server.trim_end_matches('/').to_string();
    // Redirects are not followed: logging in answers with one, and the cookie
    // that comes with it is the thing being collected. Followed, the cookie
    // would be spent on a page nobody asked for and lost.
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building an HTTP client")?;

    // The same login a browser makes, so the same checks happen: a wrong
    // password, a host that is not allowed, a character that may not connect.
    let form = format!(
        "name={}&password={}",
        urlencode(&args.user),
        urlencode(&password)
    );
    let login = http
        .post(format!("{base}/login"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .with_context(|| format!("reaching {base}"))?;
    let session = login
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.split(';').next())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "could not connect as {}: the server answered {} and gave no session",
                args.user,
                login.status()
            )
        })?;

    // `show 18 DESC` is asking for one value and nothing else, so that it can
    // be piped to a file, edited, and put back. Printed raw, with no heading
    // around it, because anything else would end up in the file.
    if args.what == Remote::Show
        && let Some(name) = &args.attr
    {
        let got = http
            .get(format!("{base}/api/attr/{}/{name}", args.dbref))
            .header(reqwest::header::COOKIE, &session)
            .send()
            .await
            .context("asking for the attribute")?;
        let status = got.status();
        let body = got.text().await.unwrap_or_default();
        anyhow::ensure!(status.is_success(), "{}", complaint(&body, status));
        let about: serde_json::Value =
            serde_json::from_str(&body).context("the server's answer was not JSON")?;
        print!("{}", about["value"].as_str().unwrap_or(""));
        return Ok(());
    }

    // Look first, always — for `show` because that is all it does, and for
    // the two that write because writing to the wrong object is the mistake
    // this exists to prevent.
    let looked = http
        .get(format!("{base}/api/object/{}", args.dbref))
        .header(reqwest::header::COOKIE, &session)
        .send()
        .await
        .context("asking about the object")?;
    let status = looked.status();
    let body = looked.text().await.unwrap_or_default();
    anyhow::ensure!(status.is_success(), "{}", complaint(&body, status));
    let about: serde_json::Value =
        serde_json::from_str(&body).context("the server's answer was not JSON")?;

    let name = about["name"].as_str().unwrap_or("");
    println!("#{}  {}", about["dbref"], name);
    println!("  a {} owned by {}", about["kind"].as_str().unwrap_or("?"),
             about["owner"].as_str().unwrap_or("?"));
    println!(
        "  script: {} lines, {} bytes",
        about["script_lines"], about["script_bytes"]
    );
    if !about["may_change"].as_bool().unwrap_or(false) {
        println!("  (you cannot change this)");
    }
    if let Some(list) = about["attributes"].as_array()
        && !list.is_empty()
    {
        let named: Vec<String> = list
            .iter()
            .map(|a| format!("{} ({}b)", a["name"].as_str().unwrap_or("?"), a["bytes"]))
            .collect();
        println!("  attributes: {}", named.join(", "));
    }

    if args.what == Remote::Show {
        return Ok(());
    }

    if let Some(wanted) = &args.expect {
        anyhow::ensure!(
            name.eq_ignore_ascii_case(wanted.trim()),
            "#{} is called {name:?}, not {wanted:?}. Nothing was written.",
            args.dbref
        );
    }

    let source = match (&args.file, &args.value) {
        (Some(path), _) if path == std::path::Path::new("-") => {
            use std::io::Read;
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("reading from standard input")?;
            text
        }
        (Some(path), _) => std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?,
        (None, Some(text)) => text.clone(),
        (None, None) => unreachable!("the parser insists on one of them"),
    };

    let (what, url) = match args.what {
        Remote::Program => (
            format!("the script on #{} ({name})", args.dbref),
            format!("{base}/api/script/{}", args.dbref),
        ),
        _ => {
            let attr = args.attr.as_deref().unwrap_or_default().to_uppercase();
            (
                format!("{attr} on #{} ({name})", args.dbref),
                format!("{base}/api/attr/{}/{attr}", args.dbref),
            )
        }
    };

    if !args.yes && !confirm(&format!("Replace {what}?"))? {
        println!("Nothing was written.");
        return Ok(());
    }

    let sent = http
        .post(url)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header(reqwest::header::COOKIE, &session)
        .body(source)
        .send()
        .await
        .context("writing")?;
    let status = sent.status();
    let body = sent.text().await.unwrap_or_default();
    anyhow::ensure!(status.is_success(), "{}", complaint(&body, status));
    let done: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    if done["cleared"].as_bool().unwrap_or(false) {
        println!("Cleared {what}.");
    } else if args.what == Remote::Program {
        println!("Wrote {} lines to {what}.", done["lines"]);
    } else {
        println!("Wrote {} bytes to {what}.", done["bytes"]);
    }
    Ok(())
}

/// Percent-encode a form value.
///
/// Spelled out rather than pulled in: this encodes two fields, and a password
/// is exactly the kind of text — spaces, ampersands, anything at all — that
/// would arrive as something else if it were pasted in raw.
fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// What the server said went wrong, or the bare status if it did not say.
fn complaint(body: &str, status: reqwest::StatusCode) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("the server answered {status}"))
}

/// Ask on the terminal, and take silence for no.
///
/// Anything but `y` is no, including a closed input: a maintenance tool run
/// from a script with nowhere to answer from should do nothing rather than
/// everything.
fn confirm(question: &str) -> Result<bool> {
    use std::io::Write;
    print!("{question} [y/N] ");
    std::io::stdout().flush().ok();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return Ok(false);
    }
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
}

async fn run() -> Result<()> {
    // Before anything else, and before anybody can rebuild underneath us: this
    // is the path a replacement world is started from, and the path `@reload`
    // checks. Asked for later it comes back with " (deleted)" on the end.
    exe::remember();

    let args = match parse_args(std::env::args().skip(1))? {
        Parsed::Exit(text) => {
            print!("{text}");
            return Ok(());
        }
        Parsed::Restore(args) => {
            init_tracing();
            return run_restore(args);
        }
        Parsed::Standby(args) => {
            init_tracing();
            return run_standby(args).await;
        }
        Parsed::World(args) => {
            init_tracing();
            return run_world(args).await;
        }
        Parsed::Remote(args) => return run_remote(args).await,
        Parsed::Run(args) => args,
    };

    init_tracing();

    let config = Config::load(&args.config)?;
    config.validate()?;

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        config = %args.config.display(),
        "gom starting"
    );
    tracing::info!(
        bind = %config.server.bind,
        port = config.server.port,
        tls = config.tls.enabled,
        "listener"
    );
    tracing::info!(
        dir = %config.db.dir.display(),
        journal_flush_secs = config.db.journal_flush_secs,
        snapshot_hour = config.db.snapshot_hour,
        "database"
    );
    tracing::debug!(?config, "full configuration");

    if args.check_only {
        tracing::info!("configuration valid");
        return Ok(());
    }

    // The page is built in. An old `root` is said out loud rather than obeyed,
    // because obeying it is how a new server came to serve an old page.
    if let Some(root) = &config.web.root {
        tracing::warn!(
            root = %root.display(),
            "the page is built into the server, so [web] root is ignored; \
             set dev_root to serve from a folder while working on the page"
        );
    }
    // Two places the world was once going to be told where its rooms are.
    // The rooms are found by their numbers, which the bootstrap fixes, and
    // nothing ever read these; said rather than silently ignored.
    let shipped = config::World::default();
    if config.world.master_room != shipped.master_room || config.world.start_room != shipped.start_room {
        tracing::warn!(
            "[world] master_room and start_room are ignored: the master room is #0, and \
             new characters start at world.default_home"
        );
    }
    if let Some(dev) = &config.web.dev_root {
        if dev.is_dir() {
            tracing::info!(dev_root = %dev.display(), "serving the page from a folder, not the built-in copy");
        } else {
            tracing::warn!(dev_root = %dev.display(), "dev_root is not a folder; the built-in page is served");
        }
    }

    let config = Arc::new(config);

    // The gate holds no world at all. It binds the port, terminates TLS, keeps
    // the cookies, and starts a world to talk to — which it will start again
    // when `@reload` replaces the one it has.
    let (gate, link) = net::gate::Gate::start();
    // The file's settings until the world says what the database holds.
    gate.starts_with(Arc::clone(&config));

    let certificates = net::tls::Certificates::load(Arc::clone(&config));
    let reloader = tokio::spawn(on_signals(Arc::clone(&certificates), Arc::clone(&link)));
    // So that `@reload`, which is a command and therefore runs in the world,
    // can reach the half that actually holds the certificate.
    gate.holds_certificates(Arc::clone(&certificates));
    gate.plays_doom(net::doom::Settings::from_config(&config));
    // Logins nobody has used for longer than they last, forgotten once an
    // hour. A login being used is kept going by using it.
    let sweeper = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let mut hourly = tokio::time::interval(std::time::Duration::from_secs(3600));
            loop {
                hourly.tick().await;
                // Asked each time, since God may have changed it since.
                let ttl = time::Duration::seconds(gate.config().web.session_ttl_secs as i64);
                gate.logins().sweep(ttl);
                gate.sweep_bans();
            }
        })
    };

    let supervisor = tokio::spawn(net::supervise::run(
        Arc::clone(&link),
        Arc::clone(&gate),
        Arc::clone(&config),
        args.config.clone(),
    ));

    tokio::select! {
        result = net::listen(
            Arc::clone(&link),
            Arc::clone(&gate),
            Arc::clone(&config),
            certificates,
        ) => result?,
        signal = shutdown_signal() => tracing::info!(signal, "shutting down"),
    }

    reloader.abort();
    sweeper.abort();
    // The world is asked to stop rather than killed, so it gets to write its
    // journal and take its snapshot. A gate that exited first would leave a
    // world serving nobody.
    supervisor.abort();
    net::supervise::stop_world().await;
    Ok(())
}

/// The half that holds the world.
///
/// Started by the gate, and replaced by it. Everything that makes GOM a MUD
/// lives here: the database, the journal, the scheduler, the commands. It has
/// no listener and no certificate, because it has no sockets — the only thing
/// it talks to is the gate.
async fn run_world(args: WorldArgs) -> Result<()> {
    // So that `@reload` can hand the same configuration to the binary it runs.
    config::remember_path(&args.config);
    let config = Config::load(&args.config)?;
    config.validate()?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        gate = %args.gate.display(),
        "world starting"
    );

    let mut world = World::new();
    boot_world(&mut world, &config)?;
    // The file says where the database is; the database says everything else.
    // Read before anything below is built, so every part of the world starts
    // with the settings God chose rather than the file's.
    let config = settings::effective(&config, &mut world);
    // After booting, not inside it: a world loaded from disk gets a store from
    // the loader, but a world created fresh has never been near one, and
    // attaching here covers both rather than only the path that was tested.
    world.attach_blobs(crate::db::blob::Blobs::new(config.blob_dir()));

    let hub: net::Shared = Arc::new(Mutex::new(Hub::with_settings(world, &config.world)));
    let config = Arc::new(config);
    {
        let mut hub = hub.lock().expect("hub lock");
        hub.set_config(Arc::clone(&config));
        // The ban table lives in the database; read it back so bans survive
        // a restart, ready to hand the gate when it says hello.
        hub.load_bans();
    }

    {
        let journal = Journal::open(config.journal_dir(), config.db.sync_writes)
            .context("opening the journal")?;
        tracing::info!(
            dir = %config.journal_dir().display(),
            next_file = journal.next_seq(),
            every_secs = config.db.journal_flush_secs,
            "journal ready"
        );
        hub.lock().expect("hub lock").attach_journal(journal);
    }

    {
        let history = crate::history::History::open(config.history_dir(), config.db.sync_writes)
            .context("opening the history log")?;
        tracing::info!(
            dir = %config.history_dir().display(),
            keep_days = config.history.keep_days,
            "history ready"
        );
        let mut hub = hub.lock().expect("hub lock");
        hub.attach_history(history);
        // On the way up as well as on the beat, so a server that is started
        // once a week still keeps its promise about how much it remembers.
        let dropped = hub.prune_history();
        if dropped > 0 {
            tracing::info!(days = dropped, "history older than the retention period removed");
        }
    }

    let flusher = tokio::spawn(flush_periodically(
        Arc::clone(&hub),
        config.db.journal_flush_secs,
    ));
    let dumper = tokio::spawn(dump_daily(Arc::clone(&hub), Arc::clone(&config)));
    {
        // Scripts reach outside through a task of their own, so a slow far end
        // delays only the script that asked for it.
        let (fetcher, requests, answers) = crate::lang::net::Fetcher::new();
        let limits = crate::lang::net::NetLimits {
            timeout: std::time::Duration::from_secs(config.script.net_timeout_secs),
            max_bytes: config.script.net_max_response_bytes,
        };
        tokio::spawn(crate::lang::net::run(requests, answers, limits));
        hub.lock().expect("hub lock").attach_fetcher(fetcher);
    }
    // Pictures being looked at, if the operator has said what to look at them
    // with. Attached either way, so that asking when nothing is configured is
    // answered with a sentence rather than with silence.
    {
        let (captioner, requests, answers) = crate::caption::Captioner::new();
        tokio::spawn(crate::caption::run(
            requests,
            answers,
            config.caption.settings(),
            config.db.dir.join("scratch"),
        ));
        hub.lock()
            .expect("hub lock")
            .attach_captioner(captioner, config.db.dir.join("scratch"));
    }
    hub.lock()
        .expect("hub lock")
        .plays_doom(config.doom_wad(), Some(config.doom.program()));
    // Freedoom, fetched the first time somebody wants to play and it is not
    // here. One at a time: the Hub asks only once however many people try.
    {
        let (fetch, mut wanted) = tokio::sync::mpsc::unbounded_channel::<std::path::PathBuf>();
        hub.lock().expect("hub lock").attach_doom_fetcher(fetch);
        let hub = Arc::clone(&hub);
        tokio::spawn(async move {
            while let Some(out) = wanted.recv().await {
                tracing::info!(to = %out.display(), "fetching Freedoom");
                let outcome = crate::freedoom::fetch(&out).await.map(|_| ());
                if let Ok(mut hub) = hub.lock() {
                    hub.doom_data_arrived(outcome);
                }
            }
        });
    }
    // The radio's station search, which must never block the world.
    {
        let (searcher, requests, answers) = crate::net::radio::Searcher::new();
        tokio::spawn(crate::net::radio::search(requests, answers));
        hub.lock().expect("hub lock").attach_radio(searcher);
    }
    // Letters, kept beside the world like transfers are.
    {
        let mail = crate::mail::Mail::open(&config.mail_dir(), crate::mail::Limits::from_config(&config))
            .context("opening the mail store")?;
        hub.lock().expect("hub lock").attach_mail(mail, config.mail.clone());
    }
    // Files sent from one person to another, and what checks them. Attached
    // even with no checker, so that trying is refused with a sentence.
    {
        let settings = config.transfer.settings();
        let (scanner, requests, answers) = crate::scan::Scanner::new(&settings);
        if settings.configured() {
            tracing::info!(command = %settings.command, "files sent between people are checked");
        } else {
            tracing::info!("sending files is off: no transfer.command to check them with");
        }
        tokio::spawn(crate::scan::run(requests, answers, settings));
        let transfers = crate::net::transfer::Transfers::open(
            &config.transfer_dir(),
            crate::net::transfer::Limits::from_config(&config),
        )
        .context("opening the transfer store")?;
        hub.lock()
            .expect("hub lock")
            .attach_transfers(transfers, scanner);
    }
    // Copies of YouTube videos, for the ones YouTube will only play on its own
    // site. Off unless the operator has named a program, and attached either
    // way so that asking is refused with a sentence.
    {
        let settings = config.download.settings(&config.web);
        let keep = config.download.keep();
        let (downloader, requests, answers) = crate::download::Downloader::new(&settings);
        if settings.configured() {
            // In the background: Python takes a moment to say its version,
            // and nobody should wait for the world while it does.
            tokio::spawn(crate::download::report(settings.clone(), keep));
        } else {
            tracing::info!("copies from YouTube are off: no download.command");
        }
        tokio::spawn(crate::download::run(
            requests,
            answers,
            settings,
            config.db.dir.join("scratch"),
        ));
        hub.lock().expect("hub lock").attach_downloader(crate::net::downloads::Downloads::new(
            downloader,
            keep,
            config.world.pending_sounds_per_player,
        ));
    }
    // Scripts wake on their interval, and sooner when somebody acts: the hub
    // nudges this whenever a click or a typed word starts a handler.
    let script_wake = Arc::new(tokio::sync::Notify::new());
    hub.lock().expect("hub lock").attach_script_waker(Arc::clone(&script_wake));
    let ticker = tokio::spawn(run_scripts(Arc::clone(&hub), config.script.tick_ms, script_wake));
    // Its own task rather than a turn inside the script ticker: a hundred
    // milliseconds between slices would make a walk of a large world take
    // minutes, and searching is something somebody is sitting and waiting for.
    let searcher = tokio::spawn(run_searches(Arc::clone(&hub)));
    // And its own again rather than a turn inside the searcher, because the two
    // want opposite things when the server is busy: a search has somebody
    // sitting waiting for it, and the tidying has nobody at all.
    let tidier = tokio::spawn(run_upkeep(Arc::clone(&hub)));
    // The operator's SIGHUP, to this process rather than the gate.
    let hangups = tokio::spawn(reload_on_hup(Arc::clone(&hub)));

    // Two ways this ends, and both are orderly. The socket closing is the
    // ordinary one — the gate has gone, or is replacing this world. SIGTERM is
    // the operator's, and without listening for it the default action would
    // stop the process here, between a change and the journal it belongs in.
    let outcome = tokio::select! {
        result = net::service::serve_gate(
            Arc::clone(&hub),
            Arc::clone(&config),
            &args.gate,
        ) => result,
        signal = shutdown_signal() => {
            tracing::info!(signal, "world shutting down");
            Ok(())
        }
    };

    flusher.abort();
    dumper.abort();
    ticker.abort();
    searcher.abort();
    tidier.abort();
    hangups.abort();

    // A clean shutdown has no excuse for losing anything. The journal goes
    // first, so that even if the dump fails there is a complete change log.
    let written = hub.lock().expect("hub lock").flush_journal();
    if written > 0 {
        tracing::info!(changes = written, "final journal flush");
    }
    match snapshot::write(&hub.lock().expect("hub lock").world, &config.snapshot_dir()) {
        Ok(path) => tracing::info!(
            file = %path.file_name().unwrap_or_default().to_string_lossy(),
            "final snapshot written"
        ),
        Err(e) => tracing::error!(error = %e, "could not write the final snapshot"),
    }
    outcome
}

/// Reconstruct the world at a past moment and report what was found.
///
/// A dry run unless `--out` is given, and `--out` never writes into the live
/// database. Rewinding in place would destroy the very changes an operator
/// might discover they wanted after all.
fn run_restore(args: RestoreArgs) -> Result<()> {
    use time::format_description::well_known::Rfc3339;

    let config = Config::load(&args.config)?;
    config.validate()?;

    let moment = time::OffsetDateTime::parse(&args.to, &Rfc3339).with_context(|| {
        format!("\"{}\" is not an RFC 3339 timestamp like 2026-08-30T03:55:00Z", args.to)
    })?;

    if let Some((first, last)) = restore::coverage(&config.db.dir)? {
        println!(
            "Changes on record run from {} to {}.",
            first.format(&Rfc3339).unwrap_or_default(),
            last.format(&Rfc3339).unwrap_or_default()
        );
        if moment < first {
            println!("The moment asked for is before any of them: the world will be empty.");
        }
    } else {
        println!("There are no change files in {}.", config.db.dir.display());
    }

    let (world, report) = restore::load_until(&config.db.dir, Some(moment))
        .with_context(|| format!("reconstructing the world at {}", args.to))?;

    println!(
        "At {}: {} objects, {}.",
        args.to,
        world.len(),
        report
    );

    let Some(out) = args.out else {
        println!("\nNothing was written. Pass --out <DIR> to save this world.");
        return Ok(());
    };

    anyhow::ensure!(
        out != config.db.dir,
        "--out must not be the live database directory ({}); \
         rewinding in place would destroy the changes being wound past",
        config.db.dir.display()
    );

    let dir = out.join("snapshot");
    let path = snapshot::write(&world, &dir)
        .with_context(|| format!("writing the reconstructed world to {}", dir.display()))?;

    // The pictures travel too. A reconstructed world that pointed back at the
    // live database's files would look complete right up until somebody moved
    // it or the original was cleaned up.
    let wanted = world.referenced_blobs();
    let copied = crate::db::blob::Blobs::new(config.blob_dir())
        .copy_into(&crate::db::blob::Blobs::new(out.join("blobs")), &wanted)
        .context("copying the pictures this world uses")?;
    if !wanted.is_empty() {
        println!(
            "Copied {copied} of {} picture(s) it refers to.{}",
            wanted.len(),
            if copied < wanted.len() {
                " The rest were already there or have been deleted since."
            } else {
                ""
            }
        );
    }

    println!(
        "\nWritten to {}.\nStart a server with db.dir = \"{}\" to use it.",
        path.display(),
        out.display()
    );
    Ok(())
}

/// Keep a copy of another server's world current.
///
/// Stops on the first thing it cannot trust. That is the point: a standby that
/// skipped a missing file would go on looking healthy while holding a world
/// that never existed.
async fn run_standby(args: StandbyArgs) -> Result<()> {
    use crate::db::standby::Follower;

    anyhow::ensure!(
        args.from.is_dir(),
        "there is no journal directory at {}",
        args.from.display()
    );
    std::fs::create_dir_all(args.out.join("snapshot"))?;
    std::fs::create_dir_all(args.out.join("journal"))?;

    let (mut follower, loaded) = Follower::start(&args.from, &args.out)
        .with_context(|| format!("starting from {}", args.out.display()))?;
    tracing::info!(
        from = %args.from.display(),
        keeping = %args.out.display(),
        "standby started — {loaded}"
    );

    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(args.every.max(1)));
    let mut since_saved = 0usize;

    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            signal = shutdown_signal() => {
                tracing::info!(signal, "standby stopping");
                break;
            }
        }

        match follower.catch_up() {
            Ok(caught) => {
                if caught.changes > 0 {
                    tracing::info!(objects = follower.world().len(), "{caught}");
                    since_saved += caught.changes;
                }
                // Saved now and then, so restarting does not mean reading the
                // whole chain again.
                if since_saved >= 1000 {
                    match follower.save(&args.out) {
                        Ok(path) => {
                            tracing::info!(
                                file = %path.file_name().unwrap_or_default().to_string_lossy(),
                                "standby snapshot written"
                            );
                            since_saved = 0;
                        }
                        Err(e) => tracing::error!(error = %e, "could not save the standby"),
                    }
                }
            }
            Err(e) => {
                // Loud, and final. Whoever looks after this needs to know the
                // copy is no longer trustworthy, not find out at a failover.
                tracing::error!("the change log cannot be trusted: {e}");
                anyhow::bail!("standby stopped: {e}");
            }
        }
    }

    match follower.save(&args.out) {
        Ok(path) => tracing::info!(
            file = %path.file_name().unwrap_or_default().to_string_lossy(),
            "standby saved"
        ),
        Err(e) => tracing::error!(error = %e, "could not save the standby"),
    }
    Ok(())
}

/// Wait for the operating system to ask the server to stop.
///
/// Both SIGINT and SIGTERM: a person at a terminal sends the first, and every
/// service manager sends the second. Listening for only one means the shutdown
/// flush and final snapshot are skipped in exactly the case that matters.
async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM");
                let _ = tokio::signal::ctrl_c().await;
                return "SIGINT";
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "SIGINT"
    }
}

/// Write the change log on a timer for as long as the server runs.
async fn flush_periodically(hub: net::Shared, every_secs: u64) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(every_secs.max(1)));
    // The first tick fires immediately; skip it, or a restart would write a
    // file before anything had happened.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let Ok(mut hub) = hub.lock() else { break };
        hub.flush_journal();
        // On the same beat, because a promise measured in days needs checking
        // far less often than this and asking here costs a `read_dir` on a
        // directory with seven files in it.
        hub.prune_history();
        // Bans that have served their time, likewise.
        hub.prune_bans();
    }
}

/// Give every waiting script a slice, over and over, for as long as the server
/// runs.
///
/// Separate from everything else on purpose: scripts must never be able to
/// hold up a person connecting or speaking, and the surest way to promise that
/// is to give them their own turn rather than letting them run inside anyone
/// else's.
async fn run_scripts(hub: net::Shared, tick_ms: u64, wake: Arc<tokio::sync::Notify>) {
    use std::time::{Duration, Instant};
    let mut ticker = tokio::time::interval(Duration::from_millis(tick_ms.max(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // How soon after one run a nudge may start another. A click should not
    // wait out the interval — that is the whole point of the nudge — but a
    // burst of clicks must not become a burst of ticks either, so a nudge can
    // bring a tick forward to at most ten times the interval's pace. Nudges
    // that arrive while this sleeps fold into the one permit.
    let floor = Duration::from_millis((tick_ms / 10).max(1));
    let mut last = Instant::now();
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = wake.notified() => {
                let since = last.elapsed();
                if since < floor {
                    tokio::time::sleep(floor - since).await;
                }
            }
        }
        {
            let Ok(mut hub) = hub.lock() else { break };
            hub.run_scripts();
        }
        last = Instant::now();
    }
}

/// Give the world's own tidying a slice, letting go of the lock between each.
///
/// The same shape as [`run_searches`], and for the same reason — a walk of the
/// whole store must not be a moment in which nobody can type. What differs is
/// what happens when there is nothing to do, which is the ordinary case here
/// rather than the exception: nobody destroys a room most seconds. So it waits
/// longer between looks than a search does, since a chore that starts a second
/// late costs nothing and a search that does is somebody watching a blank
/// window.
async fn run_upkeep(hub: net::Shared) {
    const IDLE: std::time::Duration = std::time::Duration::from_millis(500);
    loop {
        let working = {
            let Ok(mut hub) = hub.lock() else { break };
            hub.prune_shares_once();
            hub.carry_on_tidying()
        };
        if working {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(IDLE).await;
        }
    }
}

/// Give every unfinished search a slice, letting go of the lock between each.
///
/// The one place in the server that deliberately does a piece of work and then
/// stops. Everything else holds the world lock for as long as it takes, which
/// is right when what it takes is bounded — but a search of the whole store is
/// not bounded by anything except how big somebody's world has grown, and at a
/// million objects it is about a tenth of a second. A tenth of a second in
/// which nobody can type is not something to spend on a search box.
///
/// So: one slice of about two milliseconds, drop the lock, and hand the
/// runtime back. Under no other load that finishes a million objects in
/// roughly the same tenth of a second it would have taken anyway; under load
/// it interleaves with everything else, which is the point. When nothing is
/// searching it sleeps, rather than spinning on an empty map.
async fn run_searches(hub: net::Shared) {
    const IDLE: std::time::Duration = std::time::Duration::from_millis(25);
    loop {
        let working = {
            let Ok(mut hub) = hub.lock() else { break };
            hub.carry_on_searching()
        };
        if working {
            // Straight back for the next slice, but not before everything else
            // waiting has had its turn.
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(IDLE).await;
        }
    }
}

/// What the operator's signals to the gate mean.
///
/// `SIGHUP` is `@reload` from outside: the certificate is re-read, and the
/// world is asked to replace itself with the binary on disk — it makes the
/// same checks `@reload` makes and goes down the same way, and the gate
/// starts the next one without dropping a connection. `kill -HUP` after a
/// deploy is the whole procedure.
///
/// `SIGUSR1` takes the certificate and nothing else, which is what a renewal
/// hook at four in the morning wants: a new certificate is not a reason to
/// replace a world full of people.
///
/// A failed certificate reload is reported and changed nothing: whatever was
/// serving keeps serving. A reload asked for while no world is up — during a
/// restart — is dropped, since the world being started is already the binary
/// on disk.
#[cfg(unix)]
async fn on_signals(
    certificates: std::sync::Arc<net::tls::Certificates>,
    link: std::sync::Arc<ipc::link::WorldLink>,
) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = match signal(SignalKind::hangup()) {
        Ok(stream) => stream,
        Err(e) => {
            tracing::warn!(error = %e, "cannot listen for SIGHUP; reloads must be typed");
            return;
        }
    };
    let mut usr1 = match signal(SignalKind::user_defined1()) {
        Ok(stream) => stream,
        Err(e) => {
            tracing::warn!(error = %e, "cannot listen for SIGUSR1; certificates reload with SIGHUP");
            return;
        }
    };
    let reread = |why: &str| match certificates.reload() {
        Ok(()) => tracing::info!("re-read the certificate on {why}"),
        Err(e) => tracing::error!(
            error = %e,
            "could not re-read the certificate; the one already loaded is still serving"
        ),
    };
    loop {
        tokio::select! {
            got = hangup.recv() => {
                if got.is_none() { return; }
                reread("SIGHUP");
                if link.reload() {
                    tracing::info!("SIGHUP: asked the world to replace itself with the binary on disk");
                } else {
                    tracing::warn!("SIGHUP: no world to replace just now; the one being started is the binary on disk");
                }
            }
            got = usr1.recv() => {
                if got.is_none() { return; }
                reread("SIGUSR1");
            }
        }
    }
}

/// Nothing to listen for. Windows has no SIGHUP, and inventing another trigger
/// for it here would be a second mechanism to keep working.
#[cfg(not(unix))]
async fn on_signals(
    _certificates: std::sync::Arc<net::tls::Certificates>,
    _link: std::sync::Arc<ipc::link::WorldLink>,
) {
    std::future::pending::<()>().await
}

/// `kill -HUP` to the world itself: replace it with the binary on disk, as
/// `@reload` does. The gate's SIGHUP arrives here as a frame; this is for an
/// operator who signalled this process by its own pid, or every `gom` at
/// once — without it the default action would end the world here, between a
/// change and the journal it belongs in.
#[cfg(unix)]
async fn reload_on_hup(hub: net::Shared) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = match signal(SignalKind::hangup()) {
        Ok(stream) => stream,
        Err(e) => {
            tracing::warn!(error = %e, "cannot listen for SIGHUP; reloads must be typed");
            return;
        }
    };
    while hangup.recv().await.is_some() {
        // The binary is checked by running it, which is not for a runtime
        // thread. `@reload` does the same, inside a command.
        let hub = Arc::clone(&hub);
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(mut hub) = hub.lock() {
                hub.reload_asked("SIGHUP");
            }
        })
        .await;
    }
}

#[cfg(not(unix))]
async fn reload_on_hup(_hub: net::Shared) {
    std::future::pending::<()>().await
}

/// Take a full dump once a day, at the configured hour.
async fn dump_daily(hub: net::Shared, config: Arc<Config>) {
    loop {
        let wait = seconds_until_hour(config.db.snapshot_hour);
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;

        // The journal is flushed first, so the dump and the change files meet
        // exactly rather than overlapping.
        let result = {
            let Ok(mut hub) = hub.lock() else { break };
            hub.flush_journal();
            snapshot::write(&hub.world, &config.snapshot_dir())
        };
        match result {
            Ok(path) => tracing::info!(
                file = %path.file_name().unwrap_or_default().to_string_lossy(),
                "daily snapshot written"
            ),
            Err(e) => tracing::error!(error = %e, "could not write the daily snapshot"),
        }
        // And the oldest let go, if the server keeps only so many. Asked of
        // the hub rather than of the settings this task started with, so God
        // changing it takes effect at the next dump.
        let keep = match hub.lock() {
            Ok(hub) => hub.config().db.keep_snapshots,
            Err(_) => break,
        };
        let pruned = snapshot::prune(&config.snapshot_dir(), keep);
        if pruned > 0 {
            tracing::info!(removed = pruned, keep, "older daily snapshots deleted");
        }

        // And the bytes nothing points at any more. Here rather than on the
        // script tick because it is a walk of the store *and* a listing of the
        // blob directory, which is far too much to do every hundred
        // milliseconds and costs nothing done once a day — a leaked picture is
        // wasted disk, not a fault, and waiting a day to reclaim it harms
        // nobody.
        //
        // After the snapshot rather than before, so the dump on disk is one
        // that still names every file the store holds.
        let swept = {
            let Ok(hub) = hub.lock() else { break };
            crate::db::orphans::sweep(&hub.world, std::time::SystemTime::now())
        };
        match swept {
            Ok(swept) if swept.removed > 0 => tracing::info!(
                removed = swept.removed,
                bytes = swept.bytes,
                waiting = swept.young,
                "deleted stored files nothing points at"
            ),
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "could not sweep unused files"),
        }
    }
}

/// How long until the next time it is `hour` o'clock, in seconds.
fn seconds_until_hour(hour: u8) -> u64 {
    let now = time::OffsetDateTime::now_utc();
    let seconds_now = now.hour() as i64 * 3600 + now.minute() as i64 * 60 + now.second() as i64;
    let target = hour as i64 * 3600;
    let day = 24 * 3600;
    // Always strictly in the future, so the hour it is right now waits a full
    // day rather than firing over and over.
    let delta = (target - seconds_now).rem_euclid(day);
    if delta == 0 { day as u64 } else { delta as u64 }
}

/// Bring a world into existence: load what was saved, or create a new one.
///
/// A failure to load is fatal rather than falling back to a fresh world.
/// Starting empty on top of an unreadable database would look like it worked
/// and then overwrite the very files someone needs to recover from.
fn boot_world(world: &mut World, config: &Config) -> Result<()> {
    if restore::has_saved_world(&config.db.dir) {
        let (loaded, report) = restore::load(&config.db.dir)
            .with_context(|| format!("loading the world from {}", config.db.dir.display()))?;
        *world = loaded;
        tracing::info!(objects = world.len(), "{report}");
        // Run on every start, not only at bootstrap, so a world made before a
        // profile existed gains it rather than quietly lacking it.
        let added = profile::seed(world);
        if added > 0 {
            tracing::info!(added, "added profiles this world did not have");
        }
        // And commands added to a built-in profile since this world was made.
        // Seeding only *creates* a profile, so an older copy keeps the command
        // list it was written with — which is why a player in an old world
        // could not upload a picture: their profile predates uploads.
        let granted = profile::upgrade_builtin(world);
        if granted > 0 {
            tracing::info!(granted, "granted commands the built-in profiles predate");
        }
        // The same for the Admin shortcut and its gallery, and for the same
        // reason: every world made before they existed is missing them.
        let tools = bootstrap::seed_admin_tools(world);
        if tools > 0 {
            tracing::info!(added = tools, "added admin tools this world did not have");
        }
        // And Trash, which every world made before it existed is missing —
        // including any that has already destroyed a character and left its
        // rooms pointing at a number nobody holds. The chores raised for those
        // are still in the queue, so the next sweep finishes what this makes
        // possible.
        if bootstrap::seed_trash(world) {
            tracing::info!("made the Trash character this world did not have");
        }
        // Likewise for the login page's backdrop. Does nothing to a world that
        // already has one, so an operator's own choice is never overwritten.
        db::background::assign_default(world, db::object::Dbref::MASTER);
        // And for attributes added to the registry since this world was made.
        // They are applied when an object is *created*, which is no use to one
        // created before the attribute existed — and the settings window lists
        // what an object has, so a missing attribute is not at its default, it
        // is absent. That is how God ended up with no theme to pick.
        let filled = db::attr::apply_missing_defaults(world);
        if filled > 0 {
            tracing::info!(added = filled, "filled in attributes this world predates");
        }
        // And a capital letter on every door. A world dug before exits were
        // named this way has hundreds called `north`, listed at the foot of
        // every room description where the lower case is the odd one out.
        let capitalised = db::grid::capitalise_exits(world);
        if capitalised > 0 {
            tracing::info!(exits = capitalised, "gave the exits their capitals");
        }
        // And every icon's place, once, onto the grid as it now is.
        let moved = net::view::move_to_current_grid(world);
        if moved > 0 {
            tracing::info!(icons = moved, "moved icons onto the desktop's grid");
        }
        return Ok(());
    }

    // An operator-supplied password stays out of the command line, where it
    // would be visible in the process list.
    let supplied = std::env::var("GOM_GOD_PASSWORD").ok();
    let report = bootstrap::bootstrap(world, supplied.as_deref())
        .map_err(|e| anyhow::anyhow!("creating the world: {e}"))?;

    profile::seed(world);
    // Recorded now, so the first restart does not take this world's places
    // for ones written on the old grid and move them.
    net::view::move_to_current_grid(world);
    tracing::info!(
        objects = world.len(),
        profiles = profile::names(world).len(),
        "new world created"
    );

    if let Some(password) = report.generated_password {
        // Shown once and never recoverable: the world stores only the hash.
        tracing::warn!(
            "God's password was generated: {password}  \
             (shown once — set GOM_GOD_PASSWORD to choose your own)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    fn parse(line: &str) -> Result<Parsed> {
        parse_args(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn maintenance_takes_an_object_either_way_it_is_written() {
        for spelling in ["#18", "18"] {
            let Ok(Parsed::Remote(args)) =
                parse(&format!("show {spelling} --user God"))
            else {
                panic!("{spelling} was not read as an object");
            };
            assert_eq!(args.dbref, 18);
        }
    }

    #[test]
    fn a_mistyped_option_is_not_swallowed_as_an_object() {
        // The object is a bare word, so it must not be able to absorb one.
        assert!(parse("show --usr God 18").is_err());
        assert!(parse("show -18 --user God").is_err());
    }

    #[test]
    fn showing_only_looks() {
        let Ok(Parsed::Remote(args)) = parse("show 18 --user God --file x.gom") else {
            // Asking `show` to write is a mistake worth reporting rather than
            // quietly ignoring: somebody meant `program`.
            assert!(parse("show 18 --user God --file x.gom").is_err());
            return;
        };
        panic!("show accepted a file: {:?}", args.file);
    }

    #[test]
    fn programming_needs_something_to_write() {
        assert!(parse("program 18 --user God").is_err());
    }

    #[test]
    fn maintenance_needs_somebody_to_be() {
        // There is no anonymous way in: every rule about who may change what
        // is asked of a character.
        assert!(parse("show 18").is_err());
        assert!(parse("program 18 --file x.gom").is_err());
    }

    #[test]
    fn going_ahead_unasked_needs_something_to_be_sure_of() {
        // `--yes` without `--expect` is a tool that will write to whatever
        // number it was given, which is the mistake all of this exists to
        // prevent.
        assert!(parse("program 18 --file x.gom --user God --yes").is_err());
        assert!(parse("program 18 --file x.gom --user God --yes --expect Lamp").is_ok());
    }

    #[test]
    fn the_server_defaults_to_the_one_on_this_machine() {
        let Ok(Parsed::Remote(args)) = parse("show 18 --user God") else {
            panic!("did not parse");
        };
        assert!(args.server.contains("127.0.0.1"), "{}", args.server);
        let Ok(Parsed::Remote(args)) =
            parse("show 18 --user God --server https://example.com:9000")
        else {
            panic!("did not parse");
        };
        assert_eq!(args.server, "https://example.com:9000");
    }

    #[test]
    fn setting_needs_an_attribute_to_set() {
        assert!(parse("set 18 --value x --user God").is_err());
        let Ok(Parsed::Remote(args)) = parse("set 18 DESC --value x --user God") else {
            panic!("did not parse");
        };
        assert_eq!(args.attr.as_deref(), Some("DESC"));
        assert_eq!(args.what, Remote::Set);
    }

    #[test]
    fn setting_needs_exactly_one_source_for_the_value() {
        // Two sources for one value is an instruction with two answers, and
        // guessing which was meant is how the wrong one gets written.
        assert!(parse("set 18 DESC --user God").is_err());
        assert!(parse("set 18 DESC --value x --file y --user God").is_err());
        assert!(parse("set 18 DESC --value x --user God").is_ok());
        assert!(parse("set 18 DESC --file y --user God").is_ok());
    }

    #[test]
    fn a_script_is_not_set_like_any_other_attribute() {
        // It has to go through the compile check, so the two are kept apart
        // at the front as well as at the back.
        assert!(parse("program 18 SCRIPT --file x --user God").is_err());
        assert!(parse("program 18 --value x --user God").is_err());
    }

    #[test]
    fn showing_one_attribute_is_showing() {
        let Ok(Parsed::Remote(args)) = parse("show 18 DESC --user God") else {
            panic!("did not parse");
        };
        assert_eq!(args.what, Remote::Show);
        assert_eq!(args.attr.as_deref(), Some("DESC"));
        assert!(args.file.is_none() && args.value.is_none());
    }

    #[test]
    fn an_attribute_is_only_read_after_the_object() {
        // A mistyped option before one must still be reported as a mistyped
        // option rather than swallowed as a name.
        assert!(parse("set DESC 18 --value x --user God").is_err());
    }

    #[test]
    fn a_password_is_never_an_argument() {
        // It is read from the environment, so it cannot be read out of `ps` by
        // anybody who happens to be on the same machine.
        assert!(!USAGE.contains("--password"));
        assert!(USAGE.contains("GOM_PASSWORD"));
        assert!(parse("show 18 --user God --password hunter2000").is_err());
    }

    #[test]
    fn a_form_value_survives_being_sent() {
        // A password is exactly the kind of text that arrives as something
        // else if it is pasted in raw.
        assert_eq!(urlencode("plain"), "plain");
        assert_eq!(urlencode("a b&c=d"), "a%20b%26c%3Dd");
        assert_eq!(urlencode("~-_."), "~-_.");
        assert_eq!(urlencode("é"), "%C3%A9");
    }
    use super::*;

    fn args(v: &[&str]) -> Result<Parsed> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn standby_is_recognized_with_its_arguments() {
        let Parsed::Standby(a) = args(&["standby", "--from", "/primary/journal"]).unwrap()
        else {
            panic!("expected Standby")
        };
        assert_eq!(a.from, PathBuf::from("/primary/journal"));
        assert_eq!(a.out, PathBuf::from("standby"), "a sensible place by default");
        assert_eq!(a.every, 30);

        let Parsed::Standby(a) = args(&[
            "standby",
            "--from",
            "/primary/journal",
            "--out",
            "/copy",
            "--every",
            "5",
        ])
        .unwrap() else {
            panic!("expected Standby")
        };
        assert_eq!(a.out, PathBuf::from("/copy"));
        assert_eq!(a.every, 5);
    }

    #[test]
    fn standby_without_a_source_is_refused() {
        assert!(args(&["standby"]).is_err());
        assert!(args(&["standby", "--from"]).is_err());
        assert!(args(&["standby", "--from", "/x", "--every", "soon"]).is_err());
    }

    #[test]
    fn restore_and_standby_are_not_asked_for_together() {
        let outcome = args(&["restore", "standby", "--from", "/x", "--to", "now"]);
        let err = match outcome {
            Err(e) => e.to_string(),
            Ok(_) => panic!("asking for both should be refused"),
        };
        assert!(err.contains("different things"), "{err}");
    }

    #[test]
    fn restore_is_recognized_with_its_arguments() {
        let Parsed::Restore(a) = args(&["restore", "--to", "2026-08-30T03:55:00Z"]).unwrap()
        else {
            panic!("expected Restore")
        };
        assert_eq!(a.to, "2026-08-30T03:55:00Z");
        assert!(a.out.is_none(), "a bare restore should write nothing");

        let Parsed::Restore(a) = args(&[
            "restore",
            "--to",
            "2026-08-30T03:55:00Z",
            "--out",
            "/tmp/rewound",
            "-c",
            "/etc/gom.toml",
        ])
        .unwrap() else {
            panic!("expected Restore")
        };
        assert_eq!(a.out, Some(PathBuf::from("/tmp/rewound")));
        assert_eq!(a.config, PathBuf::from("/etc/gom.toml"));
    }

    #[test]
    fn restore_without_a_moment_is_refused() {
        assert!(args(&["restore"]).is_err());
        assert!(args(&["restore", "--to"]).is_err());
        assert!(args(&["restore", "--out", "/tmp/x"]).is_err());
    }

    #[test]
    fn restore_only_options_are_not_accepted_by_the_server() {
        // `gom --to ...` is a mistake, not a silently ignored flag.
        assert!(args(&["--to", "2026-08-30T03:55:00Z"]).is_err());
        assert!(args(&["--out", "/tmp/x"]).is_err());
        assert!(args(&["--from", "/tmp/x"]).is_err());
        assert!(args(&["--every", "5"]).is_err());
    }

    #[test]
    fn the_daily_dump_is_always_scheduled_in_the_future() {
        // A delay of zero would fire the timer over and over for an hour.
        for hour in 0..24u8 {
            let wait = seconds_until_hour(hour);
            assert!(wait > 0, "hour {hour} scheduled for right now");
            assert!(wait <= 24 * 3600, "hour {hour} scheduled {wait}s away");
        }
    }

    #[test]
    fn defaults_when_no_arguments() {
        let Parsed::Run(a) = args(&[]).unwrap() else {
            panic!("expected Run")
        };
        assert_eq!(a.config, PathBuf::from(DEFAULT_CONFIG));
        assert!(!a.check_only);
    }

    #[test]
    fn config_flag_takes_a_path() {
        for flag in ["-c", "--config"] {
            let Parsed::Run(a) = args(&[flag, "/etc/gom.toml"]).unwrap() else {
                panic!("expected Run")
            };
            assert_eq!(a.config, PathBuf::from("/etc/gom.toml"));
        }
    }

    #[test]
    fn config_flag_without_path_is_an_error() {
        assert!(args(&["--config"]).is_err());
    }

    #[test]
    fn help_and_version_exit_early() {
        assert!(matches!(args(&["--help"]).unwrap(), Parsed::Exit(_)));
        assert!(matches!(args(&["-V"]).unwrap(), Parsed::Exit(_)));
    }

    #[test]
    fn unknown_argument_is_an_error() {
        assert!(args(&["--nope"]).is_err());
    }

    #[test]
    fn check_flag_is_recognized() {
        let Parsed::Run(a) = args(&["--check"]).unwrap() else {
            panic!("expected Run")
        };
        assert!(a.check_only);
    }
}

# GOM — Graphical OS MUD

A MUD server with two faces. Connect by telnet and you get a text world in the
TinyMUSH tradition: rooms, exits, things, `say`, `@dig`, `@create`. Point a
browser at the same host and the same port and you get a desktop — icons for
everything in the room, the room's picture behind them, a map in the corner,
and a text window that can be moved and resized but never closed. Both are the
same world. A thing dropped by someone at a terminal appears as an icon on
somebody else's screen a moment later.

```
                    ┌──────────────────────────────────┐
    telnet ────┐    │  icons │  shortcuts    │   map   │
    TLS telnet ├───▶│  down  ├───────────────┴─────────┤
    HTTP       │    │  the   │      text window        │
    HTTPS ─────┘    │  left  ├─────────────────────────┤
      one port      │        │      input              │
                    └──────────────────────────────────┘
```

## Running it

```sh
cargo build --release
GOM_GOD_PASSWORD=your-password ./target/release/gom
```

That is enough. Every configuration value has a built-in default, so `gom.toml`
may be trimmed to the few things you want to change or deleted entirely. On a
first run the server creates the master room `#0`, God `#1`, and Limbo `#2`, and
generates a self-signed certificate. If you do not supply a password it prints
one once, on the first boot only.

Then, in another terminal:

```sh
telnet localhost 4201
```

and in a browser:

```
https://localhost:4201
```

The certificate is self-signed, so a browser will warn about it the first time.
Point `[tls] cert` and `key` at a real one for anything but development.

## One port, four protocols

The listener accepts a connection and looks at the first few bytes without
consuming them:

| What arrives | What it is |
|---|---|
| `0x16 0x03` | TLS — and once the handshake finishes, the contents are classified again |
| `GET `, `POST`, `PUT `, `HEAD`, `OPTI`, `DELE` | HTTP |
| anything else, **including silence** | telnet |

Silence has to mean telnet. A person at a raw telnet prompt cannot know what to
type before the banner arrives, so the server waits `protocol_detect_ms` (250 by
default) and then greets them. Browsers and TLS clients announce themselves
immediately and never wait.

## The world

Rooms sit on a grid. `@dig Observatory = north` makes a room to the north and
links it both ways; digging into an occupied square is refused. Exits always
answer to their cardinal direction — name an exit `Oak Door;door;oak` and it
silently becomes `Oak Door;door;oak;north;n`, because the map would otherwise
stop being a map.

Everything is an object with a dbref (`#7`), a type that can never change, an
owner, and attributes. Attributes come from a registry that supplies the default,
validates what is set, generates the settings window in the desktop, and answers
`help`. Server-kept attributes — login history, profile assignments, where a
player's text window was last dragged to — live in a reserved `_` namespace that
nobody may write to, God included.

## GOMTalk

Objects can be programmed in a language meant to be readable by people who do
not program.

```
on arrive
  wait 2 seconds
  say "Welcome," && the name of the actor
end arrive

on double_click
  if the owner of me is the actor then
    tell the actor "You own this."
  else
    tell the actor "That is not yours."
  end if
end double_click
```

`@program Lamp = on arrive` adds a line; `@program Lamp` shows the script;
`@check Lamp` says whether it makes sense. There are no `/switches` anywhere,
and no reserved words — `put 1 into end` is a perfectly ordinary thing to
write, and a variable may be called `count`, `name`, or `repeat` without
anything being swallowed.

Scripts are **preemptively multitasked**. A profile carries a priority from 1 to
10: priority 1 is allowed ten statements per 100 ms tick, priority 10 gets one.
Nothing a script does can slow down connecting, talking, or moving, because
those never enter the queue at all — they run straight against the world.

Scripts cannot reach the filesystem, the environment, or any process. They *can*
reach the network, on a leash: God-owned objects may connect anywhere, and
everything else only to hosts named in its owner's profile, which only God can
change.

```
@netallow builder = api.example.com
```

## Who may do what

Six profiles exist from the first boot: `god`, `admin`, `wizard`, `builder`,
`player`, `guest`. Rights are the union of a player's profiles, and every check
goes through one function, so the awkward rules live in exactly one place: an
admin may touch everything except what God owns; a guest may only talk and move;
anyone may always modify their own things. Profiles also carry the script
priority, the outbound host list, and the whitelist and blacklist that decide who
may make a character at all.

## Persistence

The world lives in memory. Every mutation appends a change record carrying both
the before and the after image, which is what makes the log run in both
directions.

- **Change files** every ten minutes, when there are changes.
- **A full dump** daily, and on a clean shutdown.

Each change file has a header naming its sequence number and the digest of the
file before it, a crc32 on every record, and a footer with the final LSN, the
record count, and a digest of the whole. That envelope makes six different kinds
of loss visible rather than silent: a missing file, a broken link between files,
an LSN gap, a wrong count, a damaged record, or a file that was cut off partway.

```sh
# What did the world look like on Tuesday afternoon?
gom restore --to 2026-08-25T14:00:00Z --out /tmp/tuesday
gom -c tuesday.toml            # with db.dir = "/tmp/tuesday"
```

Restore never writes into the live database — winding back in place would
destroy the very changes an operator might decide they wanted after all.

A second machine can follow along:

```sh
gom standby --from /path/to/primary/journal --out ./copy --every 30
```

The standby stops on the first thing it cannot trust, and re-checks the whole
chain each round rather than only the new part. A standby that quietly diverged
would be worse than none, because it would look ready.

## Configuration

`gom.toml`, all optional. The values most worth knowing:

| Key | Default | |
|---|---|---|
| `server.port` | 4201 | the one port |
| `server.protocol_detect_ms` | 250 | how long silence waits for the banner |
| `db.journal_flush_secs` | 600 | change files this often — also the crash window |
| `db.sync_writes` | false | fsync each write; smaller window, slower |
| `script.tick_ms` | 100 | the scheduler's tick |
| `world.icons_before_crowd` | 6 | above this, icons consolidate |
| `world.crowd_individual` | 4 | least-idle players who keep their own icon |
| `world.map_radius` | 3 | the map is a 7×7 square |

## Tests

```sh
cargo test
```

927 of them. Most reach into a module directly, which is the right way to test a
rule. The suites in `tests/` do the opposite: they start the real binary, talk to
it over a real socket, and never link against its internals — because "one port
serves four protocols" and "a browser gets a desktop" are claims about the
assembled program, not about any function in it.

| Suite | What it drives |
|---|---|
| `playing` | telnet: connect, dig, walk, and two people talking in one room |
| `one_port` | all four protocols on a single port, and the login cookie |
| `desktop` | a real WebSocket: room events, the fog-of-war map, and nine people folding into a crowd icon |
| `persistence` | a polite shutdown, a power cut, and winding the world back |
| `sandbox` | the outbound allowlist, and the absence of any way to touch the machine |

Set `GOM_KEEP_TEST_DIRS=1` to keep the scratch directories and read the server's
own log after a failure.

## Room art

Five public-domain and CC0 paintings and photographs ship in
`web/assets/backgrounds/`, and a room without a picture is randomly assigned one.
`cargo run --bin fetch-art` re-fetches them. Provenance for each is recorded in
`web/assets/backgrounds/CREDITS.md`; none of them carries an attribution
obligation, but knowing where a thing came from is worth more than the licence
requires.

## Known rough edge

A player who is `@boot`ed does not reliably see "You have been disconnected."
before their socket closes. They are disconnected, and everyone else in the room
is told correctly; it is the departing notice itself that can lose the race with
the close. This is a flush-ordering problem and is written down here rather than
papered over.

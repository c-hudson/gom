# GOM build progress

**NEXT:** 66.1 — whatever is asked for next. Phase 65 (coordinates and the tally) is page-side and world-side: the new binary brings the page, and Chess and Connect Four are brought up to date on load; Othello is not seeded, so `src/db/scripts/othello.gom` has to be put on the owner's Othello by hand (`@program`), or its board shows no letters and the old score line. Phase 60 (the Logout fix) is world-side only, as is Phase 59 (Chess); both come in with `@reload` or `kill -HUP`. Phase 59 is world-side only (`@reload`, or `kill -HUP`). Phase 58 is world-side and page-side only (`@reload`, or `kill -HUP`). Phase 57 bumps the gate–world protocol (v10) and teaches the gate SIGHUP: one last full stop and start, and from then on `kill -HUP` is the deploy. Phase 56 is world-side and page-side only (`@reload` brings it in — and from then on `@reload` keeps the music). Phases 53 and 55 change the gate's resend ring (no protocol bump): the live server needs a full stop and start, not `@reload`, for reactions, replies and the board. Phase 54 is world-side only: a binary copy and `@reload` bring in the Calendar. Phase 53 changes the gate's resend ring (no protocol bump): the live server needs a full stop and start, not `@reload`, for reactions and replies to survive a page reload. Phase 52 bumps the gate–world protocol (v9): the live server needs a full stop and start, not `@reload`. Phase 51 bumps the gate–world protocol (v8): the live server needs a full stop and start, not `@reload`. Phase 50 is world-side only: a binary copy and `@reload` bring it in. 49.2 changes the gate–world protocol (v7): the live server needs a full restart (not @reload) to get Server Settings, and then the world copies gom.toml into the database once. A restart or `@reload` brings in News and the bell. `web.public_url` set for terminal links.

> **Phases 0–15 complete.** 1091 tests green, no clippy warnings on any target.

The phase numbering below stops at 22; the steps went on past it and are
recorded in the commits and in the Notes. Phases 34 and 35 are written out
because they opened new ground rather than repairing old.

## How to resume

A fresh session picks up here. Read this file, then:

```sh
git log --oneline -5
cargo test
```

Start work at the **NEXT** pointer above. Nothing else needs reconstructing.

The full design lives at `~/.claude/plans/create-a-new-type-lexical-flute.md`.

### Rules applied at the end of every step

1. `cargo check` clean and `cargo test` green — never end a step on a broken tree.
   If a step cannot be finished, revert its partial work rather than committing a
   build that does not compile.
2. Commit as `step <N.M>: <deliverable>` — one commit per step.
3. Update this file: tick the box, move **NEXT**, and add a line under Notes for
   anything that deviated from the plan.

---

## Phase 0 — Foundation
- [x] 0.1 Cargo skeleton, config, logging, PROGRESS.md

## Phase 1 — Database core
- [x] 1.1 Object model — `Dbref`, `ObjType`, `FlagSet`, `Object`, serde round-trip
- [x] 1.2 Attribute registry — `AttrSpec`, per-type defaults, kinds, `INTERNAL`
- [x] 1.3 World store and the single mutation choke point
- [x] 1.4 Bootstrap `#0`/`#1`/`#2`; argon2 password hashing
- [x] 1.5 Grid — coordinates, `@dig` mechanics, `normalize_exit_aliases`

## Phase 2 — Commands and telnet
- [x] 2.1 Command dispatcher — builtin table, exit match, error
- [x] 2.2 Movement and `look`
- [x] 2.3 `say` / `pose` / `emote` / `whisper` / `who` with room broadcast
- [x] 2.4 `@dig` `@create` `@name` `@describe` `@destroy` `@link` `@set` (+ `@open`, `&attr`, `inventory`)
- [x] 2.5 Telnet listener — login banner, `connect`, `create`

## Phase 3 — Web GUI and port multiplexing
- [x] 3.1 `PeekStream` + mux — HTTP vs telnet on one port
- [x] 3.2 TLS + self-signed dev cert; peek-again inside TLS
- [x] 3.3 axum router, `POST /login`, session cookie, splash screen
- [x] 3.4 WebSocket protocol + `app.js` skeleton
- [x] 3.5 Desktop CSS grid; resizable, minimizable, non-closable text window
- [x] 3.6 Icon column + `room` payload
- [x] 3.7 Map panel — BFS, fog of war, edge direction buttons
- [x] 3.8 `fetch-art` binary, 5 vendored backgrounds, `CREDITS.md`

> Vertical slice complete after 3.8 — server usable by both telnet and browser.

## Phase 4 — Persistence
- [x] 4.1 `ChangeRecord` types; before/after capture in the mutation choke point
- [x] 4.2 Journal writer — header/records/footer, crc32, sha256, 10-minute flush
- [x] 4.3 Snapshot dump, `.manifest`, daily timer, dump on shutdown
- [x] 4.4 Loader — snapshot + journal replay, all six integrity checks
- [x] 4.5 `gom restore --to <rfc3339>` — forward replay and backward rewind

## Phase 5 — Permissions
- [x] 5.1 `Profile`, the six seeded profiles, assignment storage
- [x] 5.2 `perm::can` choke point, wired into every command
- [x] 5.3 `@profile`, `@netallow`, login whitelist/blacklist

## Phase 6 — GOMTalk language
- [x] 6.1 Lexer
- [x] 6.2 Parser + AST
- [x] 6.3 Compiler → bytecode
- [x] 6.4 VM — frames, stack, `put`/`get`/`if`/`repeat`/`exit`/`return`
- [x] 6.5 Scheduler — tick, `11 - priority` budgets, global cap, fairness
- [x] 6.6 Event dispatch + attaching code to an object
- [x] 6.7 Builtins — say/tell/move/attr access, `wait` off the run queue (+ `@ps`, `@kill`)

## Phase 7 — Scripted networking and GUI depth
- [x] 7.1 Outbound http/https, `Blocked` state, per-profile host allowlist
- [x] 7.2 Outbound telnet from scripts
- [x] 7.3 Double-click object detail windows
- [x] 7.4 Picture objects; owner-settable icon size
- [x] 7.5 Crowd icon — 4 least-idle stay individual, remainder collapse
- [x] 7.6 Shortcuts bar sourced from master room `#0`
- [x] 7.7 Prefs persistence to `_UI`
- [x] 7.8 Settings window generated from the attribute registry

## Phase 8 — Polish
- [x] 8.1 Help system from `AttrSpec` docs and the command table
- [x] 8.2 Remaining TinyMUSH-alike commands
- [x] 8.3 Standby replication feed
- [x] 8.4 Test broadening and README

## Phase 9 — Blobs
- [x] 9.1 Content-addressed blob store
- [x] 9.2 `PutBlob`/`PurgeBlob` in the journal, snapshot and standby
- [x] 9.3 `restore --out` copies the blobs it references

## Phase 10 — Upload, derive, serve
- [x] 10.1 Image pipeline: decode, re-encode, thumbnail, blur
- [x] 10.2 `POST /upload/:dbref`
- [x] 10.3 Moderation state and the pending quota
- [x] 10.4 `GET /picture/:dbref` — the blur boundary
- [x] 10.5 `@approve` and `@reject`
- [x] 10.6 Drag and drop in the browser

## Phase 11 — Panels: windows a script can open
- [x] 11.1 The `panel` protocol
- [x] 11.2 GOMTalk panel verbs
- [x] 11.3 Delivery and action routing
- [x] 11.4 A reusable window factory in the page
- [x] 11.5 Fire `on double_click`

## Phase 12 — The Admin shortcut and the gallery
- [x] 12.1 Per-viewer shortcuts and `VISIBLE_TO`
- [x] 12.2 The bar becomes a bare area
- [x] 12.3 Admin and Approval Gallery, written in GOMTalk

## Phase 13 — Windows that look like windows, and five themes
- [x] 13.1 Every colour becomes a token
- [x] 13.2 Window chrome: active state, minimise, resize, shadow
- [x] 13.3 Shortcut icons the size of icons
- [x] 13.4 The five themes
- [x] 13.5 Choosing one: `@theme`, the hello list, a control on the page

## Phase 14 — An arrangeable desktop
- [x] 14.1 The theme moves onto the character's own settings
- [x] 14.2 Every window drags, the map and the world window included
- [x] 14.3 Icons can be moved, and remember where they were put
- [x] 14.4 A right-click menu to arrange them

## Phase 15 — Objects decide what their window is
- [x] 15.1 `@teleport` moves you, and counts as arriving
- [x] 15.2 `VIEW`, and the eight windows
- [x] 15.3 A properties control in every window's title bar
- [x] 15.4 Admin becomes a folder
- [x] 15.5 Changing a password from your own window
- [x] 15.6 `enter` and `leave`
- [x] 15.7 Properties on a right-click, and a map that keeps its size

## Phase 16 — The front door
- [x] 16.1 A login page with the world behind it, a way in as a guest, and a
      way to make a character
- [x] 16.2 The backdrop is actually visible
- [x] 16.3 The properties control is only offered on what you control
- [x] 16.4 The map is one size, in the grid and out of it
- [x] 16.5 A Logout shortcut, and `quit` for everyone
- [x] 16.6 Properties means properties, and the script verb is `quit`
- [x] 16.7 The map at three quarters

## Phase 17 — Restarting the world without dropping anybody
- [x] 17.1 The protocol the gate and the world speak, and its frame codec
- [x] 17.2 A certificate found rather than configured, and re-read on demand
- [x] 17.3 The world's output becomes gate frames; the gate holds the sockets
- [x] 17.4 A telnet connection becomes a relay; the world holds the stage
- [x] 17.5 The cookies move to the gate
- [x] 17.6 A browser connection becomes a relay too
- [x] 17.7 The wire, driven from both ends
- [x] 17.8 The halves stop touching: everything crosses the wire
- [x] 17.9 Two processes: `gom` is the gate, `gom world --gate` is the world
- [x] 17.10 `@restart`
- [x] 17.11 `@restart` says when it finished, and what it loaded

## Phase 19 — Repairs
- [x] 19.1 Attributes added since a world was made now appear on it
- [x] 19.2 The ordinary player's upload, proved and documented
- [x] 19.3 `@reload`
- [x] 19.4 `@restart` actually restarted — it had been announcing and stopping
- [x] 19.5 Built-in profiles gain commands the server has added
- [x] 19.6 The binary to run is the one taken at startup
- [x] 19.7 A test pinning the direction of shortcut visibility
- [x] 19.8 An approved picture unblurs where you are standing
- [x] 19.9 Two windows: `who` lists both, and the room is told which happened
- [x] 19.10 A sleeper leaves the room, but not the world
- [x] 19.12 `go home`

## Phase 22 — Desktop repairs
- [x] 22.1 A menu opens above the windows, however many there have been
- [x] 22.2 A newly arrived icon takes a free slot rather than the corner
- [x] 22.3 Paths and views leave the settings table; room properties on the desktop; Aqua closes on the left

## Phase 21 — The picture editor asks which picture
- [x] 21.1 Saving puts the window away
- [x] 21.2 The framing numbers leave the settings table; a link replaces them
- [x] 21.3 A chooser: what you own, or something you name
- [x] 21.4 An administrator may list somebody else's

## Phase 20 — A picture at the top, and two small applications
- [x] 20.1 `ZOOM`, `FOCUS_X`, `FOCUS_Y`, and framing that travels
- [x] 20.2 The picture at the top of the properties window
- [x] 20.3 An editor is an event
- [x] 20.4 The picture editor, and changes the page makes quietly
- [x] 20.5a `POST /tokenise`, served by the gate
- [x] 20.5b The script editor, with colour, line numbers and saving
- [x] 20.6 Compile errors marked on the line they happened on
- [x] 20.7 The two applications, as objects you double-click

---

## Phase 34 — Keeping the database tidy
- [x] 34.1 Deferred upkeep: chores, withheld dbrefs, and the first two sweeps

## Phase 35 — The text window reads like a terminal
- [x] 35.1 ANSI colour drawn rather than printed; a palette per theme; emoji
- [x] 35.2 The world emits ANSI, and both clients render it
- [x] 35.3 More-mode, in the form a scrollback window can honestly offer
- [x] 35.4 Four rebindable keys, and `@bind`

## Phase 36 — A description written from the picture
- [x] 36.1 `@caption`, a local describer, and a draft the owner accepts
- [x] 36.2 A room shows the picture it wears, so it can be asked about too
- [x] 36.3 A model that is actually right, and a prompt that stops it inventing
- [x] 36.4 The picture is handed over by a name the other program can resolve

## Phase 37 — Trash, so nothing owned is orphaned
- [x] 37.1 A Trash character that inherits what a destroyed player owned

**The want.** Destroying a player leaves everything they owned pointing at a
dbref that no longer exists — and that dbref is recyclable, so a new character
landing on it inherits rights over a stranger's things (`perm::can` grants
everything to an owner, `src/perm/mod.rs:64`). The answer is a character called
Trash that owns them instead:

- **Created by the bootstrap**, and created at boot on worlds that predate it if
  it is not there — the same shape as `profile::seed` and
  `bootstrap::seed_admin_tools`, which already run on every start
  (`src/main.rs:1223-1249`).
- **Things** a destroyed player owned become Trash's *and move inside Trash*, so
  somebody can look through them and take back anything worth keeping.
- **Rooms and exits** become Trash's but stay where they are. A room cannot be
  carried anywhere, and an exit belongs to the room it stands in.
- **Trash can do nothing, and neither can what it owns.** It never connects,
  never runs a command, and a script on an object it owns does not run —
  `perm::may_run` judges a non-player actor by its owner's profiles
  (`src/perm/mod.rs:98`), so a profile granting nothing covers both at once.
- Similar in spirit to TinyMUSH's, and deliberately not the same.

**Why it is worth doing beyond the tidying.** Trash is a bootstrap object, so it
is indestructible and its dbref is never recycled. Moving ownership there does
not merely defer the dangling-owner problem — it ends it, because the owner a
thing ends up with is one that cannot be destroyed and cannot come back as
somebody else.

**Where it fits.** This is the chore the upkeep machinery in 34.1 was built for
and the first item on its follow-up list. Finding everything a destroyed player
owned is a walk of the whole store, so it is a new `Kind` — `Inherit` — raised
by `World::destroy`, withholding `PLAYER` until it is done. `World::owned_by`
(`src/db/world.rs:467`) is an index of exactly this, so the sweep may be able to
read it rather than walk; that wants checking, since the index is derived and
the chore may outlive the reload that rebuilds it.

**Open questions, to settle before building:**
- Which dbref. `MASTER`/`GOD`/`LIMBO` are 0/1/2 and the next is taken by a real
  object in every existing world, so Trash cannot simply be `#3` — it has to be
  created like any other object and found by name, or remembered in an
  attribute on the master room.
- Whether a moderator may empty it, and whether emptying means destroying what
  is in it — which would raise chores of its own.
- What happens to a thing inside Trash that somebody takes back: does it stay
  Trash-owned until re-owned, or does taking it claim it?
- Whether Trash appears in `WHO`, the object explorer, and a room's contents.
  It is a character, and every list that walks characters will find it.
- What `@destroy` on a *thing* does: this is about a destroyed player's
  belongings, and a destroyed thing has no belongings — so probably nothing,
  but it is worth saying so out loud.

## Phase 38 — Walking there, and describing it in your own voice
- [x] 38.1 Double-clicking the map walks you there, or says what stops you
- [x] 38.2 A description opens the way a description should
- [x] 38.3 A description arrives in the window instead of rebuilding it
- [x] 38.4 Exits have capitals, old ones included
- [x] 38.5 The pinned window fits the desktop; icons land on the lattice
- [x] 38.6 A settings list of what is actually set

## Phase 40 — The rest of what a destroyed object leaves behind
- [x] 40.1 Scripts stop with their object; a freed number comes back after a reload
- [x] 40.2 Bytes nothing points at are swept up
- [x] 40.3 A sound can be described, and a description is a picture's alt text
- [x] 40.5 The explorer's three checkmarks, and a tick that is not cut off
- [x] 40.6 The explorer's ticks are filters, and two of them mean both
- [x] 40.7 A wizard may ask for everything, which the gate had never let them
- [x] 40.8 An emoji picker on the command line
- [x] 40.9 The picker has a visible way out, and lands on the screen
- [x] 40.10 The picker follows its own size, and the flags are flags
- [x] 40.11 A panel shown again keeps the window it was already in
- [x] 40.12 A typed word reaches a thing on the bar, and inside a folder
- [x] 40.13 A portrait in a list is icon-sized, and the name has room
- [x] 40.14 The board is drawn the way each player answered the challenge
- [x] 40.15 A name is reached by any part of it, nearest part first
- [x] 40.16 A media window shows its own video, and wears it as its icon
- [x] 40.17 The four that won it are marked in the words as well
- [x] 40.18 The text window keeps its size when the desktop is replaced
- [x] 40.19 The pinned text window is placed the same way for everybody
- [—] 40.4 Bulk captioning — **cancelled.** Not wanted, and not to be picked up
  again: this line is here so that nobody reads an unticked box as work left to
  do. It was built and then withdrawn at the owner's word, which is the whole of
  why it is recorded at all rather than deleted. `@caption <container>=all`, the
  waiting line behind it, and the two siblings it came with — captioning on
  upload, and re-captioning a whole world — are all off the list.

## Phase 41 — Handing somebody a file
- [x] 41.1 A file dropped on a face is checked for viruses and offered
- [x] 41.2 Checked by a real clamd, and switched on here
- [x] 41.3 Nobody on only a terminal is sent a file, unless there is a link to send them

## Phase 42 — Taking back what you said
- [x] 42.1 Something said can be changed for ten minutes, and says it was

## Phase 43 — Doom in a room
- [x] 43.1 One copy of Doom per player, kept in step by whoever drives them
- [x] 43.2 The gate runs the game, and frames reach a page without the world
- [x] 43.3 A Doom in the room: start, join, watch, leave
- [x] 43.4 A window to play it in
- [x] 43.5 Sound effects, heard from where each player stands

## Phase 44 — Pictures that move
- [x] 44.1 Animated GIFs stay animated, in their windows and on their icons

## Phase 45 — Messages
- [x] 45.1 Letters that wait: the store, groups, @mail, and being told
- [x] 45.2 The Messages window
- [x] 45.3 Attachments, checked, and taken away after two weeks

## Phase 46 — Small things found in use
- [x] 46.1 Something dropped on a folder's icon goes into the folder

## Phase 47 — Locks, News and the Notifications bell
- [x] 47.1 TinyMUSH's locks, on everything, and obeyed where they apply
- [x] 47.2 News in the master room, announced once and remembered per person, and @news
- [x] 47.3 The Notifications bell counts letters and news for each person
- [x] 47.4 A click on the bell opens a bubble of what is new

## Phase 48 — A split screen for telnet players without a client
- [x] 48.1 `VISUAL` on splits a telnet window like clay's visual mode: wrap, More, the bar, an input line
- [x] 48.2 `server.telnet_port` opens a second port for straight telnet, greeted without a keypress

## Phase 49 — Server Settings, kept in the database and changed by God in the game
- [x] 49.1 A settings registry over `Config`; `#0/_SETTINGS` seeded once from gom.toml; the world runs on the overlay; dead settings obeyed or retired
- [x] 49.2 `ToGate::Settings` (protocol v7): the gate runs with the world's settings, read per connection; Doom and TLS reconfigured
- [x] 49.3 Admin → Server Settings, God's alone: review, save, a summary of what changed; `@config`; changes in the history log
- [x] 49.4 New settings: logins and accounts, speech, mail limits, history, news, notes
- [x] 49.5 Script limits obeyed, plus top speed, output lines and size
- [x] 49.6 Picture quality, banner cap, terminal limits, and snapshot retention
- [x] 49.7 Every seeded tool wears an icon: Fluent Emoji (MIT), with the bell and news drawn for GOM

## Phase 50 — Scripts at the speed of the machine
- [x] 50.1 The tick is work-conserving: slices go round in passes until the budget is spent
- [x] 50.2 `MAX_SENT` counts each script's own sends, not everybody's together
- [x] 50.3 A chain of `send`s is followed to its end within one run
- [x] 50.4 A click or typed word wakes the ticker instead of waiting out the interval
- [x] 50.5 Calls stop deep-copying chunks; handler lookup and the compile cache stop allocating

## Phase 51 — Banning the scanners
- [x] 51.1 `security.*` settings: ban length, patterns, whitelist with wildcards, learning
- [x] 51.2 `net::guard`: what reads as an attack, what reads as a probe worth learning, and what never does
- [x] 51.3 Protocol v8: the gate reports strikes, the world pushes the ban table
- [x] 51.4 Enforcement: banned addresses dropped at accept on every port; probes answered 404-and-close
- [x] 51.5 The durable table on #0, history entries, and learning that stores new patterns itself
- [x] 51.6 `@bans` list and pardon
- [x] 51.7 The whole story over real sockets in tests/bans.rs
- [x] 51.8 A Bans window in Admin: the table with checkmarks, Pardon for the ticked, the watched shapes

## Phase 52 — Internet radio in the Media Player
- [x] 52.1 A `radio <url> [name]` playlist line; the page is told a relay, never the station
- [x] 52.2 `ToGate::Radio` (protocol v9) and `keep_radio`: the gate learns which rooms are on air before anyone fetches
- [x] 52.3 A `[radio]` settings section; the world refuses when off or over the room cap
- [x] 52.4 The gate relay: vetting, one upstream per room fanned out, `/radio/<room>`
- [x] 52.5 Station search against Radio Browser, world-side; Add writes a line
- [x] 52.6 The window: a Find-a-station box, LIVE status, no seeking, reconnect on a drop
- [x] 52.7 tests/radio.rs: a real local station streamed to a page, cut off on leaving, stopped on stop

## Phase 53 — Reactions and replies on what is said
- [x] 53.1 Said lines kept a day (and no more than 2,000); ids seeded from the clock so `@reload` never repeats one
- [x] 53.2 The gate's reload replay gives back `said_edited` and `reacted` with their lines, in order
- [x] 53.3 `Cmd.reply_to` threaded into `deliver_said`; the quote goes to the replier and whoever heard the original
- [x] 53.4 `ClientMessage::React`: a toggle, tallied for every page that heard the line, announced to terminals on give only
- [x] 53.5 The page: `.line-text` so marks survive a repaint, hover tools, quick row + picker seam, chips, reply chip, thread marker
- [x] 53.6 README "Reacting and replying"; checked in two headless browsers and a terminal

## Phase 54 — A calendar: everybody's and your own
- [x] 54.1 `db::calendar`: one JSON attribute per holder, checked, capped, swept of last month; seen by event and time
- [x] 54.2 `@calendar`, `/add`, `/post`, `/remove`, `/rsvp`; in every profile but guest's own; posting is the tool's receive lock
- [x] 54.3 The Calendar seeded beside News with its icon; `VIEW=calendar`
- [x] 54.4 `ClientMessage::Calendar` → the window's view, sent afresh to every window the change concerns
- [x] 54.5 Reminders from the tick, once each; the bell counts what is due until the Calendar is opened; posts announced by a sweep
- [x] 54.6 The window: month grid, dots, the day picked, an add form, the week ahead; the bell row
- [x] 54.7 README "The Calendar"; checked in two headless browsers and a terminal, reminder and all

## Phase 55 — The live board
- [x] 55.1 The gate counts a `live` frame and lets it go: the resend ring never fills with a moving hand
- [x] 55.2 `net::board`: strokes in memory, checked and capped, written ten seconds after a change and before every journal flush
- [x] 55.3 `ClientMessage::Board`: open, stroke, partial, undo (your own), clear; in reach and past the use lock to draw, Write to clear
- [x] 55.4 `VIEW=board`; a Whiteboard seeded in Limbo beside the games, with its icon
- [x] 55.5 The window: a canvas with pointer capture, swatches, widths, eraser, undo, clear, save as picture; greyed when you leave the room
- [x] 55.6 README "The live board"; checked in two headless browsers, mouse and all

## Phase 56 — Arriving where something is playing
- [x] 56.1 A browser that refuses to start sound raises the media window and takes the next press or key anywhere as the gesture
- [x] 56.2 `follow_room_changes`: a teleport by somebody else, a script's `move`, a destroyed room — every arrival is told what is playing
- [x] 56.3 `_PLAYING` on the room, written when it changes and read back when a world starts: `@reload` keeps the music
- [x] 56.4 Terminals are told in words on logging in and arriving; README "Arriving where something is playing"

## Phase 57 — `kill -HUP` is `@reload`
- [x] 57.1 `ToWorld::Reload` (protocol v10); the gate's SIGHUP re-reads the certificate and passes the reload on; SIGUSR1 is the certificate alone
- [x] 57.2 The world listens for SIGHUP itself — the same checks and the same way down as `@reload`, never a death mid-journal
- [x] 57.3 Both copies of a `pkill -HUP gom` land on the world being replaced; asking twice sets one flag
- [x] 57.4 tests/restart.rs: HUP to the gate and HUP to the world each replace the world on the same socket; README updated

## Phase 58 — Taking entries out of a player's list
- [x] 58.1 `Radio { action: "remove", tracks }`: the ticked places, taken out of the player's text by whoever may tune; comments and blanks stay
- [x] 58.2 The window: a tick box on every entry written in the text, a Delete key beside the station search that counts the ticks and survives the redraw

## Phase 59 — Chess, in GOMTalk
- [x] 59.1 `Hub.script_faults`: a handler that dies is recorded, so a test of a script can fail on it
- [x] 59.2 `src/db/scripts/chess.gom` seeded beside Connect Four with its icon; a copy installed by hand is adopted by its marker
- [x] 59.3 The rules as functions over a hundred-word board: attacked, applymove, targets, legalfrom, anylegal; castling, en passant, promotion, check, mate, stalemate, fifty moves, material
- [x] 59.4 The window: pick up and put down, rings, last move, check, promotion buttons, resign asked twice, draw offers, watchers, black's board turned round; the same in words
- [x] 59.5 Twenty-five hub tests from set positions; the Opera Game typed in full; 425 random plies against an independent generator; three browsers
- [x] 59.6 A panel board sizes to the height it is given, so an 8×8 board fits on screen without scrolling (the glyphs sized to the cell); chess's status line shortened to match
- [x] 59.7 A refused move says why — the king into check, or a pinned piece — rather than quietly putting the piece back; `write_chess` wipes all game state so an adopted copy never opens on a dead board

## Phase 60 — Logout finishes one window, not all of them
- [x] 60.1 A script's `quit` carries the connection it was set off from (on the `Process`, beside `actor`), so the Logout icon ends the one window — like typing `quit` there — not every session

## Phase 61 — Erasing the board, and drawing straight lines
- [x] 61.1 *Erase* wipes the whole board for whoever may draw on it (and, as before, for whoever may change it, from anywhere); `may_save` now says who gets *Save as picture*
- [x] 61.2 A pen and a line on the board's tools: a line is a two-point stroke, its far end following the hand, redrawn once a frame and sent live like any stroke

## Phase 62 — Choosing from the Media Player's list
- [x] 62.1 The station search moves to the player's properties under *Music search*; Properties carries `may_tune`, and Add redraws them in place, scrolled where they were, with the results kept
- [x] 62.2 The playlist is a bordered box that scrolls when it must, shown for two entries or more; links are listed by their address, never by its tail
- [x] 62.3 A highlight per player: a click picks, the room's track is the highlight, Play plays it, Previous and Next walk it while stopped; kept in the browser so a reopened or reloaded window opens on it
- [x] 62.4 `sound` action `pick`: an entry picked while paused waits at its beginning, so the handle is about the highlighted entry
- [x] 62.5 An × box on each written entry for whoever may change the player, asked about first; the tick boxes and the Delete key are gone; `sound_rights.may_change`, and removal no longer needs the radio switched on
- [x] 62.6 The list is redrawn only when it changes, so a click is not lost to the four-a-second redraw while playing; checked in headless Chrome against real audio

## Phase 63 — Games say what is going on under the board, not in the title
- [x] 63.1 A `status` panel verb: up to four lines under the items and over the buttons, wrapped to the board's width (`contain: inline-size`) so they never widen the window
- [x] 63.2 Connect Four, Chess and Othello are titled with their names alone; who is playing, whose turn it is, check, a draw on offer and the result are status lines, and Chess's and Othello's read-outs above the board are gone
- [x] 63.3 Othello's source, rebuilt from the session that wrote it onto the owner's server, kept in `src/db/scripts/othello.gom` (not seeded) and compiled by the shipped-scripts test; a hub test plays it
- [x] 63.4 Checked in two headless browsers, and at 1400×950 down to 1366×420 with long names: every window fits, nothing scrolls, and the same lines unwrapped widen the window to 610px

## Phase 64 — A new binary's page reaches every browser
- [x] 64.1 Measured first, in headless Chrome against binaries A, B and C deployed the owner's way: a full restart then a login revalidates correctly; going back through history loads the page, shell and desktop from disk without asking, and the page then believed it was current and ran A against B indefinitely; a new shell or page left an open tab on the old desktop with only a line in the log
- [x] 64.2 Asset tags computed from the bytes at start-up, not written by `build.rs`
- [x] 64.3 The four page files say which version they are, stamped as they are served; the page is `no-store` and asks for the shell, desktop and stylesheet by version; the login page's stylesheet too
- [x] 64.4 The shell compares what it is running with `/version`, and acts on the first answer as well as later ones
- [x] 64.5 A new shell or page reloads the tab by itself — at once in the background, after three quiet seconds otherwise — carrying open windows, typed fields and the input line through `sessionStorage` to the existing `restore`; once per version, then a bar across the top
- [x] 64.6 A seeded tool skipped because its script was changed on the server says so in the log
- [x] 64.7 The same deploys again, 16 of 16: full restart, app-only swap, waits while typing then reloads, immediate in the background, windows and typing come back, loop guard and bar, history back runs the new version

## Phase 65 — Coordinates on the boards, and a score read at a glance
- [x] 65.1 `across` and `down` panel verbs: a board's edge labels, one to a column along the bottom and one to a row down the left, each a letter or a number (three characters at most, twenty-four to an edge)
- [x] 65.2 The page draws them in a narrow track of their own (`--panel-edge`), placed by hand so the squares stay the first children; a strip on one axis alone is balanced with padding so the cells stay square; ink chosen per ground colour
- [x] 65.3 Chess labels files and ranks the way each player sees them (h–a and 1–8 for black); Othello a–h and 1–8 with row 1 at the top; Connect Four numbers its columns and leaves the rows unnamed
- [x] 65.4 A `tally` panel verb: a piece in the board's colour with the count on it and the name beside it, up to eight; the page draws it under the board, round when the pieces are, the players well apart
- [x] 65.5 Othello's "Black: Ada 2 · White: Bob 2" status line is a tally of two discs; the turn stays a status line
- [x] 65.6 Checked in headless Chrome at desktop and phone sizes: labels legible and smaller than a piece, cells square, nothing scrolls

## Phase 39 — A calculator, written the way anybody could have written one
- [x] 39.1 Calculator, in GOMTalk, beside Connect Four
- [x] 39.2 Every picture in a window can be described, including the server's own
- [x] 39.3 Walking across the map says where you arrived
- [x] 39.4 `@assign` adds a profile; `@deassign` takes one away
- [x] 39.5 A square says what it is, and a panel has a read-out
- [x] 39.6 A pinned window shows no mark saying it can be sized
- [x] 39.7 Web addresses in the log can be clicked

## Phase 66 — Streams that do not skip
- [x] 66.1 Keeping in step never seeks a player that is buffering or seeking, nor within 8 s of its own last seek; the hard seek is at 3 s apart, not 0.5, and smaller gaps are closed at 3 % speed; a room whose own clock jumped is followed at once
- [x] 66.2 A ranged answer for something a media element plays (a sound, a transfer's view) carries at most 4 MiB (`MAX_SPAN`); downloads stay whole
- [x] 66.3 The radio relay hands a newcomer the last 256 KB the station played before the live feed, under one lock so the two meet exactly; 1024 chunks kept for a listener who falls behind, not 64
- [x] 66.4 A station that drops is no longer refused to every newcomer afterwards (`down` was never cleared), and one silent for 15 s is reconnected
- [x] 66.5 Checked in headless Chrome against the old build

## Phase 67 — Opening the Whiteboard opens it for everybody
- [x] 67.1 `open` on a board puts it up for everybody it reaches (its room, or everybody connected for one on every bar); their pages are told `show` and open it as a double-click would
- [x] 67.2 A page that opens a board because it was told to, or puts one back (a restart, a walk back in, a swapped-in desktop), says `ask`, which never puts it up
- [x] 67.3 Closing your own window is your answer for this showing: arriving, reconnecting and reloading do not push it at you again; opening it yourself takes the answer back
- [x] 67.4 Whoever put it up closing it, from any of their windows, or leaving the world, closes it for everybody (`hide`); a reload of theirs does not
- [x] 67.5 Arrivals while it is up have it opened: walking in, connecting, and a page drawn again from nothing
- [x] 67.6 `_BOARD_UP` keeps who put it up across a restart; a sweep takes it down 30 s after its opener has gone from the world
- [x] 67.7 Checked in two headless Chromes, 11 of 11, with a control page that never follows failing 5

## Phase 68 — Pages that refuse to be framed
- [x] 68.1 Every page the gate serves refuses to be framed (`frame-ancestors 'none'`, `X-Frame-Options: DENY`) and frames only https (`frame-src https:`, `object-src 'none'`); pictures, sounds and files are left alone

## Phase 69 — A shell's control keys in the typing box
- [x] 69.1 Ctrl+P and Ctrl+N walk the command history from anywhere in the box; Ctrl+U takes away everything before the cursor through the browser's editing, so Ctrl+Z undoes it; fixed rather than `@bind`able, and only with Ctrl alone (not Shift, Alt or Meta)
- [x] 69.2 Walking back keeps the line being written and walking forward past the newest command hands it back; ArrowDown at the bottom of the history no longer empties the box
- [x] 69.3 Checked in headless Chrome, 22 of 22 in a tab and 18 of 18 in an `--app` window, with control pages: Ctrl+P and Ctrl+U reach the page and preventDefault stops view-source; Ctrl+N and Ctrl+T never reach a tab's page and open a window whatever it does; in an app window Ctrl+N reaches the page and opens nothing

## Notes

- 0.1: Hand-rolled the argument parser rather than adding `clap` — the CLI surface
  is small (`--config`, `--check`, `--help`, `--version`) and `restore` in step 4.5
  will only add one subcommand.
- 0.1: Config uses struct-level `#[serde(default)]` plus `deny_unknown_fields`, so a
  partial `gom.toml` keeps every other default while a typo'd key is a hard error
  rather than a silently ignored setting.
- 0.1: Full dependency set resolved up front (Cargo.toml) so later phases hit no
  version surprises. `image` is only used by the `fetch-art` bin added in 3.8.
- 1.1: `Dbref` deliberately does *not* implement `Default` — the derived value
  would be `#0`, the master room, so a missing serde field would silently point
  at a real object. Optional references use `#[serde(default = "Dbref::nothing")]`.
- 1.1: Rooms keep `exits` in a list separate from `contents`, so movement and map
  building never have to filter. The 1.3 mutation choke point maintains both.
- 1.1: Attribute names are canonicalized to uppercase and held in a `BTreeMap`, so
  snapshot output is byte-for-byte reproducible — the journal integrity checks in
  phase 4 depend on that.
- 1.1: `src/db/mod.rs` carries a module-scoped `#![allow(dead_code)]` because the
  database is built bottom-up and nothing calls it yet. **Remove it in phase 2**
  once the command layer consumes the API.
- 1.2: `is_internal` refuses *any* underscore-prefixed name, registered or not.
  Checking only the registry would let someone invent `_ANYTHING` and sidestep
  the reserved-namespace rule. A test asserts the two markers never disagree.
- 1.2: Unregistered names without an underscore are free-form text on purpose —
  scripts need to invent their own attributes. The registry validates what it
  knows and stays out of the way otherwise.
- 1.2: `defaults_for` materializes every applicable attribute, empty ones
  included, so an object's full editable surface exists the moment it does.
  A test asserts every default passes its own kind's validation.
- 1.3: `World` lives in `src/db/world.rs`, not `mod.rs`. There is deliberately no
  public `get_mut`: phase 4 hangs the change journal off the mutator methods, so
  a mutation that bypassed them would never reach disk or a standby.
- 1.3: Destruction evacuates contents to the destroyed object's location when
  that is still a usable container, and to home-or-Limbo otherwise. One rule
  covers both cases in the spec — destroying a room sends everyone home, and
  destroying a box spills it into the room.
- 1.3: Destroying a room also removes exits *leading into* it, not just its own.
  A one-way door to nowhere is worse than no door. Stale `home` references
  pointing at the destroyed room are cleared rather than left dangling.
- 1.3: A `contents_and_location_never_disagree` test walks the whole store and
  checks every containment link in both directions after a mixed workload.
- 1.4: God's first-boot password comes from `GOM_GOD_PASSWORD` if set, otherwise
  the server generates one and logs it once. Kept out of argv so it never shows
  up in the process list. The generated alphabet omits 0/O and 1/l/I because
  that password gets read off a terminal and typed back by hand.
- 1.4: `bootstrap` panics on a non-empty world rather than returning an error —
  bootstrapping over existing data would allocate the wrong dbrefs and quietly
  produce a broken database. Loading an existing world is phase 4's job.
- 1.4: Limbo is created ABODE so any player may set their home there.
- 1.5: Coordinates are for layout, exits are for travel. The map draws from
  `_GX`/`_GY`/`_PLANE`; movement walks exits. Only `grid::set_coords` writes
  them, so `room_at` is needed once per dig and stays off the hot paths.
- 1.5: **The master room is off-grid** (`Coords::OFFGRID_PLANE`). It used to sit
  at (0,0,0) like any other room, which squatted on the origin, blocked digging
  from Limbo, and made `room_at` ambiguous. Digging from an off-grid room is now
  refused outright. Three regression tests cover this.
- 1.5: `normalize_exit_aliases` is a pure function so creation and renaming get
  the same answer. It only ever adds — the owner's own names and their ordering
  survive — and repeated renames do not accumulate duplicates.
- 1.5: `dig` unwinds the new room if linking fails, so a refusal leaves nothing
  behind; `link` checks both ends before creating either exit, so there is never
  a half link.
- 2.1: Commands never touch a socket. They address players by dbref through an
  `Output` buffer, and the session layer maps a dbref to whatever connections it
  currently has — so a player logged in by telnet *and* browser sees both.
- 2.1: `to_room` expands its recipient list at the moment of the call, not at
  delivery. Someone who walks in while a command is still running did not hear
  what was said before they arrived.
- 2.1: `dispatch` takes the command table as a parameter so tests can inject
  their own. `commands()` returns the real one, which grows through phase 2.
- 2.1: Builtins are matched before exits, so an exit named `jump` cannot shadow
  the `jump` command. Exits are matched against the *whole line*, so a
  multi-word exit name like `Oak Door` works as a command.
- 2.1: A command that fails still counts as having run — only a line matching
  nothing is `NotFound`. Movement announces the departure before the arrival, so
  a player watching both rooms never sees someone arrive before they left.
- 2.1: `_VISITED` (the map's fog of war) is written at move time through the
  internal attribute path, so a player cannot grant themselves a map of rooms
  they have never entered.
- 2.1: **Both `src/db/mod.rs` and `src/cmd/mod.rs` carry `#![allow(dead_code)]`.**
  Remove both in step 2.5, when the listener finally calls `dispatch` and the
  cascade of unused warnings resolves itself.
- 2.2: Cardinal directions are registered as *commands* even though naming an
  exit already walks you through one. Without that, `east` in a room with no
  east exit came back "I do not understand", when the direction is understood
  perfectly well and there is simply no way out.
- 2.2: That change made `Outcome::Moved` lie — a cardinal verb reported
  `Ran("north")`. Movement now records itself on `Ctx.moved` and the dispatcher
  reads it, so callers learn that the actor moved without caring whether they
  named an exit, typed a direction, or went `home`.
- 2.2: Name resolution tries **every** candidate exactly before trying any
  partially, rather than exact-then-partial per candidate. Otherwise a thing
  actually named `Lamp` would lose to a `Brass Lamp` that merely happened to be
  nearer. Partial matches are word-prefix only: `lamp` finds `Brass Lamp`, `amp`
  finds nothing.
- 2.2: A bare `7` stays a name — only an explicit `#7` is a dbref — or a thing
  called "7" could never be referred to.
- 2.2: `commands()` is assembled from per-module tables so verbs live beside
  their implementations. A debug assertion and a test both refuse duplicate
  verbs, since which one ran would otherwise depend on table order.
- 2.3: Connection state lives in `src/session.rs`, **not** in the database.
  Idle time changes on every keystroke and phase 4 journals every database
  change — persisting it would bury the change log in noise for something
  meaningless across a restart. `_IDLE_SINCE` remains as the stamp written at
  disconnect only.
- 2.3: A player may hold several connections at once (telnet *and* browser).
  `who` counts them once; idle time comes from their *least* idle connection,
  since someone typing in one window is not idle because another is quiet.
- 2.3: `Presence::by_idleness` breaks ties by dbref so the crowded-room icon
  ordering in step 7.5 never flickers between renders.
- 2.3: `Ctx.presence` is read-only. Connecting, disconnecting and marking
  activity belong to the session layer, which does them around the dispatch
  call rather than through it.
- 2.3: Whisper requires the target to be in the room — that is what
  distinguishes it from `page`, which crosses the world and honours HAVEN.
- 2.3: **`src/session.rs` also carries `#![allow(dead_code)]`** — remove all
  three (db, cmd, session) in step 2.5.
- 2.4: `cmd::controls` is the whole permission model until phase 5 — God may
  change anything, everyone may change what they own. Every building command
  already routes through it, so phase 5 replaces one function body and no
  command changes.
- 2.4: Added `@open` beyond the planned list. Without it two rooms that already
  exist can never be joined: `@dig` always makes a *new* room, and `@link` needs
  an exit to already be there.
- 2.4: `&<attr> <object>=<value>` is TinyMUSH's attribute shorthand, handled as
  a dispatcher prefix alongside `"`, `:` and `;`. `@set obj/attr=value` is the
  spelled-out equivalent.
- 2.4: `@name` on a grid exit goes through `grid::rename_exit`, never through
  `world::set_name` directly, so renaming can never strand an exit that no
  longer answers to its direction.
- 2.4: `split_names` treats the first segment as the name **even when empty**.
  It previously filtered empties first, so `@name Lamp=;alias` silently promoted
  `alias` into the name slot. Caught by its own test.
- 2.4: Setting a home requires the room to be yours or flagged ABODE — otherwise
  anyone could take up residence in a private study.
- 2.5: `Hub` holds the world, presence and output channels under **one** lock.
  That is what makes a command's effects and its output atomic — nobody can
  connect, move or speak between a command changing the world and its results
  going out. Nothing awaits while the lock is held.
- 2.5: Output goes through an unbounded channel per connection, so a slow client
  can never stall a command: the hub sends and moves on.
- 2.5: A wrong password and an unknown character give the *identical* message,
  so the login prompt cannot be used to enumerate who exists.
- 2.5: Telnet negotiation (IAC) is stripped before the bytes are read as UTF-8 —
  those sequences are not valid UTF-8, so `read_line` would fail on them.
  Options are dropped rather than answered: GOM needs nothing agreed.
- 2.5: An overlong line with no newline is discarded rather than buffered, so a
  client that never sends a newline cannot exhaust memory.
- 2.5: A pre-login connection gets a reserved session id belonging to no player,
  so the banner and error messages have somewhere to go.
- 2.5: **All three `#![allow(dead_code)]` removed.** What remained was real, so
  each deferred item now carries its own `#[allow(dead_code)]` naming the step
  that consumes it — the annotation deletes itself when that step lands.
- 3.1: **Silence means telnet.** A browser sends its request line and a TLS
  client its ClientHello the moment they connect, but a person at a raw telnet
  prompt sends nothing until they type — and cannot know what to type until the
  banner arrives. Classification therefore waits only `protocol_detect_ms`
  (250 by default) and treats a quiet connection as a person.
- 3.1: HTTP methods are matched *with* their trailing space, so someone typing
  `GETting up` at the login prompt is not mistaken for a browser. A bare `GET`
  with nothing after it is undecided, not HTTP.
- 3.1: The socket is split *before* classification, so only the reading half is
  ever wrapped and the writing half stays a plain socket. `PeekStream` frees its
  replay buffer once drained rather than holding a connection's opening bytes
  for its whole life.
- 3.1: `serve_listener` takes an already-bound listener so tests can use port 0
  and drive a real socket. Four end-to-end tests cover both protocols on one
  port, including a request split across the classification boundary.
- 3.1: The HTTP branch answers with a placeholder page rather than being a hole
  waiting two steps to be filled; step 3.3 replaces it with the real router.
- 3.2: TLS is not a protocol here, it is a *wrapper* around one. After the
  handshake the contents are classified all over again, so telnet-over-TLS and
  HTTPS both work. TLS within TLS cannot arise: the inner branch dispatches to
  the handlers, never back to `serve`.
- 3.2: The handshake needs both socket halves rejoined, and it *begins with the
  very bytes classification consumed* — so `PeekStream::into_parts` hands the
  ClientHello back before the halves are reunited. Dropping it would leave
  nothing to shake.
- 3.2: `serve_telnet` and `serve_http` are generic over reader and writer, so
  the same code serves a plain socket and a TLS stream.
- 3.2: The acceptor is built once at startup, so a certificate problem stops the
  server then rather than surprising the first person to connect over TLS.
- 3.2: A generated certificate is written to disk and reused on the next start —
  a fresh one each restart would undo whatever trust an operator had granted.
  The key is created 0600 rather than fixed up afterwards.
- 3.3: HTTP is driven through hyper's `serve_connection` rather than
  `axum::serve`, because this connection has *already been read from* — the
  bytes that identified it as HTTP are being replayed from the `PeekStream`.
- 3.3: `Secure` is set on the login cookie only over TLS. A browser silently
  discards a `Secure` cookie sent over plain HTTP, which would make logging in
  appear to work and then immediately forget you. The connection carries a
  `secure` flag into the router state for exactly this.
- 3.3: Browser sessions (`Hub.web`) are kept apart from `Presence`. Holding a
  cookie means you may open a socket; presence means you are actually in the
  world. A tab left open overnight has the first and not the second.
- 3.3: `safe_path` **refuses** rather than resolves. Every `..`, `.` and root
  component is rejected outright, since resolving is where traversal bugs live.
  It strips exactly *one* leading slash: stripping all of them would quietly
  turn `//etc/passwd` into the relative `etc/passwd`.
- 3.3: A refused web login gives the same message as a refused telnet one and
  records the same `_FAILED_LOGINS` bookkeeping.
- 3.3: `web.root` is relative to the working directory, so the server now warns
  at startup when it does not exist — otherwise starting from the wrong
  directory shows up only as mysterious 404s in a browser.
- 3.4: The output channel now carries a `Wire` enum — `Text` for what telnet
  would print, `Event` for structured state only a desktop can draw. A telnet
  connection drops events at the pump. Introduced now rather than in 3.6 so the
  room and map payloads have somewhere to go without reworking delivery.
- 3.4: The cookie is checked **before** the upgrade, so an unauthenticated
  socket is never opened at all rather than opened and then policed.
- 3.4: A browser command goes through `Hub::run_command` — the same dispatcher,
  the same command table, the same world lock as telnet. There are no GUI-only
  commands, so a player moving between a terminal and a browser finds the world
  behaving identically.
- 3.4: A malformed frame is answered with an `error` message rather than
  dropped: it is the page's bug, not the player's, and silence makes it
  invisible. The socket stays usable afterwards.
- 3.4: `app.js` reconnects with exponential backoff (500 ms doubling to 15 s),
  so a server that is down is not hammered by every tab left open. It only
  auto-scrolls when already at the bottom, so reading back through the log is
  not interrupted by someone else speaking.
- 3.4: Unknown message types are ignored by the page, so an older tab never
  breaks against a newer server.
- 3.5: The grid has **four** rows, not three. The empty row between the
  shortcuts and the text window is deliberate — it is where the room shows
  through, and it absorbs whatever height the text window is not using, which
  is what makes the window resizable without the layout fighting back.
- 3.5: The window's bottom and right edges are pinned by the layout, so it
  grows *up and to the left*. That is why the resize grip is at the **top-left**
  corner: dragging away from the corner makes the window bigger.
- 3.5: Geometry is kept in `localStorage`, so it is per browser. Step 7.7 moves
  it onto the character (`_UI`) so it follows a player between machines, and
  this becomes the fallback for a viewer without one. Every storage access is
  wrapped — a private window or blocked storage just forgets rather than erroring.
- 3.5: The grip is focusable and takes arrow keys, so the window can be resized
  without a pointer.
- 3.5: **No screenshot.** Headless Firefox cannot map a framebuffer in this
  environment (`RenderCompositorSWGL failed`) and there is no xvfb, so the
  layout is verified structurally instead: seven tests read the files the server
  actually serves and assert the grid rows, the panel set, cover-fit background,
  and the absence of any close affordance. Worth an eyeball in a real browser.
- 3.6: Room views are **pushed only when they change**, compared by hash per
  session. One rule then covers movement, arrivals, departures, renames and
  objects being made or destroyed — no command has to remember to announce what
  it touched. A room full of people talking produces no view traffic at all,
  which a test pins down.
- 3.6: `room_view` applies the same visibility rules as `look`: a DARK room
  keeps its contents to itself, a DARK object is never listed. A graphical
  client must not be able to see what a terminal cannot.
- 3.6: **A disconnected character does not leave the room.** Their body stays
  where it was, so the icon stays and is dimmed rather than removed. This was
  caught by a test asserting the opposite; `room_view` now takes `Presence` so
  it can tell awake from asleep.
- 3.6: The viewer gets their own icon, flagged `is_self`, so a crowded room in
  step 7.5 can never fold you away from yourself.
- 3.6: An owner-set `ICON_SIZE` applies to the icon art, not its label, so a
  long name cannot push the column about.
- 3.7: The map is drawn from **grid coordinates, not a BFS over exits** (the
  plan said BFS). Coordinates place rooms where they actually are; a walk over
  exits would place them by path length and could draw two rooms on one square.
  Exits are still what the *buttons* come from.
- 3.7: A room you have never entered is **absent**, not greyed out — its door
  can be in plain sight from where you stand and it still does not appear. The
  square underfoot is always drawn, since you can hardly be somewhere you have
  not been.
- 3.7: Cells are sorted before serializing so two identical maps hash
  identically; without that the change detection would resend the map forever.
- 3.7: A direction with no exit gets **no button at all**, rather than a
  disabled one — there is nothing there to press.
- 3.7: `last_view` is keyed by (session, kind) so the room and the map are
  compared independently; moving redraws both, but speaking redraws neither.
- 3.8: `cargo run --bin fetch-art` fetches the five backgrounds from the Met's
  Open Access API and Wikimedia Commons, **verifying each is public domain
  before saving it** and refusing anything with attribution or share-alike
  terms. Results are committed, so a running server never depends on a museum
  being reachable.
- 3.8: A room's scene is chosen from **its dbref, not at random**. A random
  choice would silently redecorate the whole world every time a snapshot was
  reloaded. Consecutive dbrefs get different scenes, so neighbours differ.
- 3.8: Commons metadata needed cleaning: names arrive wrapped in a link *and*
  repeated as bare text ("Unknown authorUnknown author"), and dates carry a
  trailing Wikidata qualifier. `undouble` and `trim_qualifier` handle both.
- 3.8: **`reqwest` had silently vanished from `Cargo.toml`.** The original
  `cargo add` used `rustls-tls`, which reqwest 0.13 renamed to `rustls`; the
  add failed and wrote nothing. It is back, with the right feature name.
- 3.8: A test asserts every scene in `SCENES` exists on disk and is credited in
  `CREDITS.md`, so the list and the files cannot drift apart.
- 4.1: Records are produced at the level of the world's **primitives**, not
  commands. Destroying a room does not record one "room destroyed" event: it
  records each person sent home, each door removed, then the room. Replaying
  that forward rebuilds it exactly; unwinding it in reverse puts everyone back
  where they were standing.
- 4.1: Undo is expressed as `Op::inverse()` fed through the *same* `apply`, so
  forward replay and backward rewind cannot disagree about what a change meant.
- 4.1: A `Create` record keeps the **whole object**, not its name and type.
  Recreating from scratch would stamp it with the replay's timestamp, so a
  rebuilt world would not match the original. A test pins this down.
- 4.1: **Bug found: destroying a room stranded anyone who called it home.**
  `home_or_limbo` returned the room being destroyed, since it still existed at
  evacuation time, so they were "moved" nowhere and left standing in a room
  that no longer existed. Homes pointing at the room are now cleared *before*
  anyone is evacuated.
- 4.1: **Contents are kept in dbref order**, not order of arrival. A rewind
  restores things in reverse, so insertion order was not reproducible and a
  rebuilt world would not serialize identically to the original.
- 4.1: A change that changes nothing is not recorded, which saves every caller
  from having to check.
- 4.2: A quiet ten minutes writes **no file at all**, so a gap in the sequence
  always means something is missing rather than that nothing happened.
- 4.2: Files are written to a `.part` name and renamed into place, so a reader
  never opens one that is still being written. A half-written file would fail
  its footer check, but never seeing one is better than detecting it.
- 4.2: `Journal::open` continues the existing chain rather than starting a new
  one, so a restart does not break the very link a standby uses to check.
- 4.2: A record's CRC is taken over its canonical serialization; serialization
  is deterministic (fields in declaration order, attributes in a sorted map), so
  a record read back and re-serialized checksums identically.
- 4.2: If a journal write fails the changes are **not** pushed back onto the
  pending list — they are already applied in memory, and reinserting them would
  reorder them against whatever happened during the write. Losing them from the
  journal is bad; corrupting the order of the log is worse.
- 4.2: `Hub::run_command` sets the world's actor, so the log says who did each
  thing, not merely what was done. A clean shutdown flushes before exiting.
- 4.3: A reloaded world **resumes its sequence numbering** where the dump left
  off. Restarting at 1 would give two different changes the same number, and a
  standby would have no way to tell them apart.
- 4.3: The manifest is written **after** the dump, so a dump without one is one
  that was interrupted — `latest` passes over it. `latest` also chooses by LSN
  rather than by filename, since a clock that stepped backwards would otherwise
  pick the wrong file.
- 4.3: The digest is checked *before* parsing, so an altered file is reported as
  altered rather than as whatever nonsense it happens to parse into.
- 4.3: **Bug found: the shutdown snapshot never ran under `pkill`.** Only SIGINT
  was handled, but every service manager sends SIGTERM — so the shutdown flush
  and final dump were skipped in exactly the case that matters. Both signals are
  handled now, and the log names which one arrived.
- 4.3: On shutdown the journal is flushed *before* the dump, so that even if the
  dump fails there is still a complete change log.
- 4.4: All six failures are detected and each names **exactly** what is missing:
  "change file 2 is missing: the sequence jumps from 1 to 3", "changes are
  missing: the log jumps from 12 to 15, losing 2 change(s)". "The journal is
  corrupt" is no help to whoever has to choose a backup.
- 4.4: Four checks are properties of one file (no footer, short count, bad CRC,
  LSN hole) and two are properties of the chain (missing file, broken link), so
  they live in `read_file` and `read_chain` respectively.
- 4.4: **A failed load is fatal.** Falling back to a fresh world would look like
  it worked and then overwrite the very files someone needs to recover from.
- 4.4: A world can be rebuilt from the change log **alone**, with no snapshot at
  all, because the bootstrap is itself recorded. A test covers that path.
- 4.4: Changes the snapshot already contains are skipped rather than applied a
  second time.
- 4.5: Two ways back, chosen automatically. **Forward** from the newest dump at
  or before the moment — preferred, since it depends only on what was written
  down. **Backward** from the earliest dump after it, undoing changes newest
  first through `Op::inverse` — the way back once old dumps have been pruned and
  nothing early enough survives. A test asserts the two agree object for object.
- 4.5: `restore` is a **dry run by default**. `--out` never writes into the live
  database and refuses if asked to: rewinding in place would destroy the very
  changes an operator might discover they wanted after all.
- 4.5: It prints the span of time the change files cover, so an operator can see
  which moments are reachable rather than guessing at a timestamp.
- 4.5: The subcommand is recognized wherever it appears, so `gom -c world.toml
  restore` and `gom restore -c world.toml` both work. `--to` without `restore`
  is an error rather than a silently ignored flag.
- 5.1: Profiles are stored **in the world**, as `_PROFILE_<NAME>` attributes on
  the master room. They are therefore journalled, snapshotted and restored
  exactly like everything else, with no persistence path of their own.
- 5.1: Rights are the **union** across a character's profiles, so adding one
  only ever grants and never takes away. `Scope` is ordered so `widest` is just
  `max`.
- 5.1: `seed` runs at **every** start, not only at bootstrap, so a world made
  before a profile existed gains it rather than quietly lacking it. Existing
  profiles are never replaced.
- 5.1: A **guest cannot write even its own things** — a guest character is
  shared and recycled, so what one guest changed the next would inherit.
- 5.1: An **admin cannot change what God owns**. An admin who could rewrite God
  could make themselves God, and the distinction would be a formality.
- 5.1: A deleted profile grants its former holders nothing; the name stays
  written on them but resolves to no permissions.
- 5.1: A login **deny always beats an allow** — a blacklist an allow entry could
  override would not be a blacklist.
- 5.2: Three rules underlie everything: **God is bound by nothing** (checked
  first, short-circuits); **everyone may change what they own** (a floor, not a
  scope — no profile lowers it); **rights are the union across profiles**.
- 5.2: A **contradiction in the spec had to be settled.** "Every person should
  be able to modify their own objects" against "a guest may only talk and move".
  Resolved in favour of the floor: a guest's scope is `Own` like everyone's, and
  what keeps them harmless is the *command list* — with no way to create
  anything, a guest owns nothing for the permission to apply to.
- 5.2: `may_run` is a separate question from `can`. Whether a command exists
  *for you* is not the same as what you may point it at, and asking before the
  handler runs means a refusal never half-happens.
- 5.2: Command permission is matched on a command's **canonical name**, not the
  alias typed, or a profile would have to list every spelling of every verb.
- 5.2: Destroying is its own permission, so a profile can allow changing
  something without allowing its removal.
- 5.2: A script is governed by **its owner's** profiles, which is what step 7.1
  will lean on when scripts start reaching outside.
- 5.3: **Only God reaches these, and that is checked against identity, not
  permissions.** A profile that granted `@profile` would be a profile granting
  the power to grant itself anything — so an admin, who may run every *command*,
  is still refused.
- 5.3: `@profile <name>/<field>=<value>` mirrors `@set <obj>/<attr>=<value>`, so
  there is one shape to learn. No `/switches` anywhere, per the design.
- 5.3: A new profile grants **nothing** rather than copying `player`. A starting
  point that quietly granted things is a poor one.
- 5.3: The host check happens **after** the password, so a wrong guess from an
  allowed host and a right one from a refused host cannot be told apart by the
  prompt — that distinction belongs in the log, not to the person guessing.
- 5.3: **God can always get in**, whatever the login lists say. Otherwise a
  mistake in a profile could lock a world's owner out of their own world with no
  way back.
- 5.3: Character *creation* is governed by the `player` profile's login lists,
  since a stranger at the prompt holds no profile of their own to ask.
- 6.1: **There are no reserved words.** `count`, `name`, even `end` are ordinary
  words to the lexer; the parser decides when a word is doing a keyword's job.
  A script can then call a variable whatever makes sense in its own world.
- 6.1: Line endings are significant — a statement ends at the end of a line —
  but several in a row end only one, so blank lines are free for the reader. A
  line is continued with a trailing backslash.
- 6.1: A quotation that is never closed ends at the **end of its line**, so one
  missing quote spoils one line rather than everything after it.
- 6.1: A full stop is punctuation, never part of a word or a number. GOMTalk
  says `the name of the actor`, never `actor.name`, so nothing is lost and
  `wait 2.` reads as a sentence rather than a broken number.
- 6.1: An unknown escape keeps both characters, so `"C:\Users"` does not
  silently lose its slashes.
- 6.1: `src/lang/mod.rs` carries `#![allow(dead_code)]` until step 6.6 makes the
  whole stack reachable from a command.
- 6.2: The grammar is deliberately shallow. A statement is **a verb and its
  arguments** unless it starts with one of eleven structural words. What verbs
  exist is a question for the VM, not the grammar — so a world can add commands
  without touching the parser, and errors are about spelling rather than syntax.
- 6.2: **Two expressions side by side are two arguments**, with commas allowed
  but never required. That is what lets `tell the actor "hi"` read as written.
- 6.2: `get` has two shapes, told apart by argument count: `get the name of me`
  fetches a value, `get http "https://…"` runs a verb for its answer. Both were
  in the design, and one rule covers them.
- 6.2: `end arrive` must **not** quietly close an `if`. `end_block` refuses a
  mismatched name and says "is this if missing its end?", so the real mistake is
  reported where it happened rather than pages later.
- 6.2: `else if` reads as an `if` nested in the `else`, which is what it means,
  and so needs only one `end if` at the bottom.
- 6.2: A trailing full stop is forgiven — a person writing English will
  sometimes end a line with one, and refusing it would be pedantry.
- 6.2: Every sample from the design parses, and the tests assert the exact tree.
- 6.3: The whole reason to compile at all is that **the scheduler must be able
  to stop a script between any two instructions** and pick it up later. That is
  easy when "where it got to" is a single number and awkward when it is a
  position in a tree.
- 6.3: Every statement emits a `Statement` marker, because the budget is counted
  in **statements** — the unit a person writing one can see. A budget measured
  in anything else would be unpredictable to the author.
- 6.3: `repeat until X` compiles as `repeat while not X`, so the VM needs only
  one kind of conditional jump.
- 6.3: `repeat with i = 1 to n` works out its limit **once**, or changing what
  the limit was computed from partway through would move the finishing line.
- 6.3: Hidden loop variables are named with a space (`repeat counter`), so no
  variable a script could write can collide with them.
- 6.3: A handler always ends with `return-nothing` whether or not the author
  said so, so the VM can never run off the end.
- 6.3: A test walks every jump in every loop and branch shape, asserting none
  points past the end and none was left unpatched.
- 6.4: The VM is built to be **interrupted**. It runs for a budget of statements
  and stops wherever it is, keeping everything needed to carry on in one struct.
  A test runs an endless loop and asserts it yields rather than holding the
  world — which is the whole point of the design.
- 6.4: The VM knows nothing about the world. Verbs, properties and words like
  `me` all go through a `Host` trait, so the machine is tested with no world at
  all and step 6.7 supplies the real one.
- 6.4: **Bug found: every statement reported the handler's first line.** The AST
  did not carry lines, so `self.line` never advanced. Statements now travel with
  their line — which matters most in a language aimed at people who will need to
  be told *where* something went wrong.
- 6.4: **Bug found: `not` bound too tightly.** `not a is b` compiled as
  `(not a) is b`. It now binds looser than comparison, so it means what it reads.
- 6.4: A script's own functions win over the world's, or a world adding a
  function could silently change what an existing script does.
- 6.4: Extra arguments to a handler are discarded rather than refused, so a
  world can add information to an event without breaking older scripts.
- 6.4: A failed script's frames are cleared, so a later slice cannot carry on
  from a state that no longer makes sense.
- 6.5: The fairness test the plan asks for passes: a **slowest-priority hot loop
  beside a fastest-priority script** starves nobody. Each gets one slice per
  tick, sized `11 - priority`, and the queue rotates as it goes.
- 6.5: A tick is **bounded in total**, not only per script. Without that, a
  thousand ready scripts would make one tick take a thousand slices and the
  world would stutter however small each slice is. Whoever is passed over keeps
  their place at the *front* of the next tick.
- 6.5: **`repeat` is itself a statement**, so the first tick of a loop does one
  turn fewer than the ticks after it. Surprising until stated; a test pins it.
- 6.5: A sleeping script costs nothing until it is due — a `tick` over a
  not-yet-due script reports zero slices and zero statements.
- 6.5: `wait` is a verb like any other. Rather than give the VM a special case
  for one word, the host says afterwards that a pause was asked for and the VM
  parks wherever it happens to be.
- 6.5: `Host::enter` is called before each slice, because one host serves every
  script and each needs `me` to mean its own object.
- 6.6: A script lives in an ordinary `SCRIPT` attribute, so it is journalled,
  snapshotted and restored like everything else a builder writes — no separate
  storage, and `gom restore` winds scripts back with the rest of the world.
- 6.6: Compiled programs are cached by object **and by source**, so editing a
  script takes effect at once and nobody is left running yesterday's version. A
  script that will not compile is not cached as broken, so fixing it and trying
  again does not hit a stale failure.
- 6.6: A script's priority comes from its **owner's** profile, not the actor's.
  A script is its owner's work however it was set off, and should cost them
  their own share of the machine.
- 6.6: A script runs **as its owner**. Otherwise leaving a scripted object lying
  about would be a way to borrow the powers of whoever touched it. A test sets
  off Alice's script as God and confirms it still cannot touch God's things.
- 6.6: **Bug found: a room's script spoke into nothing.** `here` was the
  object's *location*, which for a room is nothing at all. A room is its own
  place, so `here` now resolves to the room itself.
- 6.6: Verbs ignore arguments that carry nothing, which is how `wait 2 seconds`
  and `move me to here` read as English without `to` and `seconds` becoming
  reserved words by another name.
- 6.6: Whoever caused an event is not offered it, or a talking room would answer
  its own answer forever. A test pins that down.
- 6.6: **Known gap for later:** a script that says something in an endless loop
  floods everyone in the room. The *scheduler* is bounded, but output is not —
  worth a per-tick output cap in phase 8.
- 6.7: Sleeping scripts are kept in **their own list, sorted by wake time**, so
  a thousand of them cost nothing: a tick looks at the front, and if that one is
  not due, none are. They are still findable, killable, and still count against
  their object's queue.
- 6.7: **`set` could not also be a verb** — the parser always read it as the
  statement. Rather than rename it, `put` learned to write a property:
  `put "mossy" into the desc of me`, which is HyperTalk's own idiom and reads
  better than a `set` verb would have.
- 6.7: Added `@ps` and `@kill` beyond the planned list. The previous step turned
  up a script that floods a room forever; **a script nobody can stop is a script
  that owns the world**, so being able to see and end one is not optional.
  `@ps` shows only what you control, and `@kill` refuses anything else.
- 6.7: A command may *read* the scheduler but not change it. `@kill` records a
  request on the context and the hub acts on it, so the queue is only ever
  altered in one place.
- 6.7: New functions count the way a person does — `word(2, "a b c")` is `"b"`,
  and `random(6)` gives 1 to 6 like a die rather than 0 to 5 like an array.
- 6.7: **Still outstanding:** a script's *output* is unbounded even though its
  statements are not. A per-tick output cap belongs in phase 8.
- 7.1: A script asking for a page is **parked off the run queue entirely** until
  an answer comes back, so a far end that takes ten seconds costs the world
  nothing. The scheduler now holds three sets: running, sleeping, and blocked.
- 7.1: The allowlist is checked on the host named in the URL, **before anything
  is sent** — and **redirects are not followed at all**, because a redirect is
  the easiest way to be sent somewhere the allowlist never saw.
- 7.1: A URL carrying credentials is refused outright. `evil.com@trusted.net`
  reads as trusted.net to a person and as something else to a parser, and a
  permission check must never turn on that kind of subtlety.
- 7.1: A refusal **names the host and says how to be allowed**
  (`@netallow <profile>=example.com`), since the owner is the one who must ask.
- 7.1: A failure from outside lands in `it` as text rather than stopping the
  script, so a script can notice and say something sensible.
- 7.1: An answer arriving for a script that was killed while the far end was
  thinking is dropped quietly — that is not an error.
- 7.1: Replies are capped twice: by `Content-Length` before reading, and by
  length after, for a reply that never said how long it was.
- **Housekeeping:** several `PROGRESS.md` updates were written as exact-string
  replacements and one failed silently, leaving the NEXT pointer stale for two
  steps. Update it by pattern, and check `grep NEXT PROGRESS.md` after editing.
- 7.2: A telnet exchange is **one question and its answer**, not a lasting
  conversation. A script holding a connection open would need somewhere to keep
  it and some way to be told when it broke, and neither is worth the
  complication for what this is actually for: asking another server something.
- 7.2: Reading stops at the first of three things — the far end closing, the
  size cap, or a **lull**. The lull matters most: a server that answers and then
  waits for more would otherwise hold the script for the whole timeout.
- 7.2: A telnet address is **not a URL**. `address_of` refuses `https://`,
  paths and credentials outright, rather than pretending a scheme in front of a
  socket means anything.
- 7.2: The same allowlist governs both, because it is the same question — which
  machines may this world's scripts talk to. A profile naming `example.com`
  allows a page and a socket alike.
- 7.2: Telnet negotiation is stripped from what comes back, reusing the same
  filter the server's own listener uses. A script should not have to know that
  IAC exists.
- 7.3: A detail window shows an object's name, kind, owner, description, what it
  is holding and its attributes. **Server-maintained attributes are never
  listed** — they are not a viewer's business, and showing them read-only would
  only invite the question of why they cannot be changed.
- 7.3: What you do not own is **shown but not offered for changing**: an
  object's name and description are public in a way its settings are not.
- 7.3: Unlike the text window, detail windows **can** be closed — they are
  things you went to look at, not the way the world speaks to you. One window
  per object, so opening the same thing twice brings it forward rather than
  stacking copies.
- 7.3: Opening something you cannot see gives an error rather than an empty
  window, which would leave a person wondering whether it had worked.
- 7.3: A container's contents are openable in turn, so a box can be looked into.
- 7.3: Windows are dragged by their bar and kept on screen — one dragged off the
  edge is one lost.
- 7.4: A picture object with no icon of its own **uses its picture as its
  icon**, scaled down by the page. Doing it in the browser rather than on the
  server means no second copy of every image to keep, invalidate and serve. An
  owner who wants a different icon may still say so.
- 7.4: `@picture <object>=<image>` sets both halves of what that means — the
  image and the flag — so nobody has to know it takes two attributes to say one
  thing. `@picture <object>=` takes it back down.
- 7.4: `@iconsize` goes through the attribute registry, which already knows the
  bounds a desktop can show (16–512). Without them one object could fill the
  icon column and hide everything else.
- 7.4: **Not implemented:** uploading an image. A picture is named by a path the
  server already serves (`/assets/…`). An upload endpoint would need its own
  storage, size limits and content checks, and belongs with the asset work
  rather than here.
- 7.5: Only the **grouping** travels to the browser, never the idle times
  themselves. The ordering is worked out afresh each draw, but it changes only
  when someone crosses a boundary — so the room is not redrawn every second for
  nobody's benefit.
- 7.5: **The viewer always keeps their own icon**, even if they are the quietest
  person there. A crowded room must never fold someone away from themselves.
- 7.5: The faces on the crowd icon are the most recent arrivals *among those
  folded in* — which is what makes it worth glancing at rather than merely
  counting. The window that opens on it lists everyone, alphabetically, so it
  does not reshuffle itself.
- 7.5: A crowd is people. Things are never folded in, however many there are:
  a room full of furniture is not a crowd.
- 7.5: The crowd is carried on the element itself, so opening it needs nothing
  from the server.
- 7.6: Shortcuts are simply **what is in the master room** — which is not a
  place, so nothing there belongs to a room. `@global` moves an object in and
  `@unglobal` sends it home, because the master room is nowhere and leaving
  something adrift there would lose it.
- 7.6: `@global` checks **what kind of thing it is before who owns it**: "you do
  not control Limbo" would be a confusing way to learn a room could never have
  been a shortcut anyway.
- 7.6: It also looks *among the shortcuts*, not only nearby — something already
  on the bar is no longer in the room, and "you see no Help here" would be a
  poor way to learn it is already where you were putting it.
- 7.6: A shortcut is a **button**, opened with one click rather than two: a bar
  is not a desktop, and buttons are pressed once.
- 7.6: The bar is compared per session like every other view, so walking between
  rooms does not resend it — a test asserts exactly that.
- 7.7: The layout is kept in **two** places on purpose. The character carries it
  so it follows a player to another machine; `localStorage` holds a copy so the
  window is the right size the instant the page draws, rather than jumping when
  the socket connects a moment later. The character's copy wins when it arrives.
- 7.7: The server keeps the layout **uninterpreted**. What a window's size means
  is the page's business, and a server that understood it would need changing
  every time the page grew a new control.
- 7.7: It is **capped at 4 KB and must be a set of settings**. `_UI` is
  journalled like any other attribute, so a page that sent a megabyte would put
  a megabyte into every change file after it.
- 7.7: The page waits 400 ms before saving, so a drag sends one message rather
  than one per pixel.
- 7.8: **The registry finally pays for itself.** Each attribute carries which
  editor to offer — text, line, number with its range, or a choice — so adding
  one to `ATTR_SPECS` gives it the right control on the desktop without the page
  learning it exists.
- 7.8: Editing a setting **sends the very command a person would type**
  (`@set #7/ICON_SIZE=128`). One path for validation and permission, whichever
  way the change was asked for — the window has no privileges the prompt lacks.
- 7.8: After saving, the window asks for the object again, so it shows what the
  world actually accepted rather than what was typed at it. A test changes a
  size to `enormous`, sees the refusal, and confirms the old value survived.
- 7.8: An attribute a builder invented has no kind, and gets a plain line — the
  safest thing to offer for something nobody described.
- 8.1: **Nothing in the help is a separate document.** A command's help comes
  from the command table, an attribute's from the registry, and the language's
  from the very lists the interpreter consults. Adding a command or attribute
  documents it; there is no second place to forget. A test walks every command
  and asserts its help is reachable.
- 8.1: `help commands` shows only what **your** profiles allow — a list of
  things you cannot use is not help. Asking about a command you may not run
  tells you so plainly, since finding out by being refused is worse.
- 8.1: `help <attribute>` says what it is for, what it applies to, what it
  starts as, and — for the server's own — that nobody may change it.
- 8.1: `help` is granted to every profile including `guest`, who has the most
  need of it.
- 8.2: **The output gap from 6.7 is closed** — and the first attempt was wrong.
  A per-*tick* cap never fired, because the statement budget stops a script at
  ten lines a tick long before any burst limit. The real problem was duration,
  not burst: a loop is paused and resumed ten times a second and floods a room
  for as long as it lives. The limit is now **cumulative per object** (500
  lines), held by the hub since a host is built fresh each tick, and cleared
  when nothing is running so a quiet object gets its allowance back.
- 8.2: A script that reaches it is **stopped and told why**, rather than having
  its output dropped — silence would leave its author wondering why half of
  what they wrote never appeared.
- 8.2: `take`, `drop`, `give` and `examine`. Anything lying in a room may be
  picked up whoever owns it — a world where you could not pick up a stranger's
  dropped lamp would be a strange one. Keeping it is what STICKY answers, and a
  STICKY thing goes home when dropped.
- 8.2: `examine` shows attributes only to whoever controls the object: it is how
  a builder reads their own work, not how anyone reads everyone's. A script is
  shown as a line count, since `@program` prints it properly.
- 8.2: Added `@password`, `@teleport`, `@chown`, `@boot` and `@find`. Changing a
  password requires the **old** one: a connection left open at an unattended
  terminal should not be enough to lock its owner out of their own character.
- 8.2: A character **belongs to itself** — `@chown` on one is refused, because
  giving a character away would be giving away a person.
- 8.2: `@teleport` and `@chown` reach **anything you own, wherever it is**.
  Managing your own things should not require standing next to them, and being
  told "you see no Lamp here" about something you own and put elsewhere is
  unhelpful.
- 8.2: **Bug found live: `@boot` did not disconnect anyone.** Dropping a
  connection's output channel ends its *writing* half but leaves the reading
  half waiting on a socket that may never speak again, so a booted player stayed
  in `who` until they happened to type. Connections now carry a closer the world
  can signal, and both telnet and the browser wait on it alongside their input.
- 8.2: A departure was then announced **twice** — once by the boot and once by
  the connection's own cleanup. `log_out` now reports whether it was the call
  that ended things, and only that one announces.
- 8.2: **Known rough edge:** the person being booted does not reliably receive
  "You have been disconnected." before their socket closes. They *are*
  disconnected and everyone else is told correctly; the notice to them is a
  flush-ordering matter between the command's output and the closer. The unit
  test asserts the message is produced; the live delivery is not guaranteed.
- 8.3: `gom standby --from <journal dir>` keeps a copy of another world current
  by reading its change files. It reuses the loader and the whole integrity
  envelope, so **anything missing or damaged stops it** rather than being
  skipped. A standby that quietly diverged would be worse than none, because it
  would look ready.
- 8.3: The **whole chain** is checked on every round, not only the new part — a
  file replaced after it was read would otherwise pass unnoticed, and that is
  precisely what the digests are for.
- 8.3: A change is never applied twice, so polling repeatedly is safe. A test
  catches up five times over one batch and asserts the world is unchanged.
- 8.3: The standby saves a snapshot now and then, and on shutdown, so restarting
  does not mean reading the whole chain again.
- 8.3: Verified live with two servers: a primary built a room and an object, the
  standby followed within seconds, a server booted from the copy found God in
  the Observatory carrying the telescope — and deleting one change file made the
  standby stop with "change file 2 is missing: the sequence jumps from 1 to 3".
- 8.4: Added `tests/`, which drives the real binary over real sockets instead of
  linking against its modules. The unit tests are the right way to test a rule;
  they are the wrong way to test "one port serves four protocols", because that
  is a claim about the assembled program. `tests/harness/` starts a server on a
  free port with its own scratch directory and stops it on drop.
- 8.4: The five suites are the plan's manual checks, made automatic: `playing`
  (1 and 3), `one_port` and `desktop` (2 and 4), `persistence` (5), `sandbox`
  (6). Nothing in the plan's verification list is now left to be done by hand.
- 8.4: `desktop` speaks WebSocket directly — handshake, masked client frames,
  frame parsing — rather than pulling in a client library for four calls.
- 8.4: The crowd test found that the *viewer* always keeps their own icon, so
  nine people in a room means five icons and a crowd of four, not four and five.
  That is right — being folded into a crowd you are looking at from outside
  would be a strange thing to see — and it is now asserted rather than assumed.
- 8.4: Two of these tests were wrong before the code was. The crash test asserted
  that an unflushed change survives a power cut, which is not the promise; the
  rewind test asserted absence with `contains`, and "You see no Kettle" contains
  "Kettle". Both were tightened to say what the design actually claims.
- 8.4: A long debugging detour turned out to be two objects sharing a name — I
  was editing one and triggering the other. The tests now give every scripted
  object its own name for that reason.
- 8.4: `cargo clippy --all-targets` was never clean; plain `cargo check` does not
  see test code. Fixed all fourteen. One was overruled with a reason:
  `Output::to_room` keeps its name, since `to_` there means addressed to and not
  converted to, which `Output::to` beside it already establishes.
- 8.4: Step 3.7's box was never ticked, though the map was built back in phase 3
  — the same stale-edit slip recorded above. Ticked now, and rather than take
  the box's word for it the desktop suite grew a test that walks a player around
  and asserts the fog: a room you dug but never entered stays off your map.
- 9.1: `src/db/blob.rs`. Pictures are kept by the SHA-256 of their contents,
  with objects holding only the hash. The journal records the whole before and
  after value of every attribute write, so a photograph in an attribute would
  be copied into the change log twice per edit, into every snapshot, and down
  the standby feed; a hash costs 64 bytes.
- 9.1: `BlobHash` is a type rather than a `String` because it ends up in a file
  path. The only ways to get one are hashing real bytes or parsing a candidate
  digit by digit, so a name arriving from a change file or a URL cannot contain
  a separator. Refused at the serde boundary too, which is where saved worlds
  and change files come back in.
- 9.1: `put_as` checks the bytes against the name it was given. A record whose
  hash and body disagree has been damaged, and writing it would leave a file in
  the store that lies about what it holds.
- 9.1: Storing something already held is a no-op, not an error — that is what
  makes replaying a change log twice safe, and what makes one picture uploaded
  by two people cost one copy.
- 9.1: `purge` really deletes, and phase 9.2 will make it survive a rewind. A
  rejection that left the bytes on disk, fetchable by anyone who knew the hash,
  would not be a rejection.
- 9.2: `Op::PutBlob` carries the bytes; every later change that involves the
  picture is an ordinary attribute write carrying a 64-character hash. A test
  hangs one picture on an object five times and asserts the log holds the bytes
  exactly once.
- 9.2: Bytes go into the log as base64, not as a JSON array of numbers — four
  characters a byte against one and a third, which on a photograph is the
  difference between an 800 KB change file and a 270 KB one.
- 9.2: **`Op::inverse` now returns `Option<Op>`.** Picture changes cannot be
  undone, and saying so in the type beat inventing a do-nothing variant.
  Winding back past a picture arriving must not delete bytes a later moment
  still uses; winding back past a moderator's deletion must not resurrect it.
  A symmetrical inverse would have got the second one exactly wrong, so it has
  a test of its own.
- 9.2: The store is attached in `restore::load_until` **before** replay, not
  after. That single line is what makes a standby end up holding the pictures
  rather than a world full of hashes it cannot resolve.
- 9.2: `World` gained a `blobs` field that is not part of the saved world — it
  is a directory, and which directory depends on how the server was started.
  Worlds built purely in memory have none; blob changes are still recorded, so
  the log stays right, but there is nowhere to put the bytes and `put_blob`
  says so rather than pretending.
- 9.2: Added the `base64` crate. Deliberated hand-rolling it; a wrong base64 is
  a corrupt picture, and it is not the kind of thing worth being clever about.
- 9.3: `World::referenced_blobs` finds pictures by looking at attribute *values*
  — anything shaped like a hash — rather than at a list of known picture
  attributes. Deliberately loose: copying a blob nothing wanted costs a file
  that is skipped for not existing, while missing one leaves a reconstructed
  world pointing at a picture that is not there. It also keeps working when
  phase 10 adds more picture attributes, with nobody having to remember to come
  back here.
- 9.3: Both halves are unit-tested, but the live proof — restore a world with a
  real photograph in it and boot the copy — has to wait for phase 10, since
  nothing can put a picture into a world yet.
- 10.1: `src/media.rs`. Nothing is stored as it arrived. Every upload is decoded
  to pixels and written out again, which strips EXIF and makes anything hidden
  in the file inert — the bytes that leave were written from a pixel buffer
  rather than copied. There is a test that appends a script tag to a PNG and
  asserts it is not in any of the three outputs.
- 10.1: The **pixel** cap is the one that protects the server, and it is checked
  from the header before any pixels are allocated. A 10000×10000 PNG is a few
  hundred KB on the wire and ~400 MB decoded, so a byte cap alone would let a
  small upload exhaust memory.
- 10.1: The blur is built by shrinking to 64px **first**, then blurring, then
  smoothing back up to 256. Blurring a large image only hides detail —
  sharpening recovers much of it — and the blurred version is the one strangers
  are allowed to fetch, so the information has to be gone rather than obscured.
- 10.1: Transparency is kept only when it is *used*: an alpha channel where
  every pixel is opaque is dropped, because writing a photograph as PNG for an
  unused channel costs several times what JPEG does. An icon with a real
  cut-out keeps it. The blur is always opaque — leaking the shape of a cut-out
  through its transparency would be a hole in the point of blurring it.
- 10.1: The test fixtures are per-pixel gradients, which PNG cannot compress at
  all, so scaling tests use deliberately generous byte limits. Fixtures were
  also shrunk once written: 3000×2000 Lanczos resizes in a debug build cost 22
  seconds of the suite for assertions that 1600×1200 makes just as well.
- 10.2: `src/net/upload.rs`. All three checks — may they upload, do they control
  the target, are they at their limit — happen **before** the picture is
  decoded, since decoding is the expensive part and an upload that was never
  going to be allowed should not pay for it.
- 10.2: Decoding runs in `spawn_blocking`, off the world lock. That lock covers
  the world, everyone's presence and everyone's output together, so holding it
  while a photograph is resized would stop every player on the server for as
  long as that took.
- 10.2: The public attribute still holds a *URL* — `/picture/<dbref>` — exactly
  as it did when pictures were paths to files the server already served. Every
  part of the page that draws an icon, a background or a picture window keeps
  working untouched.
- 10.2: **A live test caught a real bug.** `boot_world` attaches a blob store on
  the path that loads a saved world but not on the path that creates a fresh
  one, so a brand-new server refused every upload with "this world has nowhere
  to keep pictures". Attaching moved to the caller, where it covers both paths
  rather than only the one that had been exercised.
- 10.3: The quota is counted from the world — objects whose `_PIC_STATE` is
  pending and whose `_PIC_BY` is the uploader — rather than kept as a tally.
  Approving or removing one frees a place immediately, and there is no second
  number to drift out of step with the first.
- 10.3: Replacing the picture on something already waiting is allowed at the
  limit, since it does not lengthen the queue.
- 10.3: Moderation is one question in one place: `perm::may_moderate`, which is
  the `@approve` command permission. It answers who sees an unapproved picture
  unblurred, who is exempt from the quota, who may approve, and who the Admin
  shortcut appears for. Expressed as a command rather than as "holds the admin
  profile" so God can hand it to another profile without code changing.
  Wizards deliberately do *not* have it: moderation was asked to be god and
  admins.
- 10.3: Uploading is kept from guests by leaving `@upload` off the guest
  profile, not by naming guests anywhere in the code.
- 10.3: Worth knowing for future tests: `bootstrap()` does **not** seed
  profiles. The server calls `profile::seed` separately, so a permission test
  that only bootstraps is quietly asking an empty profile table and every
  answer comes back false.
- 10.4: `src/net/upload.rs` became `src/net/pictures.rs`, covering pictures
  coming in and going out. Both turn on the same reserved attributes, and a
  rule about who may see a picture is not much use written down in one file and
  enforced in another.
- 10.4: `served_to` is the entire moderation rule, in one function. Everything
  else about pictures — the gallery, the icons, the buttons — is arrangement
  around it.
- 10.4: A pending picture's **thumbnail** is blurred as well. A clear thumbnail
  would show exactly what the blur is there to hide, and the gallery grid is
  made of thumbnails.
- 10.4: The ETag is the hash of what is actually sent, so a viewer holding a
  cached blur gets a fresh copy the moment approval changes what they are
  entitled to, without anything having to remember to invalidate anything.
  `private` caching, because the answer depends on who asked.
- 10.4: Fetching a picture needs a session. An unapproved picture should not be
  reachable by anyone who merely guessed the address.
- 10.4: Verified live with two people fetching the same URL: the uploader got
  3,417 bytes of blur from both the full and thumbnail paths; God got the
  96,314-byte picture and the real 6,006-byte thumbnail.
- 10.5: **Not in the original plan.** Moderation was going to be script verbs in
  phase 12, but the server's rule is one dispatcher and no browser-only
  commands, so `@pending`, `@approve` and `@reject` are commands first. The
  gallery's buttons will call the same code a moderator can type. It also made
  10.4 testable end to end a phase early.
- 10.5: Two gates, deliberately. The command table refuses anyone whose profile
  lacks the command; the handler asks `perm::may_moderate` again. A profile
  granting `@pending` alone gets past the first and is stopped by the second,
  so moderation cannot be handed out by accident.
- 10.5: `@reject` destroys the bytes but keeps the object — somebody's lamp is
  still their lamp. It refuses to destroy bytes another object is also wearing,
  which is the one place content-addressing needs care: two objects with the
  same picture share one file.
- 10.5: It also clears the public `PICTURE`/`ICON`/`BACKGROUND` attribute, but
  only if it still points at the removed picture — a builder who has since set
  a path of their own keeps it.
- 10.5: Verified live across the whole life of a picture: uploaded (Ada gets
  3,417 bytes of blur), approved (Ada gets the 96,314-byte original), rejected
  (404, nothing left on disk, and the object still there with its owner and
  attributes).
- 10.6: Listeners are delegated from `document` rather than attached per icon,
  because the icon column is torn down and rebuilt whenever anything in the
  room changes.
- 10.6: An open object window is a drop target too, so a picture can be dropped
  on something already on screen instead of hunted for in the column again.
- 10.6: The page's own checks (is it an image, is it under 2 MB) are for speed
  of feedback only. The server decodes the file and its answer is the one that
  counts — the page is not a gate.
- 10.6: **No browser here to test with** — headless Firefox still fails with
  `RenderCompositorSWGL failed mapping default framebuffer` and there is no
  xvfb, as recorded back in phase 3. So the page is checked the way this
  codebase already checks page assets: structural assertions from Rust, plus a
  bracket-balance pass. Real drag-and-drop needs a person with a mouse.
- 10.6: Added a test asserting the page does **not** blur anything itself. A CSS
  filter would be undone by anyone who opened the developer tools, so the
  absence of one is a property worth holding onto rather than remembering.
  (It has to skip `backdrop-filter: blur`, the frosted glass behind the panels,
  which is unrelated and was the first thing the check caught.)
- 11.1: `src/net/panel.rs`. A panel is *described*, not drawn: title, items,
  buttons, and how many may be picked. The page decides what that looks like;
  the script decides what is in it. Same shape as the settings window, which is
  already generated from the attribute registry — this is that idea one level
  up.
- 11.1: **Every panel gets a Cancel whether or not the script asked**, added in
  `finish()`. A window somebody cannot back out of is a trap, and leaving it to
  whoever wrote the script means someone eventually forgets.
- 11.1: The default is a list nobody can pick from. A script that says nothing
  gets something to read rather than something quietly accepting input it never
  asked for.
- 11.1: `Open` records both the object that opened a panel and the person it
  was shown to. The id is not a secret, so without the second field anyone
  could press somebody else's buttons by guessing one.
- 11.1: Empty `image`/`sub` fields are left off the wire. A list of five hundred
  names would otherwise carry five hundred empty strings through the hash-and-
  push path on every change.
- 11.1: The client messages are parsed now but answered with "that window is
  not listening yet" until 11.3, so the shape is settled before anything is
  built on it.
- 11.2: The vocabulary is `new`, `arrange`, `choose`, `add`, `button`, `danger`,
  `show`. **Every verb is one word and every argument is a string or an
  object**, because `meaningful()` drops `Value::Nothing` — so in `new panel
  "Gallery"` the word `panel` is filler that never reaches the verb, exactly as
  `seconds` is in `wait 2 seconds`. A two-word verb like `add picture` was tried
  first and cannot work: the second word is an unset variable and is gone
  before `perform` sees it.
- 11.2: `add <object>` takes the object's name and, if it has one, its
  thumbnail. One `add` rather than separate item and picture verbs — whether a
  picture shows is what `arrange` is for.
- 11.2: A script may show a panel to **whoever set it off, or to its own
  owner**; God's objects are unrestricted, as with reaching outside. Otherwise
  any object in the world could throw windows onto any desktop.
- 11.2: `new` throws away a half-built panel rather than refusing. A script
  that failed partway through last time would otherwise be stuck for good.
- 11.3: The selection comes back as **space-separated text**, not a list —
  GOMTalk has no list type, but it has `words` and `word`, which is how it
  reads every other collection. So no new value type was needed anywhere.
- 11.3: A panel event binds to handler parameters: `on panel_action button
  selection`. Parameters live with the process, which is what they have to do —
  a panel answered on one tick is handled across several.
- 11.3: `Cancel` never reaches a script. Backing out of a window should not be
  an event somebody has to remember to handle.
- 11.3: Opening an item leaves the panel where it is; pressing a button closes
  it. Looking at one picture should not throw away the list you were working
  through.
- 11.3: Panels are **not** views: they do not go through `push_if_changed`, so
  opening the same window twice gives two windows rather than silence. Stale
  entries are dropped when their viewer disconnects, on the next open.
- 11.3: `Hub::send_event` was dead code from phase 7. This is what it was for.
- 11.4: One `makeWindow` where there were three copies of the same forty lines
  (object details, the crowd list, and now panels). A test asserts `detail-bar`
  and `detail-close` each appear exactly once, so the copies cannot quietly
  come back.
- 11.4: Fixed both bugs the phase-11 exploration turned up: the window map was
  never pruned on reopen, so the cascade offset drifted all session; and crowd
  windows were untracked, so they stacked without limit and never came to the
  front when clicked. Both fall out of going through the one factory.
- 11.4: Closing a panel by the corner cross sends the same `cancel` a Cancel
  button does. Two ways out that behaved differently would be a trap of a
  subtler kind.
- 11.5: `on double_click` was named, lexed, parsed and documented in phase 6 and
  **never fired by anything**. Now an object with a handler answers a
  double-click itself; anything else gets the stats window exactly as before,
  which has its own test so that wiring this up cannot have taken away what was
  there.
- 11.5: **A real bug, found by building on it.** `the actor` was `#-1` in every
  script fired by an event, and had been since phase 6 — the scheduler never
  told the host who set a script off, and only the unit tests set it, by hand.
  So the `on arrive` example in the README and the plan could never have worked.
  Confirmed live (`I cannot find "#-1"`), fixed by carrying the actor on the
  `Process` where it belongs, alongside the object and the owner, since a host
  is rebuilt every tick and a script outlives many. Verified live:
  `Greeter says, "hello, God"`.
- 11.5: That is the second time this phase that writing a new thing on top of an
  old one has shown the old one never worked. Worth remembering as an argument
  for building the demonstration rather than just the mechanism.
- 12.1: `VISIBLE_TO` names a **command**, not a profile, so who sees a thing and
  who may use it are the same question asked once. The Admin shortcut says
  `@approve`. It is a rule rather than a special case — the same attribute would
  hide a builders' toolbox from players, with nothing in `view.rs` needing to
  know what either is for. Being in `ATTR_SPECS` it gets a settings editor and
  a `help` entry for nothing.
- 12.2: Shortcuts are now sorted **by name**, replacing creation order. Creation
  order is the order things happened to be added in, which nobody chose and
  nobody can predict; a bar you look at every day should put things where they
  were yesterday. Ties break by dbref, because the views are hashed and an
  order that wobbled between two objects sharing a name would resend the bar
  endlessly.
- 12.2: `#shortcuts` dropped out of the panel rule it shared with `#map` and
  `#textwindow`, and gained `justify-content: flex-end`. The map and the text
  window are panels — things with edges. The bar is an area where icons are
  put, and should read as part of the room behind it.
- 12.3: The Admin shortcut and the Approval Gallery are created at bootstrap as
  **two ordinary objects with GOMTalk scripts**. That was the point of the whole
  panel mechanism: if the only window a script could open were this one, it
  would not be a mechanism. Both could have been typed in by a player with the
  right permissions.
- 12.3: Added `things(<object>)` and `pending()`, which hand back space-separated
  dbrefs to be read with `words` and `word` — the idiom the language already
  had, and the reason it still needs no list type. `pending()` refuses a script
  whose owner could not moderate by hand.
- 12.3: Added `approve` and `reject` verbs that call the same code as the
  commands, so a button in the gallery and a moderator at a terminal go through
  one piece of code rather than two that have to agree.
- 12.3: Added `send "double_click" to <object>` — one script asking another to
  answer something. Collected during the tick and fired after it, like panels,
  so a chain cannot run away inside a single statement. The event name has to be
  quoted, for the same reason every other panel verb takes strings.
- 12.3: `resolve` now understands a bare `#5` as that object wherever it is.
  Without it a script could only reach what was under its nose, which is no use
  to a moderation queue: the things in it are all somewhere else and it was
  handed their numbers.
- 12.3: **A second actor bug, found the same way as the first.** `script::fire`
  was *guessing* the actor from the first argument, which happens to be right
  for `arrive` and is wrong for a panel event, where the first argument is the
  button. So the gallery failed with "show a panel to somebody". `fire` and
  `fire_in_room` now take the actor explicitly. Guessing was the bug both times.
- 12.3: Bootstrap now makes five objects rather than three, so several tests
  that counted the world had to be told. They were updated to say what they are
  actually about — "the Admin shortcut is there from the start" — rather than
  having their numbers bumped.
- 12.4: **The admin tools were not reaching worlds that already existed.**
  `make_admin_shortcut` ran inside `bootstrap()`, which only fires for a brand
  new world — so every world made before phase 12, including the live one in
  `data/`, would never have seen the Admin shortcut. Now `seed_admin_tools`
  runs on **every** start, exactly as `profile::seed` already did and for the
  word-for-word same reason. Verified on a copy of the live database: "added
  admin tools this world did not have, added=2".
- 12.4: They are recognised by a `_TOOL` marker attribute rather than by name,
  so somebody who renames the Admin shortcut does not find a fresh one beside
  it the next morning.
- 12.4: **Fixed a flaky test suite**, which showed up as one desktop run in
  three failing with "no cookie was set". The cause was in the harness, not the
  server: `log_in` allowed 400ms to read the reply, but verifying a password is
  argon2 — slow on purpose — and six test servers run side by side. The error
  was also being swallowed with `let _ =`, so a timeout and a genuine refusal
  looked identical afterwards. Timeouts raised to 30s across `desktop` and
  `one_port`, and the read error is now reported. Six consecutive green runs.
- 13.1: Twenty-one colours were written directly into rules rather than coming
  from a token — the page backdrop, four weights of the same white tint, eight
  copies of the accent at 75%, the on-accent ink, the text halo, the one window
  shadow, the danger pair. A theme that redefined only the eleven tokens that
  existed would have left all of those behind and looked broken rather than
  themed.
- 13.1: Thirty-six tokens now, and **no colour literal anywhere else in the
  sheet**. The four tint weights are four tokens rather than one, because they
  are genuinely used at four strengths and collapsing them would have moved
  pixels — and this step was meant to move none.
- 13.1: `--shadow` holds a whole `box-shadow` value rather than a colour, because
  the themes differ here in kind and not merely in hue: one wants a soft cloud,
  one a hard offset square, one none at all.
- 13.1: `color-scheme` is now `var(--scheme)`, so a light theme can have light
  scrollbars and form controls. It was hard-wired to `dark`.
- 13.1: Input backgrounds got their own `--field` rather than reusing the page
  ground: whether a field sits forward of the surface or behind it is a
  decision a theme should get to make.
- 13.2: **Nothing said which window was in front.** `makeWindow` bumped the
  z-index and stopped there, so the DOM carried no trace of it and no
  stylesheet could draw the front window differently — the plainest way in
  which this did not look like a desktop. `raise()` now sets `window-active`
  and clears it from the rest, and closing the front window promotes whatever
  is under it.
- 13.2: Windows gained a minimise that rolls them up to their bar, and
  `resize: both`. They could not be resized at all before. The maximum size
  went up with it, since a ceiling you hit immediately is not much of a resize.
- 13.2: `overflow: hidden` means children clip to the corner radius, which
  deleted the hand-rounded bottom corners on a picture window — that rule
  existed only because the parent did not clip.
- 13.2: The title and the controls are separate elements now, and which side
  the controls sit on is a token. GNOME puts one control where Windows puts
  three, and neither should need its own copy of the builder.
- 13.2: `#map` and `#textwindow` got the window shadow. Only floating windows
  had one, so those two sat *in* the desktop rather than on it.
- 13.3: A shortcut is now drawn the way an icon in the room is drawn — picture
  above, name beneath, 64px. It was a chip with a 16px favicon in it, which
  made the one kind of thing on this desktop that is furniture for *everybody*
  look like the least important thing on it.
- 13.3: The server has always sent `size` for shortcuts and the bar threw it
  away, so honouring `ICON_SIZE` was one line. **Capped at 96** though:
  `ICON_SIZE` goes to 512, the bar sizes itself to its contents, and it takes
  that height out of the gap the room shows through — one object should not be
  able to push the text window off the screen. The same object still draws at
  512 in the room.
- 13.3: `min-height: 2.2rem` on the bar became dead and went.
- 13.3: The hover had to be moved onto the label. It used to recolour the whole
  chip by inheritance, and the label carries its own colour now.
- 13.4: Five themes — **aqua, paper, xfce, adwaita, fluent** — each a complete
  copy of the token block plus a short rule block for what a colour cannot
  describe: Aqua's traffic lights and glass, Fluent's corner-filling controls
  and red close, Adwaita's single round button, Xfce's tight padding.
- 13.4: **Aqua is the default**, so `:root` now holds its values. The look this
  server had until now was Slate, which was not among the five chosen, and Aqua
  is the closest of them to it — a dark, translucent desktop — so existing
  players see the smallest change.
- 13.4: Adwaita hides the minimise rather than inventing one. GNOME gives a
  window no minimise, and a theme that added one would be dressing up rather
  than choosing. The bar can still be double-clicked.
- 13.4: `every_theme_defines_every_token_the_sheet_asks_for` reads the
  stylesheet, collects every `var(--x)` it uses, and fails if any theme has
  left one out. **Checked by taking a token away and watching it fail** — a
  test like this passing vacuously would be worse than not having it, because
  a half-defined theme does not look broken in an obvious way. It looks wrong
  in one corner.
- 13.5: The theme is its own attribute (`_THEME`), **not a key inside the
  layout blob**. The layout is the page's own business and the server
  deliberately does not read it; a theme is a choice from a list the server
  keeps, which is a different kind of thing and does not belong in the same bag.
- 13.5: `@theme` is a command, so a person at a terminal can set what their
  browser will wear next time — and the page's picker sends that same command
  rather than a message of its own. One path for the change however it was
  asked for, which is the rule this server has followed since phase 3.
- 13.5: The list of themes is sent in `hello`, beside the upload limits. A page
  offering a theme the server does not have would be a bug nobody sees until
  somebody picks the wrong entry.
- 13.5: Guests can set a theme. How your own screen looks is nobody else's
  business, and it was the one grant that needed no thought.
- 13.5: **Windows drag by their whole surface now**, not only the title bar,
  because that is what a hand expects when it grabs one. The element under the
  pointer decides: the panel, its bar, or the padding of its body will move it;
  a paragraph, a list item or a button will not — so text stays selectable and
  everything clickable still is. The browser's own resize corner is kept out of
  the way explicitly.
- 13.5: `there_is_one_window_builder_rather_than_three` had to be repaired, as
  the plan warned. It counted the bare string `detail-bar` and was tripped by a
  CSS selector that merely *names* the bar — not a second window builder. It
  counts where the class is assigned now, which is what it always meant.
- 14.1: `THEME` is an ordinary attribute on the character now, not the internal
  `_THEME` it started as. Being `AttrKind::Enum` it gets a dropdown in the
  settings window **for nothing** — the registry has generated editors since
  phase 7 and this is the first attribute to use `Enum`, which is why it was
  sitting there unused.
- 14.1: That deleted the picker from the world window's title bar. A setting
  about the person belongs with the person's other settings, not bolted to a
  piece of window chrome, and `@theme` still works from a terminal.
- 14.1: The command writes through `set_attr` rather than `set_attr_internal`,
  so the registry's own list is what accepts or refuses a name — the same check
  the settings window gets, rather than a second one that could disagree.
- 14.1: The theme list moved to `db::attr` beside the spec. It is the list the
  settings window offers, the list `@theme` accepts and the list the browser is
  told about, and three copies of it would eventually have been two.
- 14.2: The world window and the map drag too, by their bars rather than by
  their whole surface — one is full of text to select and the other of squares
  to click. Once one leaves the grid its row collapses, or the desktop would
  keep a hole exactly its size, and out there it carries its own width and
  height because there is no row left to take them from.
- 14.2: The input bar travels with the world window. Leaving it pinned to the
  bottom of the screen while the window it belongs to sat elsewhere would split
  one thing into two.
- 14.2: Resizing from the top-left still grows up and left when floating, by
  moving the corner the grip is holding rather than the one opposite it. In the
  grid that happened for free.
- 14.3: Icons are placed `fixed` rather than `absolute`, so one can be put
  anywhere on the desktop instead of only inside the column it started in.
- 14.3: **A drag does not begin until the pointer has travelled four pixels.**
  Without that every icon on the desktop would become impossible to open, since
  the click that opens one starts the same way as the drag that moves it.
- 14.3: Only moved icons are remembered, capped at sixty — the whole layout is
  journalled and capped at 4 KB, so it cannot be unbounded. Past the cap the
  oldest placed icon returns to the column rather than the layout growing.
- 14.4: Four arrangements on a right-click: alphabetically, by arrival, snap to
  grid, and the default. Picking one clears the hand-placed positions, since
  otherwise sorting would only reorder the icons nobody had moved.
- 14.4: A right-click **inside** a window or the text log still gets the
  browser's own menu, which is where copy and paste live.
- 14.4: Sorting by arrival needed the icons to say when they arrived, and only
  a character walking in was stamping one. Things fall back to when they were
  made — better than the dawn of the world, and better than stamping every
  `move_to`, since that primitive also runs when the world is rebuilt from its
  log and would then record the time of the replay rather than of the move.
- 15.1: **The reported bug was not what it looked like.** "@teleport does not
  update the GUI room" was `@teleport <room>` — the one-argument TinyMUSH form,
  which sends *you* — being refused with a usage line. Nothing moved, so
  nothing updated. Reproduced against a running server before touching
  anything, which is the only reason the actual cause was found: the room event
  fires perfectly well on the two-argument form.
- 15.1: Three real defects alongside it, all from `cmd_teleport` doing the move
  and stopping where `movement::go` does four more things. A teleport did not
  set `ctx.moved`, so **`leave` and `arrive` never fired and no script ever saw
  one**; it did not `mark_visited`, so the map's fog never learned the room; and
  it did not stamp `_ARRIVED`, so arriving by teleport did not count as
  arriving when icons are sorted by arrival.
- 15.1: Teleporting yourself now shows you the room, as walking does. Teleporting
  something else does not follow it there.
- 15.2: `VIEW` is an `AttrKind::Enum`, so it arrives in the settings window as a
  pull-down with no page change at all — the second attribute to use `Enum`
  after `THEME`, and the reason that variant was worth having.
- 15.2: **`auto` is the default and had to be.** `defaults_for` materialises
  every applicable attribute at creation, so every object in every world gets
  `VIEW` the moment the spec exists; any concrete default would have restyled
  every picture in every world at once. There is a test that asserts `auto`
  gives a picture object `picture`, a container `folder` and a bare thing
  `properties` — that test is the whole safety net.
- 15.2: `auto` **never** resolves to `script`. Whether a script answers a
  double-click is settled before a window is built at all, by `wants_script` in
  `Hub::double_clicked`. That is also what makes a scripted object's settings
  reachable for the first time: telling it to be a folder takes the click away
  from its handler without deleting it.
- 15.2: Folder and gallery are the same shelf with the pictures given more room
  and the names less, which is the whole difference between looking things up
  and looking at them. Both reuse `makeIcon`, so a thing looks like itself
  wherever it is being looked at.
- 15.2: `makeIcon` gained a `placeable` option. An icon inside a window belongs
  to that window: it must not take a position somebody dragged it to on the
  desktop, and must not be draggable off it.
- 15.2: A note reads `TEXT` and falls back to `DESC`, so a sign written before
  there was anywhere else to put the words still reads.
- 15.3: The control sends `{type:"properties"}`, **not** `{type:"open"}`. `open`
  runs `Hub::double_clicked`, which fires the object's own handler first — so on
  a scripted object the button would have re-run the very script it exists to
  see past. It is now possible to reach a scripted object's settings from the
  desktop for the first time; before this there was no way at all.
- 15.3: Built inside `makeWindow` and opt-in, so the crowd list and script
  panels do not sprout one, and so
  `there_is_one_window_builder_rather_than_three` still holds.
- 15.3: Three of the five themes needed to be told where it goes. Aqua's
  controls are traffic lights, so this sits *after* them rather than pretending
  to be a fourth; Fluent's fill the corner, so this keeps its own size; Adwaita
  hides the minimise but not this, because it is not a window control, it is a
  way of getting somewhere.
- 15.3: **The token test earned its keep.** I reached for `--w-dim` writing the
  aqua rule — a token name from the mockup page, which this stylesheet has
  never had — and the test named it immediately instead of leaving one control
  the wrong colour in one theme.
- 15.4: Admin's script listed its own contents and opened whatever was chosen,
  which is a folder written out longhand. `VIEW = folder` is that, so the
  script is gone rather than merely unused.
- 15.4: The Approval Gallery keeps its script. Thumbnails with multi-select and
  Approve and Delete is exactly the bespoke thing panels are for, so the
  mechanism is still demonstrated — by the object that needs it rather than by
  one that did not.
- 15.4: **An existing world is upgraded, but only where this server wrote it.**
  `upgrade_admin` replaces the script only if it still matches the one we shipped
  verbatim; somebody who has rewritten their Admin keeps what they wrote. An
  upgrade that quietly deleted somebody's work would be worse than one that
  never ran, and both halves of that have a test.
- 15.4: The end-to-end walkthrough changed shape, as expected: Admin answers
  with a `window` now rather than a `panel`, and the Gallery inside it opens the
  ordinary way instead of through `panel_open`.
- 15.5: The section appears only where the server said it may: your own window,
  a character, and a profile that actually has `@password`. Guests do not, and
  a button that says no when pressed is worse than one that is not there.
- 15.5: **`@password old=new` splits on the first `=` and trims both halves**,
  so a password containing either would be silently turned into a different one
  — a lockout, not a cosmetic problem. The field refuses both with the reason
  rather than letting it be discovered at the next login.
- 15.5: Two things are deliberately unlike the attribute editor beside it:
  nothing is held in a closure between edits, and the fields are emptied the
  moment they are sent. What is in them is not an attribute value and should
  not sit around being treated as one.
- 15.5: Verified live end to end — wrong old refused, too short refused, changed
  accepted, then the old password rejected at login and the new one accepted.
- 15.5: **Fixed a flaky test harness**, which had been failing about one run in
  four across `playing` and `desktop`. The shared `Telnet` client allowed 700ms
  for a reply, but connecting and making a character each verify or write an
  argon2 hash — slow on purpose — and these suites run several servers side by
  side. Logins now use `send_slow` with a ten-second window while ordinary
  commands keep a short one, because most commands here answer with nothing at
  all and would otherwise wait out the whole window.
- 15.5: Worth writing down: `cargo test 2>&1 | grep …` inside `$(…)` has
  silently truncated its output several times this session and reported
  failures that were not there. Capture the run to a file and grep the file.
- 15.6: `ENTER_OK`, and the TinyMUSH rule: anything you control, or anything
  marked. Refused in the words of the world — the containment check underneath
  says `#7 cannot be put inside #9`, which is no use to somebody standing in a
  room.
- 15.6: **The desktop was the real work, and the failure it guards against is
  not a blank screen but a stale one.** `room_view` returned `None` for anyone
  whose location was not a room, and `push_views` skips a `None` — so the
  browser would have been told nothing at all and sat there showing the room
  you had just left, with your own icon still standing in it. It now renders
  any container as a place, and a container's picture becomes the backdrop,
  because being inside something ought to look like it.
- 15.6: The map walks up to the enclosing room rather than giving up, for the
  same reason and with the same failure mode. Bounded by the object count: it
  runs on every command and a corrupt store could otherwise cycle for ever.
- 15.6: `log_in` sent anyone whose location was not a room home. Being inside a
  box is a place to be, and logging out of one should not tip you onto the
  floor — it now evicts only when where you were is gone, or was never
  somewhere anything could be.
- 15.6: Verified live: `ENTER_OK` lets a stranger in, the room is told, `here`
  still reaches the container from inside it, and `leave` comes back out.
- 15.7: **Right-clicking a thing offers its properties.** This is the way in
  that always exists: an object that answers its own double-click can open
  something that is not a window — or, deciding there is nothing to show,
  nothing at all — and then there is no title bar to carry the properties
  control. The Approval Gallery with an empty queue is exactly that case, and
  until now it could not be inspected by any means.
- 15.7: The listener moved to `document`. A window is appended to the body, so
  an icon inside an open folder never reached a listener on the desktop.
  Shortcuts and rooms on the map are offered the same menu, which is how a
  room's settings can be reached without standing in it.
- 15.7: **The map collapsed when dragged out of the grid.** The grid was what
  gave it a size; outside it, its own contents decide, and they collapse to
  almost nothing because the squares are fractions of a container that is no
  longer there to be a fraction of. It now carries the size it had, measured
  at the moment it is picked up — the last moment the grid is still deciding.
- 15.7: A test of mine broke for the second time on formatting rather than
  behaviour: it asserted `dragBy(mapPanel, mapPanel` and was tripped by that
  call being wrapped across lines. It asserts what the drag *does* now.
- 16.1: **The login page had one door and no picture.** It now has three — an
  existing character, a guest, and a new character — over the master room's own
  background. The master room is not a place anyone stands in, which makes it
  exactly the right thing to hang the world's front picture on.
- 16.1: `/splash` serves that background to somebody with no session at all,
  which is a boundary worth naming: `pictures::serve_public` returns the
  **approved** picture only, never the blur. A picture nobody has looked at yet
  has no business being the first thing a stranger sees, and the end-to-end
  test uploads a real one, watches `/splash` refuse it, approves it, and
  watches the same URL start answering.
- 16.1: **There were two copies of the login form** — the page on disk, and a
  Rust string literal used whenever a login was refused. Every control added to
  one had to be added to the other. `login_page_with_error` now reads the page
  and drops the message into an `<!-- ERROR -->` marker, so there is one form.
- 16.1: Guests are named after the periodic table, which has the two properties
  wanted: everybody recognises the words, and there are ninety of them against
  a limit of five. A guest nobody is using is emptied out, sent home and handed
  to the next visitor rather than the world growing a character every time
  somebody looks in — so the sixth *simultaneous* guest is turned away, not the
  sixth ever.
- 16.1: Nothing new was needed to keep a guest harmless. The `guest` profile
  already lists what a guest may type, and `@upload` and `@password` are not on
  it — so the picture quota and the password field both stay shut without a
  single check that mentions guests.
- 16.1: `connect guest` works as well as `guest`, because that is what somebody
  who has used a MUD before will type. The banner offers both.
- 16.2: **The backdrop was behind the page's own black.** `z-index: -1` is the
  obvious thing to write for something meant to sit behind everything, and it
  is wrong here: a negative z-index child paints below its *parent's*
  background box, and `html, body` paint an opaque `--backdrop` across the
  whole viewport. The picture had been served correctly the whole time — it
  looked exactly like an image failing to load, which is the worst kind of bug
  to have in a page nobody can render here. Asserted now rather than
  remembered.
- 16.2: A photograph is somebody else's picture and may be any brightness, so
  the card sits on a light gradient and casts a shadow rather than trusting
  whatever turns up behind it.
- 16.3: The properties control appeared on every window, including one showing
  somebody else's object — where the window is a read-only Details table, so
  the control promised an edit the server would then refuse. It asks `mine`,
  which is the same `perm::can(.., Write)` the server asks. Right-clicking
  still reaches the window, which is how a stranger's object is looked at
  without being told it may be changed.
- 16.3: A test broke for the fourth time on punctuation rather than behaviour —
  it matched the whole `properties:` line as a string and was tripped by the
  line being extended. It reads the expression now. Said last time that a
  fourth would prompt a pass over the rest; that is worth doing before the next
  page change rather than after it.
- 16.4: **15.7's map fix made things worse.** Measuring the map as it was
  picked up sounded right — the last moment the grid is still deciding — but a
  map that had already been dragged out under the *old* build came back with a
  position and no size, collapsed again, and then the grab measured the
  collapsed size and kept it for ever. The reported symptom was "the map no
  longer shows the grid of rooms", because a panel a few pixels wide shows one
  square and a direction button. The map data was never wrong, which is the
  part worth remembering: a layout bug read exactly like a data bug.
- 16.4: The size is now `--map-width` in the stylesheet, used by the desktop's
  map column and by the dragged panel, so there is one number rather than two
  ways of arriving at one. The height follows, since the squares are
  `aspect-ratio: 1`. A stale measured size on an existing character is simply
  no longer read, so a reload fixes it without anyone resetting anything.
- 16.4: 240px rather than the old 200px maximum, as asked.
- 16.5: **`quit` was not a command.** The telnet loop spotted the word before
  the dispatcher ever saw it, so a browser had no way to leave at all — exactly
  the drift one command table exists to prevent. It is a command now, the
  telnet stage says nothing special about it, and it is on all four profiles'
  lists because a character nobody can get out of is not a character.
- 16.5: **Closing the socket is not logging out.** The cookie is what gets a
  browser a socket, and a page whose socket closes asks for another one at
  once — so a logout that left the cookie valid put somebody straight back on
  the desktop they had just left. `log_out_completely` does both halves, and
  `@boot` goes through it too, where the same hole was open.
- 16.5: Found while wiring this: `deliver` routes through `presence`, and the
  boot ran *before* it. `@boot`'s "You have been disconnected." and every
  goodbye were being sent to a character with no sessions left, so nobody ever
  read them. Said first, then closed.
- 16.5: The page is told `goodbye` before anything closes. Without it a browser
  cannot tell being logged out from the server going away, and its reconnection
  loop would sit there retrying against a cookie that no longer works.
- 16.5: The shortcut is a three-line GOMTalk script rather than something the
  server knows about — a fair demonstration that the mechanism is worth having.
  `logout` with nothing after it means whoever clicked; a script may not
  disconnect anybody else unless its owner could `@boot` them, or a Logout
  object left lying about by God would be a way to turn anyone out of the world
  by getting them to click on it.
- 16.5: Twelve tests broke on the new object, all saying the same thing: the
  world has one more thing in it and every desktop has a Logout. The view
  tests' `bar` helper filtered the furniture *by name*, so seeding one more
  shortcut broke five tests that were not about it; it filters on `_TOOL` now.
- 16.6: **The properties control answered with the object's own view.** So
  pressing it on Admin drew Admin's folder again: the one window the control
  exists to reach was the one window it could not. `properties_event` says
  `properties` outright. The test that was meant to guard this passed all
  along, because the object it used had no `VIEW` of its own and resolved
  `auto` to the settings table anyway — it exercises a real folder now.
- 16.6: The script verb is `quit`, spelled like the command and like the word a
  MUD player already knows, and it takes nothing. Dropping the argument was the
  better half of the change: with nothing to pass there is no rule to get
  wrong, and no way to write a Logout object that turns somebody *else* out of
  the world. Booting another person is `@boot`, which asks God and says so.
- 16.6: A world that had already booted on 16.5 carries `logout the actor`,
  which no longer parses — so `seed_admin_tools` replaces that script the way
  it replaced Admin's, and only when it still matches what the server shipped.
  A Logout somebody has rewritten is theirs.
- 16.7: 240px was too big; 180px, three quarters of it. The column's floor came
  down with it — a floor above `--map-width` would make the column wider than
  the dragged panel, which is the two sizes disagreeing again by another route.
- 17.1: 17.1 and 17.2 of the plan landed as one commit. The module does not
  compile with only half of it, and a commit that does not build is worse than
  a commit that does two small things.
- 17.1: **Nothing was invented for the protocol.** `Wire::Text | Wire::Event`
  was already what a connection is sent and `ClientMessage` was already what a
  browser sends, so the split serializes two enums that were there rather than
  designing a third. That is the main reason to believe the boundary is in the
  right place: it was already load-bearing.
- 17.1: The frame carries a header *and* a body, rather than base64 in the
  header. Pictures travel this path — base64 would have been simpler to write
  and a third more to carry on the one route that exists to move photographs.
- 17.1: A length field is an instruction to allocate, so it is checked before
  either buffer is reserved. Without that, eight bytes on the wire could ask
  for four gigabytes.
- 17.1: End of stream between messages is `Ok(None)`, and a peer dying *inside*
  a message is an error. The difference is not pedantry: one is a restart
  handing over cleanly and the other is the world having crashed halfway
  through a sentence, and the gate must do different things about each.
- 17.1: `Rejoined` is a separate frame from `Opened` rather than a flag on one,
  because rebuilding presence after a restart must never announce that
  everybody has just connected. Two meanings, two names — which is what keeps
  it true when somebody edits this later.
- 17.2: `tls.cert`/`key` became `Option`, so "not configured" and "configured
  to the old default" can be told apart at all. Unset, the server looks beside
  itself and then in the data directory; set, the search does not run, because
  an operator who has said where the certificate is should not have the server
  quietly use a different one because a file turned up in the working
  directory.
- 17.2: **Half a pair is refused rather than replaced.** A renewal that wrote
  one file leaves exactly that state, and falling back to a self-signed
  certificate there would hide it for as long as it took somebody to notice the
  browser warning. The message names both paths.
- 17.2: The acceptor is no longer baked into the accept loop. `Certificates`
  holds it behind a lock and hands one out per connection, so a reload takes
  effect on the very next handshake — and **the swap only happens after a
  successful parse**, so a reload landing between the two files of a renewal
  leaves the working certificate serving.
- 17.2: SIGHUP is the trigger, because it is how every other service on the
  machine is told to re-read what is on disk — a renewal hook that already
  sends it needs no special case for GOM. `@restart` will call the same
  `reload()` in 17.5; that is what the holder was for.
- 17.3: The `Hub` lost `senders` and `closers` — a channel and a oneshot per
  connection — and gained one wire of `ToGate` frames tagged with a session id.
  That is the whole boundary: the world *names* connections, the gate *holds*
  them.
- 17.3: **The gate is still a task, not a process.** Deliberately: moving the
  boundary and moving the process are two changes, and doing both in one commit
  would mean debugging both at once. Everything the world does now goes through
  frames and nothing depends on the far end being nearby, so 17.4 replaces the
  channel with a Unix socket and `gate.rs` barely changes.
- 17.3: `Gate::rename` exists because a telnet connection is given a session id
  before anyone has logged in on it and another when somebody does. Detaching
  and re-attaching would have dropped the closer, and a connection with no
  closer is one `@boot` cannot end until the player happens to type something.
- 17.3: Clippy found a leak I had just written: `detach` had no callers, which
  meant the gate kept an entry for every connection that had ever ended. Both
  halves let go now — the world forgets the session, the gate forgets the
  socket — and telling only one of them was exactly the bug.
- 17.4: The login state machine moved off the telnet task and onto the `Hub`.
  A socket is a relay now — it reports that a connection opened, hands over
  what was typed, and says when it went away — and everything about what those
  *mean* lives in the half that holds the passwords. That is also the half that
  can be told, after a restart, what a surviving connection was doing.
- 17.4: **One name for one connection.** The session id used to change the
  moment somebody logged in, and the socket had to be moved between the two —
  an artefact of the world minting it. The gate names connections, because the
  gate is the only half that sees one from end to end; the world is replaced in
  the middle of it. `Gate::rename` was deleted along with its reason.
- 17.4: That change bit immediately, and the end-to-end tests caught it: for a
  few minutes the gate and `Presence` were *both* handing out ids from 1, so a
  browser and a terminal were given the same name and each was sent the other's
  room. `connect_with_id` now keeps `next_id` above anything handed to it, and
  a test says so.
- 17.4: `rejoined` is deliberately not `opened`: no banner, no prompt, no "has
  connected". A restart that announced everybody would fill every room with
  greetings for arrivals nobody made.
- 17.5: `WebSessions` moved from the `Hub` to the `Gate`. A cookie is what
  gets a browser back onto a socket, and sessions were only ever kept in
  memory — so leaving them in the world would have meant everybody logging in
  again every time the world was replaced, which is the one thing this split
  exists to prevent.
- 17.5: `log_out_completely` now says two things to two halves: `Close` ends
  the sockets, `ForgetLogins` ends the right to open another. That was already
  the rule; it is now split along the same seam as everything else.
- 17.5: `/logout` stopped touching the world entirely. Logging out of a browser
  is giving up a cookie, so it keeps working while the world is being replaced
  — which is exactly the moment somebody might reach for it.
- 17.6: The WebSocket task followed the telnet one. `ws::handle` — which
  reached for the world lock five different ways — became `Hub::message`, and
  the startup block became `Hub::browser_opened`. Both sockets are now relays,
  and the world has one small door: `opened`, `browser_opened`, `rejoined`,
  `input`, `message`, `closed`.
- 17.6: A malformed frame is still answered by the socket rather than the
  world. It is the page's bug, not the player's, and the world should only ever
  see frames it can act on.
- 17.7: Both ends are written against `AsyncRead + AsyncWrite`, so the whole
  protocol is tested over `tokio::io::duplex` in one process and runs over a
  Unix socket between two. Nothing in the link knows which, which is what lets
  the process split be tested before it exists.
- 17.7: **`ask` answers `Away` rather than waiting when there is no world.**
  That is the property everything else leans on: during a restart every browser
  mid-request gets a definite answer and can retry, instead of hanging for the
  thirty-second timeout. A page that is told something can say what happened; a
  page told nothing can only spin.
- 17.7: A world that says `GoingDown` is told apart from one whose socket
  simply ended. One is a restart to wait out and the other is a world that fell
  over, and the gate does different things about each — which is why the frame
  codec bothered to distinguish end-of-stream from a truncated read back in
  17.1.
- 17.7: Calls are answered on a blocking task and sent back on the *same*
  channel as ordinary output. Two of the six are deliberately slow — argon2,
  and decoding a photograph — and answering them inline would stop the world
  hearing anything anyone typed while a password was being checked.
- 17.8: The gate no longer holds a `Hub` at all. `AppState` carries a
  `WorldLink` instead, and the six things HTTP cannot answer alone — checking a
  password, making a character, a guest, the splash, a picture, an upload —
  became calls over the wire. Everything else the gate serves by itself, which
  is what keeps a restart from taking the login page down with it.
- 17.8: `pictures.rs` stopped importing axum. That is the clearest sign the
  seam is in the right place: the half that holds the world now decides *which
  bytes*, and the half that holds the socket decides what an HTTP response
  looks like, and neither needs the other's vocabulary.
- 17.8: `requester` is the cookie alone now. It runs on every request including
  every static file, and asking the world each time would put a round trip in
  front of the stylesheet. A cookie for a character who no longer exists is not
  left lying about either: the world says `ForgetLogins` when it turns somebody
  out.
- 17.8: **Twenty-seven tests failed on a 250ms timeout.** `read_available`
  waited the same short time for the *first* byte as for *more* bytes, and with
  a password check now behind a round trip the first byte crossed it. Those are
  two different questions — how long the server may take to start answering,
  and how long a gap means it has finished — and they now have two different
  answers. One timeout for both was always wrong; it only started showing.
- 17.8: Nothing is accepted until the world has said hello. The very first
  request would otherwise race the handshake and be told the world is away,
  which is true for about a millisecond and baffling to whoever gets it.
- 17.9: **GOM is two processes now.** `gom` binds the port, terminates TLS and
  keeps the cookies; `gom world --gate <socket>` holds the database, the
  journal and the scheduler. An operator still types `gom`; the gate starts the
  other and will start another when `@restart` replaces it.
- 17.9: `WorldLink`'s outbound channel is replaced rather than the link being
  rebuilt, so every connection and every HTTP handler keeps the same link
  across a restart and simply finds it working again.
- 17.9: The gate remembers who is on each socket — `ToGate::Identified` — for
  one purpose only: after a restart it is the only thing that *can* say, since
  the new world never saw anybody log in. Everyone logged in is reintroduced
  with `Rejoined`; anyone still at the prompt gets a fresh `Opened`, which
  costs a second banner and nothing else.
- 17.9: A crash backs off and a deliberate restart does not, and the failure
  count resets on a deliberate one — an operator may restart as often as they
  like without the gate deciding the world is broken. After eight failures in a
  row it stops trying and keeps serving, because a gate that exited too would
  drop every connection it exists to hold.
- 17.9: Two things this step exposed, both real. The world had no SIGTERM
  handler, so `stop_world` would have killed it between a change and the
  journal entry for it. And the harness's hard kill stopped only the gate,
  leaving a world running against a data directory the next test was about to
  open — the test suite now spawns into its own process group so a hard kill
  takes both.
- 17.10: **`@restart` works, and the socket that ran it is still there
  afterwards.** God only, doubly: it is on no profile's command list, so a
  player is refused before the command runs, and `only_god` inside it is the
  second lock on the same door.
- 17.10: The replacement binary is run with `--check` *before* this world gives
  itself up. A broken deploy is refused while there is still a world to refuse
  it, rather than discovered as a world that will not come back — and the
  refusal repeats what the new binary actually said, because an operator who
  has just deployed something broken wants to know what is wrong with it.
- 17.10: `ctx.restart` is a flag, like `boot` and `kill_script`. Ending the
  process from inside a command would leave the journal half written and the
  world lock held; a watcher outside does it once the output has gone out.
- 17.10: `GoingDown` is sent before anything closes, so the gate knows this is
  a handover and not a crash. It backs off after a crash and does not after a
  restart, and getting that wrong would make every restart slower than it needs
  to be.
- 18.1: **Measured, and the answer is not to build it.** Five hundred scripts
  all looping flat out cost **0.26 ms** of a 100 ms tick in a release build,
  and 1.76 ms unoptimised — 11.6 million statements a second either way. The
  `max_ops_per_tick` cap of twenty thousand statements is reached long before
  the CPU is: twenty thousand statements is **1.7 ms**, so the scheduler is
  bounded at under two per cent of one core *by design*, however many scripts
  exist and however many cores the machine has.
- 18.1: So threads would parallelise a sixtieth of one core, and they would do
  it by contending on the world mutex — which is shared with every command from
  every player, and is the thing that would actually get slower. `CPUS` is not
  landed either: a knob that does nothing is a promise the server does not
  keep.
- 18.1: If script load ever does become the problem, the number to raise first
  is `script.max_ops_per_tick`, not the number of threads. The measurement is
  kept as a test so the next person asking this question has an answer rather
  than an intuition.
- 19.1: **God had no theme to pick.** `defaults_for` runs when an object is
  *created*, which is right for anything created after an attribute existed and
  no use at all to anything created before it — and the settings window lists
  what an object *has*, so a missing attribute is not sitting at its default,
  it is absent. Every attribute added to the registry since a world was made
  was invisible on everything in it: `THEME`, `VIEW`, `TEXT`, `VISIBLE_TO`.
  Phase 15's plan claimed "the registry is read on load"; it was not.
- 19.1: `apply_missing_defaults` runs on every start, like `profile::seed` and
  `seed_admin_tools`, and only ever *adds*. A value somebody set is theirs, and
  an attribute whose spec has since been removed is left alone — forgetting a
  rule is not a reason to throw away what people wrote under it.
- 19.1: Three TLS tests failed on this run and were right to. They searched the
  working directory, found a real Let's Encrypt certificate sitting in the
  checkout, and used it. The feature worked exactly as intended; the tests were
  the thing at fault, for depending on what happens to be lying in the
  directory they run in. They take an explicit "here" now.
- 19.1: That certificate and its key were not in `.gitignore`. They had never
  been committed, and now they cannot be by an absent-minded `git add -A`.
- 19.2: Asked how a non-admin uploads a picture, and the answer turned out to
  be that it already works — an ordinary player gets two waiting to be
  approved, is refused the third with a message saying why, and gets a place
  back when one is approved. Now covered end to end rather than only in the
  admin path, which is all `desktop` exercised before.
- 19.2: A guest is refused, and that is worth a test precisely *because*
  nothing in the code says "guest": `@upload` is simply absent from the guest
  profile's command list, so a refactor could take the rule away without the
  word ever appearing in the diff.
- 19.2: The real gap was the README, which said who may upload and never said
  *how*. There is no command — you drag the file onto the thing — and what you
  may drop it on is what you control, which for an ordinary player means
  themselves and what they made.
- 19.3: Reported as a bug — `@reload` said "I do not understand" rather than
  refusing an unprivileged player — and the dispatcher was right: it checks
  permission before running and says "You are not allowed to @restart" for a
  command that exists. `@reload` simply was not one. It is now, because
  evidently it should have been.
- 19.3: It is the first thing to cross the wire the *other* way. The
  certificate belongs to the gate, and commands run in the world, so all the
  command can do is ask — and the gate answers straight down the asker's own
  connection, which it is already holding. A second request-and-response
  channel running the other way, for one message, would have been the wrong
  shape.
- 19.3: It says which of three things happened: re-read, could not (with the
  reason, and the old one still serving), or there was nothing to re-read
  because TLS is off. An operator who has just renewed a certificate and typed
  this needs to know which — "done" when nothing happened is the worst of the
  three.
- 19.4: **`@restart` did not restart.** Asked what it differed from `@reload`
  by, went to check, and found the world announcing that it was going down and
  then not going: `watch_for_restart` returned after sending `GoingDown`, but
  `serve_gate` was still awaiting `run_world_side`, which waits for the gate to
  close the socket — while the gate, having been told a restart was coming,
  waited for the world. Both halves politely waiting for the other. It is a
  `select!` now, and the watcher returning is what ends the world.
- 19.4: **Every restart test was passing vacuously**, and the helper is why:
  it waited for `look` to say "Limbo", which the world *being replaced* answers
  perfectly well in the moment between `@restart` and its own exit. A test that
  a restart happened has to look at something only a second world could have
  produced, so it now waits for the gate's own log line first. Verified by hand
  as well: the world's pid changes, and the connection that ran the command
  walks into a room it dug beforehand.
- 19.4: The user had asked for the certificate to be re-read at `@restart`
  time, and it was not — the certificate lives in the gate, and `@restart`
  replaces the world. I had said otherwise in passing, which was wrong. The
  gate re-reads it before starting each replacement world now, so a restart
  re-reads everything that comes off disk rather than everything except one
  file. A failed re-read changes nothing and does not stop the restart.
- 19.5: **The third of the same bug in a row.** `profile::seed` only ever
  *creates* a profile, so a world made before `@upload` was added to the
  `player` list kept the list it was written with — and an ordinary player was
  told they were not allowed to upload by a rule nobody had chosen. Same shape
  as the attributes in 19.1 and the Admin script before that: seeded once,
  never revisited.
- 19.5: `upgrade_builtin` adds **commands only, and only adds**. Scopes,
  priority and description are left exactly as they are — they are the fields
  an operator is most likely to have tuned, and an upgrade that reset them
  would be worse than one that never ran. A profile somebody made themselves is
  not touched at all.
- 19.5: The one thing it can do that an operator might not want is hand a
  built-in profile back a command they deliberately removed. It says so in the
  log, and the answer is to make a profile of your own rather than to edit one
  the server keeps up to date.
- 19.5: Tested through a real `@restart`, because the upgrade runs when a world
  is *loaded* — which is the path a live database takes and a fresh test world
  never does. That is exactly where the last three of these hid.
- 19.6: **`@restart` refused every restart that mattered.** `current_exe` reads
  `/proc/self/exe`, which names the *inode* a process started from — and a
  rebuild unlinks it, after which the path comes back as
  `.../gom (deleted)`. That is the one moment `@restart` exists for: you build,
  then you restart to load what you built. It checked a file that no longer
  existed and refused.
- 19.6: The supervisor had it worse and quieter. `spawn_world` used the same
  call, so a gate that had been running across a rebuild could never start a
  world again — eight failures, a backoff, and then giving up, with nothing in
  the message to suggest the path was the problem.
- 19.6: The path is taken once at startup, while the file is still the file,
  and that path is where a new build lands. The `" (deleted)"` suffix is
  stripped too, for a process started from a path that had already been
  replaced.
- 19.6: Verified by doing it: started a server, `cargo build` underneath it —
  `/proc/<gate>/exe` duly read `(deleted)` — then `@restart`, which worked. The
  two processes afterwards say the whole design in one line: the gate still on
  the old, deleted binary because it holds the sockets, and a new world on the
  new one.
- 19.7: Reported that God saw no shortcuts while an ordinary account saw
  Logout. Could not reproduce: `shortcuts_view` has one viewer-dependent
  filter, `VISIBLE_TO`, which names a *command* — and God may run every
  command, so nothing in it can hide a thing from God that it shows a player.
  A test now says so with both connected to one server at once, which is the
  direction the report was the wrong way round of.
- 19.7: Left open, and honestly. The likeliest explanation is the deadlock
  fixed in 19.4: a browser whose world went down and never came back holds a
  socket that nothing is answering, and shows whatever it was showing. That
  would make it a symptom already fixed rather than a bug still present, but
  it is a guess until the reporter says otherwise.
- 19.8: **Approving a picture appeared to do nothing.** `/picture/42` is the
  same address whether it serves the blur or the photograph — the server
  decides that per viewer, on the bytes, which is right and is what makes the
  rule enforceable. But it meant approving one changed no view, so nothing was
  resent; and the browser had the blur cached for five minutes anyway. Two
  causes, one fix: the address now carries a version.
- 19.8: The version covers state *and* upload time, because approving is not
  the only thing that changes those bytes — replacing a picture leaves the
  state alone. It is a hash rather than the values, so the URL stays short and
  says nothing about what is behind it: the rule about who may see an
  unapproved picture is still asserted on the bytes, and this only decides when
  to go and ask again.
- 19.8: Four tests asserted the exact URL and now assert *which picture*. That
  is the right assertion either way — the version is a detail of when to fetch,
  not of what is being pointed at.
- 19.8: `1 picture(s) approve d.` was the script joining the button's name to
  `"d."` with the operator that puts a space between its halves. The other
  button said `rejectd`, which nobody had read. It says what it did now, in
  words, and an older gallery is brought up to date the way the Admin and
  Logout scripts are.
- 19.9: `who` lists a row per **connection**, not per player. One character in
  two places is two rows, because a single row could not say that the browser
  has been idle an hour while the terminal is being typed at. The count line
  says both numbers when they differ, so the rows and the total cannot appear
  to disagree.
- 19.9: TinyMUSH's four messages, chosen by the connection count *after* the
  change: connected, reconnected, partially disconnected, disconnected. The
  wording is the hub's decision rather than something each of the four callers
  spelled out, which is what stopped them drifting.
- 19.9: **A reset connection was a ghost.** Writing this found it: a client
  that goes away while the world still has output queued produces a reset, not
  a polite close, and the read was `read?` — which returned from the connection
  task and jumped clean over the cleanup. The world was never told, and the
  character stayed in `who` for ever. A ghost `@boot` could not shift, because
  booting closes a connection and that one was already gone.
- 19.9: That is the *ordinary* way a window closes, not an exotic one — which
  is why the two-window test could not see a partial disconnection until it was
  fixed. The test that found it drops a socket with output pending on purpose.
- 19.10: A character nobody is connected to is no longer listed by `look` or
  drawn on the desktop. Their body is still there — it has to be, or there
  would be nothing to come back to — but a room full of sleepers is a room that
  looks busy and is empty.
- 19.10: **`examine` is the exception, and it needed no change at all.** It
  already listed everything a place holds, without asking who is at a keyboard,
  because that is what somebody who owns a place needs. The rule and its
  exception turned out to be the difference that was already there between
  looking around and asking.
- 19.10: The viewer is always drawn, even when their own connection has gone —
  the moment between a window closing and the world hearing about it would
  otherwise be a room with a hole where you are standing.
- 19.10: Left alone deliberately: resolving somebody by *name*. `give sword to
  Ada` still finds her while she sleeps, and `page` always could. "Not in the
  room" is about what is listed; making it about what can be named would break
  handing things to somebody who has stepped away, which is not what was asked
  for.
- 19.11: "The world is restarting" is a promise; "the world is back, running
  this" is an observation. `@restart` now says what is running and what it is
  about to load *before* it goes, and the gate tells whoever asked once the new
  world has greeted it — the answer can only come from the world that replaced
  theirs, which has never heard of them, so the gate remembers across the gap.
- 19.11: It says "the same build as before, so nothing new was loaded" when the
  binary has not changed. That is the more useful of the two messages: it means
  you forgot to build, and would otherwise be hunting for your change in a
  server that never had it.
- 19.11: **The build stamp is a time, not a digest, and the first attempt was
  wrong.** Digesting a 170 MB debug binary cost a second and a half of every
  start; sampling its ends instead was cheap and *broken* — a real one-word
  change to this server left the length and both ends identical, so it would
  have reported "the same build" for a binary that had genuinely changed. A
  modification time is cheap, correct, and answers the actual question better:
  somebody who has just built is asking "is this the thing I made a minute
  ago?", which a timestamp answers and two hex strings do not.
- 19.11: **A reconnected page was never redrawn.** `rejoined` attached the
  session and told it nothing, so a browser kept whatever the *old* world last
  sent — including people who were connected to it and are not connected to
  this one. It is sent a fresh `hello` and a full push now.
- 19.11: No page reload, and none is needed: the page's own assets are served
  by the **gate**, and the gate is not what `@restart` replaces. Reloading
  would throw away scrollback, scroll position and open windows to fetch files
  that are known not to have changed.
- 20.1: Framing needed **carrying, not implementing**: icons already drew with
  `background-size: cover; background-position: center`, so zoom and centring
  are those two properties with the numbers coming from the object. Three
  `Int` attributes rather than one `"30% 65%"` string, because the registry
  then validates them and the settings table draws three number editors for
  nothing — the editor to come is a nicer way to set what you could already
  type.
- 20.1: The default is exactly what the plain rules did before — 100, 50, 50 —
  so 19.1's fill-in cannot rearrange the pictures in an existing world.
- 20.1: Every picture the page draws now goes through one `paint`, and a test
  counts the places that set a background image and holds it at one. Framing
  carried on the view and ignored by one element would be worse than not
  carrying it.
- 20.1: The picture *window* became a painted box rather than an `<img>`, so a
  portrait cropped to a face on the desktop is cropped to a face when opened.
- 20.2: The properties window opens with the object's picture — its own, or
  its icon when it has none — framed the same way it is framed everywhere else.
  The words sit beside it, and fall underneath by **wrapping** rather than at a
  breakpoint: the window is dragged to whatever width somebody likes, and a
  number chosen here would be wrong at some of them. The test asserts the
  absence of a media query, because that is the thing that would rot.
- 20.3: **The mechanism needed no protocol change at all.** `Wire::Event`
  carries whatever JSON the page can read, and the page already switches on
  `type` for rooms, windows and panels; an editor is one more kind. Adding
  another later is a name in `EDITORS` and a case in one switch.
- 20.3: `EDITORS` is a closed list on purpose. The name *is* the contract —
  the page draws the widget — so a name it has not learned would open an empty
  window that looked like a bug. It says so instead, which is the case a
  newer world talking to an older page is meant to survive.
- 20.3: Three ways in, one builder: a script's `edit "picture" of #42`, the
  page's `Edit` message, and clicking the picture at the top of a properties
  window. The payload is built by the half that knows who may read what.
- 20.4: The editor paints its stage with the same `paint` the desktop uses, so
  what is on screen while dragging *is* what will be saved rather than a
  preview to keep in step. Dragging moves the picture and not the window onto
  it — the position percentage goes *down* as you pull right, and getting that
  backwards is the difference between a picture and a scrollbar.
- 20.4: **Quiet commands.** Three "Set." lines in the world's own voice, for
  something done with a mouse, in a window already showing the result. `quiet`
  suppresses the confirmation and *not* the refusal — `Outcome::Ran` never
  distinguished the two, as its own comment admitted, so the failure is
  recorded on the `Ctx` — and it is quiet only for the person making the
  change: whatever the command said to the room still reaches the room. The
  settings table had the same noise on every keystroke and is quiet now too.
- 20.5a: `POST /tokenise` is answered **by the gate**, because the lexer is
  pure — text in, tokens out. So syntax colour goes on working while the world
  is being replaced, and there is exactly one definition of GOMTalk: the
  colours cannot drift from what compiles, because they come from the thing
  that compiles it. Proved across a real `@restart`.
- 20.5a: `Token` gained a `len`. A span is not recoverable from a token
  afterwards — `1.50` and `1.5` are the same number, and a quoted string has
  lost its quotes and had its escapes resolved — so the lexer records the width
  while it still knows.
- 20.5a: Half-written source is coloured rather than refused, with a note
  saying where it stopped making sense. That is the ordinary state of a script
  being typed, and colours that flickered away on every unclosed quote would be
  worse than none.
- 20.5a: Words are returned as written rather than classified. Which words are
  keywords is the *parser's* business — this language has no reserved words —
  so a lexer that sorted them would be inventing a rule the language does not
  have. The page colours the short list it recognises.
- 19.12: `go home` now means `home`. Somebody who has learned `go north` should
  not have to discover that home is the one place you cannot `go` to. Checked
  before the exits, so a room with a door called "home" cannot quietly take the
  word.
- 20.5b: A textarea over a coloured backdrop, not a contenteditable. The text
  is a real textarea, so selection, undo and every keyboard on earth work
  without being reimplemented — and if the colour never arrives, the editor
  still edits. The `.catch` is not politeness: the world may be being replaced
  mid-keystroke, and typing must not stop because a fetch did.
- 20.5b: The two layers have to agree on **every** metric — font, size, line
  height, padding, wrapping — or the colours drift off the characters they
  belong to. Set once, inherited by all three, and asserted.
- 20.5b: The keyword list lives in the *page*, not the lexer. GOMTalk has no
  reserved words: the parser decides when a word is doing a keyword's job. So
  the list is a hint about what to colour, and a variable called `count` is
  coloured and still works — which is the honest way to say "no reserved
  words" in an editor.
- 20.5b: Saving sends `@program #N=` and then a line at a time, which is what a
  person types. The line that worried me carries an `=`; `split_eq` takes the
  *first*, so the rest arrives whole — proved end to end rather than reasoned
  about, since getting it wrong would silently truncate scripts.
- 20.6: `build` flattens a position into prose — right for telling somebody at
  a terminal, useless to an editor that wants to point at the line. Both halves
  of the front end already carried one, so `compiler::check` hands the fault
  over intact instead of making anybody read it back out of a sentence.
- 20.6: It is the *same two steps* the server takes before it will run a
  script, and a test says so for four sources: an editor that marked one good
  which `@program` then refused would be worse than one with no checking at
  all.
- 20.6: Answered by the gate alongside the colours, so it costs no extra round
  trip and keeps working while the world is away. Marked in the gutter as well
  as written out — a message that names a line you then have to find is half an
  answer.
- 20.6: The mark is a wash of the theme's own `--error` rather than a fifth
  colour every theme would have to remember to define.
- 20.7: Two objects in the master room, each a **two-line script**, and that is
  the point rather than an economy: the widget is page code because a script
  gets ten statements a tick and a drag fires sixty events a second, so what a
  script does is *name* an editor and say what to open it on. A test holds them
  to three lines, because the moment one grows past that the mechanism has
  stopped being one.
- 20.7: The script editor opens on **itself**, so the first thing it shows is
  the two lines that opened it. Seeded through `seed_admin_tools`, which
  already runs on every start and already knows how to add what an older world
  lacks.
- 20.8: **The editors opened nothing at all.** `classList.add` throws on a
  string containing a space, and `openEditor` passed two classes in one —
  taking the whole window with it, silently, because an exception in a message
  handler goes to a console nobody was reading. Every caller before it had
  passed a single class, so nothing had ever tripped over it.
- 20.8: Found by driving a real WebSocket against a real server rather than by
  reading: the server was plainly sending the editor, which said the fault was
  in the page and narrowed it to the few lines between arriving and being
  drawn. Every page test passed throughout — they read the source, and this
  was a runtime throw.
- 20.8: `makeWindow` splits on whitespace now, so the next caller with two
  classes gets what it asked for rather than nothing.
- 21.1: An editor that saved and then sat there is asking to be saved twice.
  `makeWindow` hands back a `close`, and the picture editor uses it. The script
  editor deliberately does not: you keep working in it.
- 21.2: The three framing numbers left the settings table. Nobody types a crop
  — you drag the picture until it looks right — so the window points at the
  editor and `@set` still takes them from anybody who would rather type. A list
  beside the specs rather than a field on each of the forty-one, which would
  have been forty-one edits to say one thing about three of them.
- 21.3: The app asked which picture rather than assuming. **Owned, not merely
  controlled**, and the distinction is the reason: controlling something is a
  permission question asked per object, and answering it for every object in a
  world would be a great deal of work for a list nobody asked to be exhaustive.
  Owning is a field, and it is what "my pictures" means to the person asking.
  Capped at two hundred.
- 21.3: A list is never quite what somebody wants, so a name can be typed
  instead — resolved by the **world**, because resolving a name is a permission
  question and the page is in no position to ask it. Yours by name first, then
  whatever the name means where you are standing, which is what every other
  command would have done with it.
- 21.4: Listing somebody else's asks `perm::may_moderate` — the same question
  the Approval Gallery asks, so there is one answer to "is this an
  administrator" rather than two that can disagree.
- 21.4: The editor hiding its controls is a courtesy, not a boundary: the page
  is somebody else's computer. A test sends the change anyway, from somebody
  who does not own the object, and watches the world refuse it.
- 22.1: The right-click menu had a fixed `z-index: 40`, and the window counter
  starts at 20 and climbs on every window opened *or raised*. So after twenty
  of either, the menu opened behind the windows — and right-clicking an icon
  inside an open folder is exactly the case the menu was extended to cover in
  15.7. It takes the next height from the same counter the windows use, which
  is the only number that can be right. Nothing can climb over it while it is
  open: a menu closes on the next click, and raising a window takes one.
- 22.2: Somebody who connected after the icons had been arranged had no saved
  position, so their icon fell back into the **column** — which starts in the
  same corner the grid does, underneath the icons already there. A desktop that
  had been tidied got untidy again every time anybody arrived.
- 22.2: The grid lived inside `snapToGrid` as four locals, which was fine while
  snapping was the only thing that knew about it and stopped being fine the
  moment somebody else needed a slot. It is named once now, and snapping and
  placing cannot disagree about where the slots are.
- 22.2: The **first free** slot, not the next one along: a hole left by
  somebody who has gone is filled before the grid grows. And only once
  something has been placed — with an empty layout the column *is* the
  arrangement, and it neither overlaps nor needs help.
- 22.3: `ICON` and `PICTURE` left the settings table. Their *values* are
  addresses the server chose — `/picture/42` for an upload, `/assets/…` for art
  that shipped — so a box inviting somebody to edit one by hand is an
  invitation to break a picture and no way to fix one. The window shows the
  picture and a way to change it instead; `@set` still takes them.
- 22.3: `VIEW` is a Thing's now. Opening a player shows who they are, and a
  room will want its own list of views one day — inventing it before anybody
  has decided what is on it would mean living with the guess.
- 22.3: Changing what a spec applies to leaves the old values behind on
  everything that already had them, so the settings table also skips an
  attribute whose spec does not apply to *this* kind of object. Without that, a
  stale `VIEW` on a player would have been offered as a plain text box — the
  one editor that fits anything and validates nothing.
- 22.3: The desktop's own right-click offers the room's properties. The desktop
  *is* the room — its background, name and description are all set there — and
  the only way in was to find the room on the map and right-click that instead.
  `RoomView` carries `mine` so it is offered to whoever can act on it.
- 22.3: Aqua closes on the left, which is the order the system it is named
  after has always used and the one its colours already assumed: the red light
  is the leftmost. Reordered in CSS rather than in the markup, because the DOM
  order is right for the themes whose controls sit on the right.
- 16.1: Ran `cargo fmt` and it reformatted the whole codebase — this project has
  never been rustfmt-clean, and the house style keeps method chains on one line
  past rustfmt's 60-column `chain_width`. Reverted all of it and reapplied this
  step's work onto the unformatted originals, so the diff is the change and
  nothing else. Not worth adopting a `rustfmt.toml` mid-phase; worth knowing
  before anyone runs it again.
- 22.4: The art shipped at 2560px while `media::BACKGROUND_EDGE` scales every
  *upload* to 1440 — so the server's own rule was stricter than what it served.
  `fetch-art --reshape` re-encodes in place rather than re-downloading: 3.75 MB
  to 1.42 MB, and the largest single file from 1149 KB to 351 KB. Measured
  before anything was built, which is what said the JPEGs were the problem and
  the JavaScript was not.
- 22.4: Static files gzip if they are text and the browser asked, and carry an
  `ETag` from length and mtime with `Cache-Control: no-cache` — which means
  keep it and revalidate, not refuse to keep it. Pictures are left alone: a
  JPEG gains nothing from gzip and pays for it twice.
- 22.4: The loading box is styled in `index.html` rather than in
  `desktop.css`. Putting it in the stylesheet would have made it appear only
  once the 48 KB stylesheet had arrived — that is, only after the part of the
  wait it exists to cover.
- 22.4: The desktop is hidden by `class="loading"` that the script removes,
  never by an inline style. The failure mode of a class is a desktop shown too
  early; the failure mode of an inline style is a page that shows nothing at
  all if the script does not run, and those are not the same size of mistake.
  For the same reason the socket's `close` handler reveals it too — otherwise a
  connection that cannot be made leaves a box saying "connecting" on top of the
  message explaining why.
- 22.4: The backdrop is fetched into a detached `Image` and painted on `load`,
  and the desktop is revealed on the first `room` rather than on the picture.
  Waiting for the backdrop would have put the seconds straight back; it was
  always the largest thing on the page by an order of magnitude.
- 22.5: The page was never slow — the server was answering every request in
  single-digit milliseconds the whole time. What was slow was a browser
  *preconnect*: browsers open TCP connections speculatively, while somebody is
  still typing an address, and send nothing on them until they have a request.
  A connection quiet for longer than `protocol_detect_ms` was taken for telnet
  and sent a MUD banner, so the browser's eventual request got MUD text where
  an HTTP response should have been, threw the connection away and retried —
  across the whole six-connection pool, on the first load, which is exactly
  when the pool is cold and the speculation heaviest.
- 22.5: Silence cannot be told from silence, so the deadline cannot be removed
  — a real telnet client sends nothing on connect either, verified rather than
  assumed. The default went 250ms to 2s, which errs towards the browser
  because the two costs are not equal: a telnet user who types anything is
  served instantly and only waits for the *banner*, while a browser that gets
  this wrong loses whole seconds to recovery.
- 22.5: And when it is wrong anyway, it is wrong cheaply: an HTTP request line
  arriving at the login prompt closes the connection in silence instead of
  answering it with MUD text. A clean close is something a browser recovers
  from at once, on a fresh connection that will classify correctly. The match
  is the whole request line — method, target and version — so `get lamp` and
  `connect God secret` stay perfectly ordinary things to type.
- 22.5: Two connections onto one character are two windows, not one screen
  shown twice. `Delivery` carries an `Audience`: `Personal` goes only to the
  connection that typed, `Room` to every connection a bystander holds, and
  `Echo` — what the room heard, addressed to somebody left out of it — to the
  actor's *other* windows. So `say hello` in a terminal puts `You say "hello"`
  there and `Alice says "hello"` in the browser.
- 22.5: `to_room` records the echo itself, because it is the only place that
  knows what the room actually heard, and only for people genuinely in that
  room — `except` also names people who were never there. With no origin
  connection — a script, a scheduler tick — every line goes to every window,
  since there is no "the one you asked from" and picking one would hide half
  of what the world says.
- 22.6: Zoom goes below 100 now, which is the direction it never went: the
  range started at its own neutral point, so a picture could only ever be
  cropped in. 25 to 400, with 100 still meaning "just fills the frame" — the
  default is untouched, so nothing already framed moves.
- 22.6: The reason this was not a one-line change is that 100 mapped to CSS
  `cover` and everything else to a percentage of the box *width*, which are
  two different scales. 100 to 99 would have jumped, not stepped: for a wide
  picture in a tall box, cover can be 300% of the width. `cover` is a rule
  rather than a number and CSS offers no way to ask for a fraction of one, so
  `paint` now works out which edge the picture is held by and scales along
  that edge alone — `<n>% auto` or `auto <n>%`. One axis rather than two
  pixel measurements, so a window resized afterwards still frames the picture
  the way it was set.
- 22.6: A picture drawn smaller than its box *tiles* unless told not to, and
  at `cover` that could never happen — so several of the elements pictures are
  drawn on had no `no-repeat`. Set in `paint` rather than in five rules,
  because `paint` is the one place any picture is drawn.
- 22.6: The page's slider range and the attribute's range are asserted equal
  by a test that reads both. Two statements of one rule, and only one of them
  refuses a bad value: a slider that went lower would let somebody drag to a
  number rejected on save, which looks like the editor losing their work.
- 22.7: `shrinkToFit` re-encoded every oversized picture as JPEG, and JPEG has
  no alpha channel at all — so a cut-out went in and a rectangle came out,
  filled with whatever colour had been hiding under the transparency. The
  server then stored exactly what it was given, correctly, and nothing
  downstream could tell it had ever been see-through. Found while answering a
  question about a white background that turned out not to be this bug.
- 22.7: Transparency is decided by reading the pixels, not by the file's type.
  A PNG is not the same thing as a picture with a transparent background —
  most PNGs are perfectly opaque, and re-encoding those as PNG would cost
  several times what a JPEG does for nothing. Sampled at 128px, which cannot
  miss transparency that matters: scaling averages the alpha, so any real
  see-through region still reads under 255.
- 22.7: PNG is lossless and has no quality to give up, so for a transparent
  picture size is the only thing there is to give. The quality ladder becomes
  a single rung and the existing shrink-and-retry does the rest. In practice
  this rarely bites — a cut-out is flat colour and large empty regions, which
  is what PNG is best at — but a *photograph* with an alpha channel will end
  up smaller on screen than an opaque one would, because it has to fit in the
  same two megabytes with no lossy step available.
- 22.7: The upload's `Content-Type` now says what was actually made. The
  server sniffs the bytes and never took it on trust, so nothing depended on
  it — but an untrue header is a lie waiting to be believed by whatever reads
  it next.
- 22.7: The media test now asserts the *thumbnail* keeps its transparency too,
  and that the alpha is genuinely used rather than a channel full of 255s that
  `has_alpha` would report just the same. The thumbnail is what the desktop
  actually draws, so a fix proven only on the full size would have been a fix
  where nobody was looking.
- 22.8: Framing is for icons and thumbnails. Opening a picture now shows the
  whole thing — `showWhole`, which is `contain` and no position at all. The
  window you open to look at a picture was the one place the crop should never
  have applied: it made the one place somebody went to see a picture the one
  place they could not.
- 22.8: `contain` rather than `cover`, which is the substantive half. `cover`
  fills its box by cutting off whatever will not fit, so even at a zoom of 100
  the opened picture was cropped to the window's 4/3 — the framing numbers were
  only the visible part of it. A picture whose shape does not match the box now
  gets space around it.
- 22.8: Everything else still frames, and that is the half easy to break by
  fixing the first: icons, the shortcut bar, list thumbnails, the properties
  portrait, and the picture editor's own preview — which would otherwise show
  something different from what it is editing. Asserted by name, so narrowing
  the rule cannot quietly become throwing it away.
- 22.8: The "every picture is drawn in one place" invariant became "one of
  two", naming both. Weakening it to a range would have given up what it is
  for; the point is that a *third* way to draw a picture is an element
  ignoring framing by accident rather than on purpose.
- 22.9: The properties window has a name field. It sends `@name`, the command
  a person would type, so permission and validation are asked once in the one
  place — and it is offered only when `mine`, the same `Access::Write` check
  that decides whether any other row is editable.
- 22.9: `@name` takes the name and its aliases *together*, and omitting the
  aliases clears them — which is the only way to clear them, since there is no
  `@alias`, so that has to stay true. A window sending the name alone would
  take a lamp answering to `lantern` and leave it answering to nothing, as a
  silent side effect of correcting a typo. So `ObjectView` carries `aliases`
  and the field sends them back with the new name. Proved by a round trip
  rather than by reading the command.
- 22.9: A name may contain a semicolon and `@name` has no way to escape one,
  so such a name cannot be expressed through the command at all. Refused in the
  field, where the reason can be given, rather than sent and quietly cut in
  half at the first `;`.
- 22.9: The field reopens the window after saving, like the attribute rows do,
  because the world does not always take what was typed at it — a player name
  already in use is refused, and a field left showing it would be reporting a
  rename that did not happen.
- 22.9: Shown only when it can be changed. The title bar already says what the
  object is called, so a second copy that could not be edited would be a label
  pretending to be a field.
- 22.10: A dropped object landed on top of an icon already there. Free space
  was worked out by asking which grid slot each placed icon was *nearest*,
  which was wrong in both directions: an icon dragged between slots claimed
  one and covered as many as four, so its neighbours still read as free — and
  an icon dragged below the last row had no nearest slot at all. `slotOf`
  answered `null` for it, `null` was treated as "takes up no room", and the
  next arrival was placed straight on top. Dropping something while your own
  icon sat low on the desktop did that every time.
- 22.10: Replaced with a real overlap test against the space each icon
  actually occupies, which handles both cases without knowing about either.
  `slotOf` is gone; `slotAt` still generates the candidates, so snapping and
  placing still agree about where the slots are.
- 22.10: The footprint includes the icon's own `ICON_SIZE`, which goes to 512
  — "one grid step" is not the size of every icon, and a large one would
  otherwise be stepped over and landed on. Never *narrower* than a step,
  though: two icons a step apart do not touch, and that gap is what makes an
  arrangement look deliberate rather than merely non-overlapping.
- 22.10: The search is bounded by how many slots the window actually has. A
  covered desktop must not be searched for ever; past the end, icons stack in
  the corner as they did before any of this existed.
- 22.11: A zoom just changed did not show until a hard reload. My own
  regression from 22.6: framing needs the element's box to know which edge the
  picture is held by, and an icon is painted while it is being *built* — before
  it is on the desktop, when it has no box at all. `paint` gave up there and
  left `cover`.
- 22.11: It hid behind the first paint working. A picture the browser has not
  got yet is measured in a load callback, by which time the element is on the
  page; every paint afterwards reads a remembered size, answers synchronously,
  and finds nothing to measure. So it worked once per picture and never again
  — and a reload hard enough to empty the picture cache made it work once more,
  which is exactly the shape of the report.
- 22.11: Fixed by waiting for a box rather than giving up on one — a
  `ResizeObserver` that disconnects as soon as it has applied the framing.
  Every paint stamps the element, and a measurement whose stamp no longer
  matches is dropped, so an answer arriving after the element has been
  repainted cannot undo the newer drawing.
- 22.11: A picture window is now the shape of its picture. It was `width: 100%`
  and `aspect-ratio: 4/3`, so anything shaped differently got bars — the window
  was a fixed shape and the picture had to fit it. Giving the picture a real
  size gives the window one, since the window shrink-wraps its contents.
  Capped at 40% of the viewport each way and never scaled *up*, so a small
  picture keeps its own size and sits in the width the title bar needs. That is
  the one case where a border is the right answer.
- 22.12: A picture waiting for approval is blurred for *everybody* now,
  moderators included. A moderator who saw every pending picture clear had no
  way to tell, looking at a room, that anything was waiting at all — the queue
  was the only place it was visible. Blurred, the desktop itself says what
  needs attention.
- 22.12: The one exception is reviewing one, and it takes two things: a request
  that says so, and a viewer who may actually approve. The flag rides in on a
  URL, so it is a request and never a permission — the world checks who is
  asking, in the process that holds the world, and gives the uploader the blur
  however they spell the address.
- 22.12: The approval gallery gets the flag automatically: the panel item
  builder adds it when the picture is pending *and* the script's actor may
  moderate. So the queue is a queue of pictures rather than a wall of blurs,
  without a word of the language changing. It is a line rather than a law — any
  script building a panel gets the same treatment — but the line only ever
  moves what a moderator sees, never what anybody else does.
- 22.12: An approved picture carries no marker, so it is not fetched twice
  under two addresses.
- 22.13: Reviewed the permission path after a report of renaming a room
  without owning it, and found it sound. The chain is single: the window's
  name field and every settings row are gated on `ObjectView.mine`, which is
  `perm::can(.., Access::Write)`; `@name` and `@set` both go through
  `target()` -> `controls()` -> the same `can`. There is no `NAME` attribute,
  so a rename cannot go round `@name` through `@set`.
- 22.13: The evidence in the live database: room #2 is owned by #1, and #1 is
  God — `_PROFILES='god'`. `can` returns true for God before it looks at
  anything else, by design. The other characters hold `player`, whose write
  scope is `Own`. So the rename was God's, and correct.
- 22.13: Written down as two tests rather than a conclusion, because "the
  window should not offer it" and "the world should refuse it" are separate
  promises and either alone is not enough. Both directions: a room somebody
  else owns offers nothing and refuses the command, and a room you *do* own
  still renames — a check that refused everything would pass the first test
  and be useless.
- 23.1: **A real GOMTalk bug, found by writing something big enough to hit it.**
  Every counted loop stored its limit in one hidden variable called
  `repeat limit`, so a loop inside another wrote its own limit into the shared
  slot. The outer loop then finished against the inner one's number — and
  because an inner limit is usually the *smaller*, the outer loop ended early
  and silently, having decided it was done. Nothing errored. A handler drawing
  a board for each of two players drew one board and reported success.
- 23.1: The fix is a numbered hidden name per compiled loop. The space in
  `repeat limit 3` is what keeps it out of a script's reach, and the number is
  what keeps loops out of each other's. Nesting to any depth now works, and
  four tests say so — including the exact shape that found it, an inner loop
  whose limit is zero.
- 23.1: The per-script budget went from ten statements a tick to a hundred.
  Ten was chosen out of caution before anything had been measured; the
  measurement in 18.1 says `max_ops_per_tick` bounds the whole scheduler at
  under two per cent of one core *whatever this number is*, so the cap is what
  protects the server and this only decides how much of it one script may take
  at a time. At ten, anything that had to draw something took seconds to do it.
- 23.1: Raising it exposed that the tick cap was only checked *between* slices,
  so one script could carry a tick past it by most of a slice. Invisible while
  a slice was a statement or two, and the whole point of the cap once a slice
  is a hundred. A slice is now clamped to what the tick has left, and a
  squeezed slice costs a script nothing on the next tick.
- 23.1: `columns` and `highlight` on panels. Both general: a fixed number of
  items to a row, and an item the script has marked as standing out. Neither
  knows anything about Connect Four.
- 23.1: The game is GOMTalk. Its board is sixty-four cells in one attribute
  rather than eight rows in eight, because GOMTalk cannot name an attribute
  from a variable — `the R4 of me` is fixed when the script is read, so a loop
  over rows could not reach them.
- 23.1: Nine tests play it: a challenge that has to be accepted, a decline that
  leaves the board alone, a disc falling to the bottom, a second stacking on
  it, playing out of turn, a full column refused without costing a turn, four
  in a column, four across, and the room being told in text. They drive the
  panels the way a person does, so if the script is wrong they fail — which is
  the point of testing a script rather than testing that a script exists.
- 23.1: Writing them found that every move opens a *new* window: the script
  redraws by showing a fresh panel, and pressing a button closes the old one.
  A test that remembered the first id pressed a window that was no longer
  there, and the game quietly refused every move after the first.
- 23.1: Six existing tests counted seeded objects and broke on the seventh.
  Rewritten to count what was seeded, or to look for the thing they care about
  by name, so the next object added is not also a failing test.
- 23.2: The chip landed a column over from the one aimed at, and the cause was
  not arithmetic — the server had it right all along. The board was played
  with a row of numbered buttons underneath it, and `finish` adds a Cancel, so
  nine buttons spread across the width of an eight-column board. The button
  below a column was its neighbour.
- 23.2: Fixed by making the board what you press. A panel with nothing to
  choose from now answers a single click on an item — with no selection to
  make, a click has only one thing it could mean, and before this such a panel
  ate clicks entirely. A single click rather than a double, because on
  something meant to be pressed a double-click is a click that did not work.
- 23.2: Every square in a column answers to that column's number, so pressing
  any of them drops there. That leaves no way to name one square by key, so
  `highlight` also takes a *position* — the nth thing added — when given a
  number rather than a word.
- 23.2: Which uncovered a trap in `add`: a bare number was read as a dbref, so
  `add 3 "O"` fetched object 3 and put its name and picture in the row.
  `as_object` takes a number for a dbref on purpose — that is what lets `#7`
  and 7 mean the same thing to a command — so the guard had to be on the
  variant, not on what the value could be read as. `#3` still means object 3.
- 23.2: A redraw used to be another window. The player who moved never noticed,
  because pressing a button closes the window it was on, but the opponent got a
  new board stacked on the old one every move. A panel's name is now one per
  object-and-viewer, so a script showing a panel to somebody who already has
  one from it replaces that window.
- 23.2: The text board is the one that was asked for: blanks rather than dots,
  the rules as wide as the inside of the board and no wider, the column
  numbers under their columns, and who is playing in a panel beside it. Two
  tests measure the alignment by finding a disc and its numeral and comparing
  where they sit, rather than comparing the drawing to a copy of itself.
- 23.2: The challenge shows a line of words, not the challenger. A row built
  from a person carries that person's picture, which is right for a gallery and
  wrong for a question: what is being asked is whether to play.
- 23.3: The board says whose turn it is in its own title, and says it
  differently to the two players: "your turn" to the one who must move, and
  who they are waiting for to the other. The message names the symbol as well
  as the person, because "Bob to play" is no use on a board of O and X if you
  have forgotten which one you are.
- 23.3: The column buttons went back, *inside* the grid rather than under it —
  a ninth row of eight, so they fall under their columns square by square with
  nothing to line up. A row outside the grid could not be made to line up:
  every panel gets a Cancel, so eight buttons are always nine.
- 23.3: Restart asks who to play next without ending what is going on. The
  offer is held in `OFFERO`/`OFFERX`, apart from the game in `PLAYO`/`PLAYX`,
  so a challenge that is declined costs nobody their board and accepting one
  is the moment the old game ends. `STATE` lost its "offered" value: a game
  and an offer are two things, and one attribute could not be both.
- 23.3: **Objects can answer typed commands.** A script with an
  `on command_<word>` handler is offered that word typed by anyone in the room
  or carrying it. Only what the builtins did not take — they are matched first
  — so nothing can take `say` or `look` from anybody. And only under the
  `command_` prefix, so a handler for something the world does *to* an object,
  like `arrive`, does not quietly become a word people can type.
- 23.3: A move is one handler now, `on drop`, reached from a pressed square and
  from `play 4` alike. The column is handed over in an attribute, which is the
  only way a script can pass anything to itself — and it means the rules of a
  move cannot drift apart between the two ways of asking for one.
- 23.3: Windows resize from all four corners. The browser's own `resize` is the
  bottom-right and nothing else, so these are four grips of our own, shared by
  panel windows and the world window. The size is clamped *before* the corner
  is worked out: the other way round, a window held at its smallest goes on
  sliding across the screen as the pointer keeps moving.
- 23.3: The docked world window keeps only its top-left grip. The layout pins
  its bottom and right edges, so the other three corners have nowhere to take
  it and the grip would slide away from the pointer. They appear once it has
  been dragged out and carries its own position.
- 23.4: **The fourth "seeded once, never revisited".** Connect Four was created
  if missing and otherwise ignored, so a world that already had one kept the
  first version it was given however many times the game was improved — dots in
  the squares, buttons that did not line up, and no Restart. All three of the
  things reported were one cause, and none of them were in the code being
  reported on.
- 23.4: Fixed for the class rather than the instance. Every seeded tool now
  carries `_TOOL_SCRIPT`, a fingerprint of the script it was handed. On each
  start, one whose script still matches is one nobody has touched and is
  rewritten with the current version; one that does not match is somebody's own
  and is left alone. No list of old versions to keep, and it works for every
  version after this one without anybody having to remember to add anything —
  which is exactly what the three bespoke `OLD_*_SCRIPT` comparisons could not
  do, and they are gone.
- 23.4: A tool with *no* stamp predates this and is upgraded once, on the
  reasoning that nothing could have edited it and also prevented the server
  writing a stamp. That costs an edit made before this existed. Said out loud
  rather than hidden, because it is a real cost.
- 23.4: The fingerprint is FNV-1a written out rather than the standard
  library's hasher, which is not promised to give the same answer between Rust
  versions — a stamp that changed under a world would upgrade every tool once
  for no reason. Its value is pinned by a test, which is how the prime being
  mis-grouped as `0x1000_0000_01b3` was noticed: twelve hex digits where FNV's
  is eleven.
- 23.4: The empty-square test was checking whether a dot appeared *anywhere* in
  the output, which the message beside the board ends with — so it was passing
  on the wrong half of an `||`. It now walks every square of every row.
- 24.1: `gom show` and `gom program` — maintenance on a server that is running,
  over its own port, as a character that would be allowed to do it by hand.
  Two subcommands rather than one with a flag, because looking is not changing
  and the whole point is to look first.
- 24.1: Nothing invents a permission. `describe` asks what looking at an object
  asks and `program` asks what `@program` asks, both `perm::can` in the process
  that holds the world — so a second door into the database is not a second set
  of rules. A test drives the refusal end to end: a player who does not own an
  object is told so and the script is untouched.
- 24.1: A script that does not compile is refused rather than written. A server
  people are connected to is the worst place to leave a broken script: it fails
  later, on somebody else's click, as a line in a log nobody is reading. The
  one already there goes on working.
- 24.1: The password is read from `GOM_PASSWORD`. On a command line it would be
  readable by anybody who can list processes, and a maintenance tool is exactly
  the thing that gets run on a shared machine. A test asserts `--password` is
  refused and is not in the usage text, so it cannot quietly come back.
- 24.1: `--yes` requires `--expect <NAME>`. On its own it would write to
  whatever number it was handed, which is the mistake the whole design is
  guarding against — so it is not a shortcut past the check, it is a way to
  make the check machine-readable.
- 24.1: No cookie jar and no form encoder pulled in for two fields: the session
  cookie is taken from the login's `Set-Cookie` and redirects are turned off so
  it is not spent on a page nobody asked for. The percent-encoder is nine lines
  and has a test, because a password is exactly the kind of text that arrives
  as something else if it is pasted in raw.
- 24.2: `gom set` for every other attribute, and `gom show 18 DESC` to read one
  — printed raw with no heading around it, so it can be piped to a file, edited
  and put back. `show` on the object lists what it carries, so a name typed
  with a typo shows up as a *new* attribute rather than as a change that
  quietly went somewhere else.
- 24.2: The rules are not restated. `World::set_attr` is the same call the
  command makes, so a number outside its range, a setting that does not apply
  to this kind of thing, and the reserved `_` namespace are all refused for the
  same reason and in the same words whichever way somebody asked. An empty
  value clears, which for a registered attribute means its default.
- 24.2: `SCRIPT` is refused by `set` and sent to `gom program`. Writing it as
  an ordinary attribute would go round the compile check, which is the one
  thing standing between a running server and a script that fails later on
  somebody else's click.
- 24.2: The reserved namespace is not readable either, not only unwritable. A
  tool that could print `_PROFILES` or a room's grid coordinates would be a way
  around the rule rather than an exception to it, and it is left out of the
  listing for the same reason.
- 24.2: `--file` and `--value` are exclusive. Two sources for one value is an
  instruction with two answers, and guessing which was meant is how the wrong
  one gets written.
- 24.3: An icon dragged onto an open folder puts the thing inside it. Both ends
  are checked and they are two different questions: moving a thing away from
  where it is is a change to *that thing*, and putting it somewhere is a change
  to *that place*. Asking only one would make a folder a hole anybody could
  post things into, or make somebody's things anybody's to take away.
- 24.3: Refused whatever the permissions say: a person is not luggage, and a
  room or an exit does not go in a box. Nothing in `perm::can` would stop God
  putting a player in a box, and the permission rules are not the place to say
  why that is a bad idea. Containment loops were already refused by `move_to`,
  so that rule is not restated either.
- 24.3: The drop is aimed with the *pointer*, not the icon's box. An icon is a
  good deal bigger than the point somebody aimed with, and a corner of it
  overlapping a window is not the same as meaning to drop it there.
- 24.3: The folder is sent again afterwards. Its contents are a snapshot taken
  when it was opened, so without that the thing arrives and the window goes on
  showing what was there before.
- 24.3: A drag that lands where it began says nothing at all. It is somebody
  thinking better of it, not a mistake to be told about.
- 24.4: **Nobody could log in through the web interface, and it was my doing.**
  Silence was taken for telnet after two seconds. A browser opens several
  connections when it loads a page and uses only some of them; the rest sit
  idle in its pool and were sent a MUD banner. When somebody had finished
  typing their name and password the form went out on one of those and arrived
  after the banner — so the browser read the banner as the start of its
  response, threw the connection away, and did not try again, because a POST is
  not safe to repeat. Nothing was logged, because the request never arrived.
- 24.4: The 22.5 change made this *worse* rather than better. Closing the
  connection cleanly instead of answering with MUD text helps a GET, which
  browsers retry; a POST is not retried, so the same fix turned a visible
  error into silence.
- 24.4: No timeout fixes it. It would have to outlast a person typing a
  password, and `telnet` sends nothing however long it waits — measured again
  rather than assumed. So the rule is now that **the server does not speak
  first**: a connection that says nothing is left alone, and its first byte
  decides what it is. Pressing Enter greets a telnet user at once.
- 24.4: `server.greet_silent_telnet` puts the old behaviour back for a server
  with no browsers, where there is no HTTP to be incompatible with. Off by
  default, because the cost of being wrong is a login that fails in silence and
  the cost of the default is one keystroke.
- 24.4: Found by reproducing rather than reading: holding a connection open for
  three seconds and then posting the form returned nothing at all. Three tests
  now cover it — the form after a pause, nothing being said to a silent
  connection, and Enter bringing the banner — and six existing tests that
  connected and expected to be greeted were rewritten to say hello first.
- 24.5: Reading the session cookie took the *first* one of that name and
  stopped. A browser can hold two for one site — one set before a server had a
  certificate and one after, say — and sends both in an order nobody chose, so
  a stale one could sit in front of a good one for ever: logging in would
  succeed, set a fresh cookie, and land back on the login page having said
  nothing at all. Every value is tried now, across every `Cookie` header.
- 24.5: Written down because it is a candidate rather than a confirmed cause.
  The server was checked end to end first — the login page as served, a bad
  password answered with 401, a full successful login over TLS with the cookie
  it set fetching the desktop, ALPN offering nothing so browsers stay on
  HTTP/1.1, and the 24.4 fix confirmed live — and all of it was correct. What
  is left is browser state, and this is the part of browser state the server
  can be wrong about.
- 24.6: A private window was the only way in, and that is the part worth
  fixing. A session cookie naming nobody is thrown away by the page that says
  "you are not logged in": the browser keeps being shown the login page and has
  no way to know why, and *nothing done to the server helps*, because the stale
  cookie is on the other side and goes on being sent. Restarting the server
  changed nothing; a fresh profile changed everything. That is the shape of
  every bug that lives in a browser's state.
- 24.6: Only when a cookie was offered — somebody with none does not need to be
  told about cookies — and never on a session that works, which a test asserts
  in both directions.
- 24.6: The timing confirmed 24.5 had never run: the server was started at
  22:20:53 and the binary carrying that fix was built at 22:24:21. So the
  cookie remains the best explanation rather than a proven one, and this makes
  it recover on its own either way.
- 24.7: **Found it, and it was never on the server.** The same port answers
  `http://` and `https://`, and both put the session under one cookie name. A
  cookie set over HTTPS carries `Secure`, and two rules then apply together: a
  `Secure` cookie is never sent over plain HTTP, *and* a plain HTTP origin is
  not allowed to overwrite one. So a browser that had ever visited over HTTPS
  could not log in over HTTP again, ever — it would not send what it had, and
  the server's attempt to give it a new one was refused by the browser itself.
- 24.7: Every symptom follows from that and nothing else does. No error, because
  nothing failed. No help from restarting, because none of it was on the
  server. A private window working, because it had no `Secure` cookie to be
  blocked by. And telnet unaffected throughout, because telnet has no cookies.
- 24.7: The two schemes have separate names now — `gom_session` and
  `gom_session_http` — so neither can lock the other out, and `Secure` still
  protects the HTTPS one, which is what it is for. A token issued under either
  is honoured under both: the token is what proves a session and only the gate
  can have issued one. Logging out gives up every session the browser carries,
  or it would be a door left open by the one act meant to close it.
- 24.7: Three wrong answers came before the right one — the mux banner in 24.4,
  which *was* a real bug and had to be fixed anyway; the first-cookie-only read
  in 24.5; the stale session in 24.6, which cannot clear a `Secure` cookie from
  a plain HTTP page and so could never have fixed this. What settled it was
  being told the scheme: HTTPS worked and HTTP did not, and only one thing in
  this system behaves differently between the two.
- 25.1: **Two features had been broken for two steps, by one misplaced edit of
  mine.** 24.3 meant to mark folder windows so a dragged icon could be dropped
  into them. The replacement matched the first of two identical two-line blocks
  and landed in `openEditor` instead of `openWindow`. So `openEditor` read a
  bare `kind` that is declared only in `openWindow` — a `ReferenceError` in any
  mode — and every editor built its frame and then threw before its body was
  filled: the picture editor, the chooser and the script editor all opened
  empty. And `openWindow` never got the marking, so `folderUnder` had nothing
  to match and dragging into a folder had never once worked.
- 25.1: The tests are the real lesson. Both asserted `js.contains("...")`, and
  both strings *were* present — in the wrong function — so both went on
  passing while the features did not exist. Page tests for this now slice the
  enclosing function first, with a `body_of` helper, and a test asserts
  `openEditor` reads no `kind` it was not given. Checked against the broken
  code before the fix: both fail there and pass here, which is the only way to
  know a test tests anything.
- 25.2: A taskbar along the bottom, spanning every column including under the
  icon strip, because it is the floor of the desktop rather than one more panel
  standing on it. A window dragged behind another was unfindable, and for one
  opened from a menu or by a script there was no icon to go back to.
- 25.2: Minimise now *puts a window away* — off the desktop, still open, one
  press from coming back — instead of rolling it up where it stood. Rolling up
  left a buried window exactly as buried as it was. The world window keeps its
  windowshade: it has no close control, and rolling it up is what hands the
  room its space back.
- 25.2: `hidden` had to be spelled out in CSS. A hidden element is normally
  `display: none` by default, but `.detail` sets `display: flex`, and a rule
  beats a default however plainly the attribute says otherwise — so without
  `.detail[hidden]` the window would have gone on showing while telling
  everything that reads the page it was gone.
- 25.2: The list is built from the `windows` map itself. A taskbar keeping its
  own record of what is open would be a second answer to one question, and the
  two would disagree the first time one was missed.
- 25.2: The room's name and exits are on that bar. `RoomView` has carried them
  since the beginning and the page had never drawn either, so this is a feature
  with no server side at all.
- 25.2: The clock ticks on the minute rather than every second, and schedules
  itself to the *next* minute rather than 60s from whenever the page loaded. A
  page left open all day should not do sixty times the work to tell the same
  truth, nor drift further from the minute it is displaying every time it
  changes.
- 25.3: Windows remember where they were put and how big they were made. Icons
  have been remembered since the beginning and windows never were, so a desktop
  somebody had arranged came back arranged except for the part they had spent
  the most effort on. The cascade stays as the answer for a window that has
  never been placed.
- 25.3: The two halves are merged rather than overwritten. Moving a window says
  nothing about its size and resizing says nothing about where it sits, so
  whichever half is not being reported keeps what it had — otherwise dragging a
  window you had carefully sized would have reset it.
- 25.3: `rememberWindow` deliberately does not save. A drag reports sixty
  positions a second and only the last is where the window was left, so the
  save happens once when the pointer is let go — which `dragBy` already did for
  the world window and the map, and this simply joins.
- 25.3: A window remembered on a wider screen is pulled back onto a narrower
  one. Off the edge is exactly where there is no way to take hold of it again.
  Capped at twenty, oldest dropped, because the whole layout is journalled onto
  the character within 4 KB and the icons may want most of it.
- 25.4: Maximise and edge snapping, as one idea rather than two: they are the
  same act with different rectangles. `fillWith` records what to go back to
  only if nothing is recorded yet, so a window snapped to a half and then
  maximised returns to where it was before *either*, not to the half.
- 25.4: An edge is decided by where the *pointer* is, not by the window's own
  box. A window is wide, and its edge crosses the screen's long before anybody
  means it to — which is why the hint and the drop both read `event.clientX`
  while `dragBy` goes on reporting the window's corner.
- 25.4: Filling stops above the taskbar. It is the floor and the one thing that
  can always be reached; a window over it would cover the way back to every
  other window.
- 25.4: Picking a window up releases whatever it was filling. A maximised
  window that could be dragged while still maximised would move a rectangle
  nobody could get back.
- 25.4: The outline is one element, made the first time a window is dragged
  rather than at startup, and `pointer-events: none` so it cannot eat the drop
  it is describing.
- 25.5: The stylesheet had no media query at all, so this sets the pattern: the
  default is stillness and motion is *added* under
  `prefers-reduced-motion: no-preference`, rather than motion by default with a
  switch to turn it off. Somebody who has asked for less gets the page exactly
  as it was, which is the only reading of that setting worth having.
- 25.5: A closing window leaves the record at once and the screen a moment
  later, so everything that asks what is open gets the right answer while the
  window is still going. On a timer rather than `animationend`, because
  somebody who asked for less motion gets no animation and therefore no event —
  and a window that never left would be far worse than one that left too fast.
- 25.5: Reopening a window faster than it can leave used to be impossible and
  now is not, so `makeWindow` clears any copy of the same window still fading:
  nothing is looking for that element once it is out of the record, and it
  would have stayed for ever.
- 25.5: `settling` is on only while a window is being placed. A transition left
  on the window would fight every drag afterwards — the pointer leading and the
  window following a tenth of a second behind it.
- 25.5: A test that asserted `!contains("animationend")` failed on the *comment*
  explaining why `animationend` was not used. It checks for the call now. Worth
  recording: a test that searches for a word is defeated by the sentence saying
  the word is not wanted.
- 26.1: The taskbar is gone, and the minimise with it. Without somewhere to
  find a window again, putting one away and closing it are the same act with
  two buttons on it — so the window that used to be *put away* is simply
  closed, and everything that existed to bring one back went too: the hidden
  set, the window list, the clock, and the room name that rode along beside
  them.
- 26.1: The dead styling went as well rather than being left behind. Five theme
  blocks named `.detail-min`, and aqua carried a rule putting the close light
  before the minimise light — with one control there is nothing to order it
  against. The test that pinned that ordering now asserts what is actually
  true: the close is still a light, and still red on the window you are using.
- 26.1: `desktopArea` no longer stops short of a bar that is not there, so a
  maximised window fills the page.
- 26.2: Where a thing sits on the desktop is the room's now, not each viewer's.
  It lives on the object as `_DX`/`_DY`, rides on `IconView`, and moving
  something moves it on every screen in that room — which is what a shared
  desktop means, and also the thing to remember about it.
- 26.2: Anybody standing in the room may move things. Requiring control would
  mean a room could only be tidied by whoever happens to own each lamp in it,
  and where a lamp sits on a screen is not the same kind of claim as what the
  lamp *is* — which is still guarded exactly where it was. What is refused is
  arranging something in *another* room, which would be moving a thing you
  cannot see.
- 26.2: `-1` is not a place, it is the absence of one, and that is how sorting
  says "put everything back in the flow" for a whole room in one message. It is
  also why `_DX` allows -1 rather than clamping at zero: the first version
  clamped, so clearing quietly became "move it to the corner".
- 26.2: The page keeps no second copy. `geometry.icons` is gone entirely and
  `placedNow()` reads the last room instead, because two records of one answer
  disagree the first time a push is missed.
- 26.2: Positions are shared and screens are not, so one is pulled onto the
  screen it is drawn on rather than trusted. `onScreen` coerces the size with
  `Number()`: a size read back off an element is a string, and `"64" + 28` is
  `"6428"`, which would have pushed every icon into a corner.
- 26.3: A sweep every two minutes brings back anything off the screen. A safety
  net rather than the rule — nothing is supposed to be able to leave — but a
  window can be made smaller at any moment with everything already placed, and
  something unreachable is something nobody can drag back.
- 26.3: On a timer rather than on `resize`. Resizing fires continuously while a
  window is being dragged, and a room rearranged sixty times a second for
  everybody standing in it would be far worse than an icon out of sight for a
  minute. It corrects only what is genuinely outside, for the same reason:
  moving a thing that merely sits differently *here* would move it for
  everybody.
- 26.3: **Nothing opened at all, and it was the same mistake as last time.**
  Removing the minimise left `controls.append(roll, close)` naming a `roll`
  that no longer existed, so `makeWindow` threw where it stood and *every*
  window failed: double-clicking anything did nothing, and neither did
  Properties. Twice now a deleted block has left a reference behind and taken
  the whole page with it.
- 26.3: So the page is now scanned for it. A hand-written scanner strips
  comments, strings and regular expressions — keeping every newline, so a line
  number still means something — reads the result as tokens, collects every
  name the file declares, and fails on any name used that is declared nowhere.
  Verified both ways: zero on the fixed file, and `roll` at line 2833 on the
  broken one.
- 26.3: Written as a scanner rather than as patterns because every shortcut
  fails on this file. A quotation mark inside a comment, an apostrophe in an
  English sentence, `/\s+/g` leaving a stray `g`, and — the one that took
  longest — `bytes / (1024 * 1024)`, where treating a space before `/` as the
  start of a pattern swallowed the rest of the line and turned `$` into a name.
- 26.3: It catches a name declared *nowhere*. It does not catch one declared in
  another function's scope, which was the shape of the `kind` bug in 24.3 —
  that half is covered by the tests that slice a single function body, and the
  two together cover both.
- 26.4: The corner grips draw nothing now. They showed a bracket while a window
  was hovered, so four marks appeared on every window the pointer crossed — a
  box drawn around the one thing whose job is to be unobtrusive. The area and
  the cursor stay, and the cursor is how every window on every desktop
  announces this anyway.
- 26.4: **Moving an icon was refused outright**, with `invalid type: floating
  point 55.5, expected i64`. A box measured on screen is a float —
  `getBoundingClientRect` answers 55.5 as readily as 55 — and the world stores
  a whole number of pixels, so the drag went nowhere and the icon sprang back.
  Rounded at the boundary rather than in each caller: there is one place where
  a position leaves the page, and a rule applied anywhere else is a rule the
  next caller forgets.
- 26.5: Reloading the page read the whole room description out to the other
  window. A look is second person — it is the answer to arriving — and it was
  being delivered with no origin, so it went to every window the person had
  rather than to the one that had just opened. Somebody sitting at a terminal
  got the room every time a browser of theirs reloaded.
- 26.5: The same change fixes the other half. `announce_presence` with an
  origin lets the `Echo` reach a person's *other* windows, so the terminal now
  hears "Ada has reconnected." — which it never did, because an echo with no
  origin is dropped. One connection arriving is one thing said in two places,
  and both were wrong in opposite directions.
- 26.5: Nothing new was needed for it. `Audience::Personal` and
  `Audience::Echo` and `deliver_from` have done exactly this for typed commands
  since 22.5; the login path simply was not using them.
- 26.5: Departure passes the connection that went, which is already forgotten
  by then — so the echo reaches every window still open, which is the point of
  saying "partially" at all. Logging out completely passes none: there is
  nothing left to tell.
- 26.6: The telnet greeting comes from the master room's `TEXT`. It was a
  `format!` in Rust, so the only part anybody could change was the server's
  name in `gom.toml`, and even that needed a restart — while the web front door
  had taken its picture from `#0` all along. Now both come from the same
  object, which is the right answer to "who decides what a stranger sees".
- 26.6: Used exactly as written: no name substituted, no line added. A banner
  somebody sets and a banner they see should be the same thing, and a server
  that quietly rewrote it would be a thing to work around rather than a
  feature. Empty or blank falls back to the built-in.
- 26.6: Capped at 8 KB, cut at the last line break that fits so what arrives is
  short rather than broken. Only God and admins can write `#0`, so a huge one
  is self-inflicted — but it goes to every connection before anybody has proved
  who they are, and a megabyte down every socket that opens is worth not doing
  by accident.
- 26.6: Checked against a running server as well as in tests: set with `gom set
  0 TEXT --file`, and the next telnet connection was greeted with it. No
  restart, because the world reads the attribute when somebody knocks.
- 26.7: `GET /version` — what the server is made of: the world's build, and a
  tag for each file a page is made of. Served by the gate alone, which is the
  whole point of where it lives: a page asks after a restart, which is exactly
  the moment the world may be away, and a route that needed the world would be
  silent when it is asked.
- 26.7: The tags are the ETags the files are already served with — length and
  modification time — so nothing new is computed and a comparison means the
  same thing on both sides. A file that is not there reports an empty tag,
  which is how a page learns that an asset a newer build expects does not exist
  in this one; empty never counts as a change.
- 26.7: The page asks at every hello. A hello arrives once at boot and again
  from every world that takes the connections over, so a restart is precisely
  when it looks — nothing polls, because the moment worth checking announces
  itself.
- 26.7: A new stylesheet is taken and new code is only offered. The difference
  is what it costs the person: swapping `<link>` keeps every window where it
  is, while a reload throws away open windows and anything half typed into an
  editor. The new sheet is inserted and the old one removed only once the new
  one has painted, so there is no unstyled moment in between.
- 26.7: Checked live — touching `desktop.css` moved the `css` tag and left the
  other three alone, which is the property the whole thing rests on.
- 26.8: The page is in two halves. `shell.js` holds the WebSocket and imports
  `app.js`; a new desktop is imported into the running page and handed the same
  socket. A reload cannot do this — it destroys the page's heap and the socket
  goes with it — but an import does not, and that is the whole trick. Same
  bargain as the gate and the world, one level up.
- 26.8: The order in `bring` is the load-bearing part. The new desktop is
  imported *first* and only then is the running one asked to let go, so a fetch
  that fails leaves a working page still working and still connected, with a
  reload offered instead. Detaching first would have thrown away a good desktop
  to discover there was nothing to replace it with.
- 26.8: `app.js` became a factory rather than an IIFE — `makeApp(ctx, saved)`,
  with module-level `attach`/`detach`/`receive` around it. Every line of it
  kept its indentation and its closure, so the diff is the wiring and nothing
  else. A swap builds a new closure and the old one goes with everything in it.
- 26.8: The hazard is teardown, not the socket. A listener left on `document`
  after a swap is a closure firing for ever against a desktop that no longer
  exists. So everything bound to a lasting target goes through `bind` and every
  timer through `every`/`after`, and two tests fail if a raw one appears.
  Renaming two locals (`bar`, `form`) that shadowed page elements was part of
  it: a rule you cannot check by looking is not a rule.
- 26.8: `detach` returns the last message of each kind that shapes the screen,
  and the new desktop replays them. So a swap redraws from what the old one was
  looking at rather than waiting on a world that has no reason to push again —
  and the scrollback is simply left alone, which a reload cannot manage.
- 26.8: Added `boa_parser` as a **dev**-dependency, and a test that parses
  `app.js` and `shell.js` as ES modules. There is no browser here, so every
  other page test reads the page as text — and text is what a `ReferenceError`
  looks fine in. Two have shipped that way (`kind` in the wrong function,
  `roll` after the control was deleted); both threw on the first line that ran
  and left the page with no desktop at all. A parser cannot say the page works.
  It says the page runs, which is the half nothing covered. Verified it catches
  a broken brace and a truncated file, and that the pre-split `app.js` parses.
- 26.8: Checked live that `/app.js?v=<tag>` is served as
  `application/javascript` — a module with the wrong type is refused by the
  browser outright, with no error the page can catch.
- 26.9: A swap now keeps the windows too. Without this it was a reload that
  kept the socket — the connection survived and everything on screen did not,
  which is most of what anybody would have noticed.
- 26.9: Windows are put back by replaying the message that opened each one,
  through `receive`, so a window reopens by exactly the path that opened it the
  first time. The world is not asked: it has no reason to send them again,
  nothing about the connection changed, and asking would mean re-running
  whatever produced them. Their positions were already free — those live in
  `_UI` and localStorage and never went anywhere.
- 26.9: What had been typed is carried by position, because the same message
  builds the same window in the same order and half these fields have no name
  to go by. A file input is skipped — a page that could put a filename into one
  could read any file it liked — and a password is skipped because "it cleared,
  type it again" is what anybody expects of one. Restoring dispatches an
  `input` event, or the script editor would show restored text over an empty
  colour layer until the next keystroke.
- 26.9: Windows are *removed*, not closed. Closing a panel answers "cancel" to
  whatever opened it, and a script that got a cancel because somebody deployed
  a stylesheet would be a very hard thing to work out from the other end.
- 26.9: Still needs a person, and there is no way around it: no browser here.
  Open several windows, type into a script editor without saving, touch
  app.js, and watch the desktop come back with the text still in it and the
  telnet session next door saying nothing at all.
- 26.10: Clicking into the script editor put the cursor straight back in the
  command line, which made it impossible to type in. The rule listed the
  controls a click might land on — "button, input, a" — and a `textarea` was
  not among them. It has been that way since step 3.4; nothing recent caused
  it, and the editor has presumably never been properly typeable. Now nothing
  that takes text is taken from, and a click anywhere inside a window is left
  alone entirely: a click on a window is never somebody asking for the command
  line, whatever it landed on.
- 26.10: A hello is not enough on its own. The page's files are read from disk
  on every request, so replacing them needs no restart — and no restart means
  no hello, so a deploy of nothing but `app.js` would never have been noticed.
  A tab brought back to the front, or a window clicked into from another
  application, now looks too. Not polling: that is somebody arriving to look at
  the page, which is exactly when it matters and no use at all when nobody is
  there. Held to one look every thirty seconds, except after a hello, which is
  never held back because a restart is the case the whole thing exists for.
- 26.10: A stray third argument left on the colour debounce by the 26.8 edit —
  `after(200, fn, 200)`, where the trailing 200 was the old `setTimeout`
  delay. Ignored, so the timing never changed, but it read as though it meant
  something.
- 26.11: All four corners of the world window carry the same light bracket its
  top-left one always had. One visible corner and three invisible ones read as
  a window that resizes in one direction, which is what it used to be and is no
  longer; a cursor only speaks to a pointer already sitting on the corner, so
  the mark is the only thing that says otherwise.
- 26.11: This window and no other. The detail windows deliberately show
  nothing — there may be a dozen over somebody's picture, and four brackets
  lighting up on each one the pointer crosses is the furniture that was taken
  away in 26.4. There is one world window, it is always there, and it is the
  one that has to say what it does.
- 27.1: Connect Four inside a folder announced there was nobody to play
  against while standing in a room full of people. It asked `things(here)`, and
  `here` for a game inside a folder is the folder — so it found the folder's
  contents, which are no players at all.
- 27.1: New GOMTalk function `around(x)`: everything in the place `x` is in,
  and in every place that place is in, outward until the room. Not
  `things(here)` with a loop bolted on — the question a thing in a box wants
  answered is "who is near me", and that is a different question from "what is
  in my container". Somebody standing in a room can be reached by a thing in a
  box on its floor, and this is the function that says so.
- 27.1: It walks outward from what `x` is *in* rather than from `x`, because
  what is around a box is not what is inside it — which also means the only
  thing to leave out of the answer is the asker, who appears in its own
  container's contents. Bounded at 32 levels: containment cannot loop, and a
  function that would hang the server if it ever did is not worth the saving.
- 27.2: The object explorer. One window: `WHO` opens it with its question
  already asked, the Object Explorer opens it with nothing decided. Two windows
  would have been two lists of people to keep agreeing with each other.
- 27.2: An owner index on `World` — owner to their things, sorted vectors,
  derived at load and never written down. A chain threaded through the objects
  is what old servers do, and it is why they need a pass to find and repair it:
  the chain is in the database, so it can come back wrong. This cannot, because
  it does not come back at all. It is also faster to walk — an owner's dbrefs
  sit contiguous, against one random jump into the whole store per hop.
- 27.2: Measured before deciding anything. A full name scan is 1.2 ms at ten
  thousand objects, 12 ms at a hundred thousand and 122 ms at a million, in a
  debug build. A hand-rolled allocation-free matcher was four times *slower*
  than `to_lowercase().contains()`, whose substring search is vectorised — the
  obvious micro-optimisation was the wrong move.
- 27.2: So every question but one is a lookup: connected from `Presence`, all
  people from `World.players`, your things from the new index. Only "All" walks,
  and only somebody who may control other people's things may ask for it.
- 27.2: That walk comes back unfinished on purpose. About two milliseconds of
  work, then it says where it got to; `run_searches` drops the lock, yields, and
  comes back. A million objects is sixty slices — the same tenth of a second in
  total, in pieces nobody waits behind. Its own task rather than a turn in the
  script ticker: a hundred milliseconds between slices would make a large search
  take minutes, and somebody is sitting there waiting for it.
- 27.2: A cap of 200 rather than pages. Nobody reads the four hundredth row;
  they narrow the search. What the cap buys is that a search which *matches* is
  over at once however large the world is, and only a search matching nothing
  has to reach the end of anything.
- 27.2: The checkmarks are a request, not a permission. `all` is checked again
  where it is answered, and the window follows what the answer says was actually
  searched rather than what it asked for — so a page that asked for the world
  and got its own things shows its own things, and shows that it did.
- 27.2: New GOMTalk verb `explore`, and it is not an `edit` with a new kind.
  Every editor is an editor *of* something; this is a search, with no object it
  is showing, and pretending there was one would mean inventing something for
  `WHO` to point at.
- 27.2: Checked live over a real WebSocket: a WHO came back having looked at
  exactly one object, which is the whole performance claim in one number.
- 27.3: The search box's placeholder read "name, or br*ss, or ad?ick". The
  second example reads as something it should not, which is nobody's fault but
  the person who wrote it. It says "Name" now, and there is a wider lesson in
  it: a placeholder is on screen for everybody who opens the window, whether or
  not they wanted an example, so an example is the wrong thing to spend one on.
  The wildcards are explained in the object's own description, which is read by
  somebody who went looking for them.
- 27.3: `bad message: unknown variant \`explore\`` is a true sentence and a
  useless one. It has exactly one cause and one cure, and neither was in it: the
  page's files are read from disk on every request, so a deploy replaces them at
  once, while the world is a running process holding the binary it started from
  and only `@restart` replaces that. A page ahead of its world is the ordinary
  order of a deploy, not an edge case, and the message now says so and says what
  to do. Every other complaint is still reported exactly as it was made —
  dressing a malformed frame up as a deploy problem would send somebody
  restarting a perfectly good world.
- 27.4: An icon is a sixty-four pixel box and it was being filled with a
  thousand-pixel picture — two hundred and fifty times the pixels the box can
  show, for every pictured object in the room, once per viewer per cold cache.
  Every upload has had a two-hundred pixel thumbnail made and stored beside it
  since thumbnails existed, with the same permission and blur rules, served
  from the same route with `/thumb` on the end. Nothing had ever asked for it:
  the only `/thumb` in the tree was a test fixture.
- 27.4: Measured on the room art rather than guessed. The full picture is
  94–172 KB and the thumbnail 5–7 KB — sixteen to twenty-nine times smaller. A
  room with eight pictured objects goes from about 1.2 MB to about 50 KB.
- 27.4: The full picture is still fetched, just on demand: opening a picture
  window uses `ObjectView::picture`, which is untouched. So is the room
  backdrop, which is stretched across a desktop and wants its 1440 pixels.
- 27.4: Three things keep the address they had, each for its own reason. A file
  that shipped with the server has no thumbnail and is a URL whose other end
  this server does not own. An upload with no `_PIC_THUMB` — made before
  thumbnails existed, or by hand — is decided here, where the object is, rather
  than by asking for a thumbnail and coping with a 404: a URL known not to
  resolve should not be built. And an icon drawn larger than a thumbnail is:
  `ICON_SIZE` goes to 512 and zoom to 400, and asking two hundred pixels to
  fill five hundred trades bytes for something anybody can see.
- 27.4: The size comparison is in CSS pixels and does not double for a
  high-density screen, so a 128-pixel icon on a 2x display is a 1.28x upscale.
  Deliberate rather than overlooked: doubling would push every icon above the
  default back onto the full picture and give back most of the saving, for a
  softness that has to be looked for.
- 27.5: The world window starts pinned along the bottom of the screen, nine
  tenths of its width, centred, with the input joined to the log as one block.
  That is where every other chat window is, and the only place a growing log
  does not walk over the room. A pin control on the title bar, beside the
  minimise, gives back the window that can be carried about — which is what it
  used to be, and is no longer the default.
- 27.5: The stylesheet does the placing, not the script. Centring and hanging
  off the bottom are two things CSS keeps true while a browser is resized, and
  a script recomputing them on every resize event would be a worse version of
  the same answer. Two numbers come from outside: how wide somebody has made
  it, and how tall the input turned out to be — which nobody can know until the
  font has been found, so it is measured and handed back as `--input-height`.
- 27.5: `pinnedWidth` is kept apart from `width`. Two shapes for two
  arrangements: pinning must not take the size somebody chose for the floating
  window, and unpinning has to give it back.
- 27.5: Pinned it resizes but does not move. The bottom two grips go — the
  bottom edge is where it is pinned, and a grip that could not move anything
  would be a control that lied — and the bar's cursor stops saying otherwise.
  The refusal is in `dragBy` before anything is grabbed, because that function
  moves the panel itself: a refusal returning from the callback would arrive
  after the window had already gone.
- 27.5: A window held in the middle of the screen changes width by twice the
  distance the pointer moves, since both edges move. Without that the corner
  runs at half the speed of the hand dragging it.
- 27.5: Two lines instead of one, so a textarea — which means Enter has to be
  spelled out: it sends, Shift+Enter makes a line, and the box grows to four
  lines and stops, because an input growing without limit eats the log somebody
  is reading while they type. The arrows belong to the text first and the
  history second, reached only from the top or bottom of what has been typed.
  A submission is split into lines and sent one at a time, exactly as a
  terminal hands the world one.
- 27.5: The seam between log and box is square at both edges, so they read as
  one block rather than two windows nearly meeting, and they are given one
  width by one rule. The box keeps its darker ground, which is what says it is
  the part you type into.
- 27.5: The pin is drawn rather than typed. An emoji is a colour glyph: it
  brings its own palette and reads as a sticker on the title bar however
  transparent the button behind it is. A path taking `currentColor` is ink on
  the bar in every theme, and it tilts rather than becoming a second picture —
  one control in two states.
- 27.5: Connect Four again, and this time the right fix. `around(me)` walks
  outward from the object, which is right for a thing on the floor of a room
  and wrong for an application: those live in a folder in the master room, and
  the master room is not anywhere — the walk reached #0 and stopped, having
  found nobody, while two people stood together in Limbo. An application on
  somebody's desktop is wherever *they* are, so both ways of finding an
  opponent now ask `around(the actor)`. Same function, right argument.
- 27.6: The row of numbers under the Connect Four board is gone. It came from
  the days when a square could not be clicked, and by the time squares could,
  every one of those numbers did exactly what the column above it already did —
  so what it added was a second way to do one thing and eight more places for
  the eye to go.
- 27.6: What made it removable rather than merely redundant: every square
  already carries its own column as its key, and a piece goes where it would
  fall rather than where it was clicked. So the board is the control, and the
  numbers were a label for a control that had grown one of its own.
- 27.6: The panel is 64 items now instead of 72, and the test that used to
  check the ninth row lines up with the eighth checks instead that every square
  in every row plays its own column — which is the property the removal rests
  on rather than a count of what happens to be there.
- 27.7: The pin was marooned in the middle of the title bar. `space-between`
  with a title and two controls spreads all three across the bar; the title
  takes the slack instead, so the controls stay together at the end where
  controls go.
- 27.7: Unpinning left the window hanging off the edge, and the page grew
  scrollbars to reach a window it had just put there itself. Two causes, and
  both are fixed. The pinned window sets `--text-width` to nine tenths of the
  *screen*, and nothing took it back — so a docked window ended up that wide
  inside a column narrower than that. It is cleared now whenever no width has
  been asked for.
- 27.7: And `fitOnScreen`, run when unpinning, when the browser is resized, and
  once at load — a layout saved on a wider screen arrives off the edge the same
  way. Too wide becomes nine tenths of the screen, too tall becomes half of it,
  and then it is moved somewhere that size fits. That order matters: where a
  thing fits depends on how big it is, and doing it the other way round places
  a window by a size it is about to stop having.
- 27.7: Nothing that already fits is shrunk. Both sizes are written back only
  inside the test that found them too big, and a `null` width is left null —
  it means "whatever the layout gives you", and turning it into a number would
  be a shrink nobody asked for and a window that stopped following its column.
- 27.7: A drag can no longer put any part of a window past the edge. It used to
  leave eighty pixels showing, which is enough to find a window by and not
  enough to read one — and the part hanging over is the part a page grows
  scrollbars to reach.
- 27.8: Double-clicking a thing that is already open closes it. The gesture
  that opens something is the obvious one for putting it away, and a desktop
  where the only way to shut a window is to go and find its corner cross is a
  desktop that makes you hunt. Every way of opening goes through the one
  function, keyboard included: Enter on an icon is the double-click's
  equivalent and must not be a second, different answer.
- 27.8: The second press asks the world for nothing. The window is already
  here, so opening it again would be a round trip to be told what the page can
  already see.
- 27.8: What counts as already open is a window that stands for *that object* —
  its own window, and any editor opened on it. Not a panel: a panel belongs to
  a script rather than to an object, it is not keyed by one, and closing it
  answers "cancel" to whatever is waiting on it. A double-click must not
  quietly do that, so Connect Four's board and the Approval Gallery are left
  alone by this.
- 27.8: Matched with a leading colon, because without it the tail of `#2` would
  match a window open on `#12`.
- 28.1: `GET /sound/<n>`, and the HTTP Range support this server has never had.
  A media element seeks by asking for byte ranges, and Safari decides whether a
  thing can be seeked at all from whether the *first* answer carries
  `Accept-Ranges` — so that header goes on every reply here, not only the
  partial ones.
- 28.1: The range crosses the gate **unresolved**. `bytes=500-` and
  `bytes=-30000` mean nothing until the length is known, and the length depends
  on which blob the world picks for this viewer — so the gate passes on what was
  asked and the world clamps it against a file it has just measured. Both ends
  of a `Range` are inclusive and a Rust slice's are not; that conversion happens
  in exactly one place, which is the only way it stays a detail.
- 28.1: **The blob read now happens with the world lock let go.** It never did.
  `Call::Picture` took the one mutex every connection, the scheduler and the
  journal go through, and held it across a whole-file read off disk — tolerable
  at two megabytes and nobody noticed. A song is several, re-read on every drag
  of the handle, which would have made seeking the most expensive thing anybody
  on the server could do. The world answers *what to fetch*; the fetching
  happens after the guard is dropped. The picture path is fixed too: same bug,
  smaller.
- 28.1: `Blobs::get_span` and `Blobs::size`, so a range reads only the part it
  wants. Slicing after a whole-file read would have saved the copy across the
  socket and not the thing that costs — and a blob never changes, which is what
  makes seeking into one need no lock and no revalidation.
- 28.1: `If-Range`, which matters here in a way it never did for pictures:
  `/sound/<n>` is a *mutable* address. Point the object at another file while
  somebody is scrubbing and, without this, they would be handed the middle of a
  different song and splice the two together — a decoder error nobody could
  reproduce from a log. A validator that no longer matches means start again.
- 28.1: A ranged request is never answered `304`. The picture route
  short-circuits on `If-None-Match` before looking at anything else, which is
  right for something with no ranges and would leave a media element waiting
  for bytes that never come.
- 28.1: `416` carrying the real length rather than `404`, because a browser
  given a `404` abandons the element instead of asking again for something
  sensible. Several ranges at once are answered with the whole file:
  `multipart/byteranges` is a lot of machinery for something every client
  already copes with.
- 28.1: `nosniff` on the sound route, and a closed list of content types
  checked on the way out. Pictures are safe from content-sniffing because
  `media::derive` decodes and re-encodes them — the bytes on disk are provably
  an image this server produced. Audio has no such step: it is stored as it
  arrived. That makes this the sharpest edge in the feature.
- 28.1: A sound that has not been approved is served to **nobody**, not even
  the person who could approve it, unless they say that is what they are doing.
  There is no blur to fall back on: a few seconds of degraded audio says less
  than the filename does and costs a transcoder to make.
- 28.1: The live proof that a range actually arrives over the wire needs a
  sound to have been uploaded, which is 28.2. What is checked so far is the
  route, the refusal without a session, and eleven tests over the clamping and
  the headers.
- 28.2: An audio file dropped on something goes up whole and becomes a **new
  thing inside it**, rather than an attribute of it. A jukebox holds records:
  approval is per track and `_SND_STATE` is one value, so a player carrying its
  own sound could hold exactly one song and could not have that approved
  separately from the next.
- 28.2: What a file *is* comes from the file. A `Content-Type` is a claim by
  whoever is uploading, and it matters more here than for pictures — a picture
  is decoded and re-encoded, so what is stored is provably an image this server
  made, while a sound is kept exactly as it arrived. The magic bytes are the
  only thing that decides. The near miss worth knowing about: a JPEG begins
  `FF D8` and a tagless MP3 begins with eleven set bits, and `D8 & E0` is not
  `E0`.
- 28.2: Its own size limit — three minutes of ordinary MP3 is four or five
  megabytes where two is generous for a picture — and its own pending queue,
  because somebody who has filled the picture queue has said nothing about
  music. One route carries both kinds, so the body limit is the larger of the
  two and each kind then checks its own and can say which was exceeded.
- 28.2: A track is named after the file and nothing else about it. Any path is
  thrown away rather than cleaned: a filename that arrived with directories in
  it is not one this server has business reconstructing.
- 28.2: The page sends a picture shrunk and a sound whole. Two genuinely
  different journeys rather than one with a flag — the server would only shrink
  a picture again, and there is nothing the page could do to a sound that would
  not be worse than the original.
- 28.2: **Checked live, end to end, which is what 28.1 could not do yet.**
  Uploaded a file, then asked for pieces of it: a whole request is `200` with
  `Accept-Ranges` and `nosniff`; `bytes=100-199` is `206`, `bytes 100-199/5010`,
  and byte-for-byte the right hundred bytes rather than merely the right
  number of them; `bytes=-50` resolves to `4960-5009`; past the end is `416`
  carrying the real length; a stale `If-Range` gets the whole file back instead
  of the middle of something else; and a conditional request **with** a range
  gets `206` and not `304`, which was the trap that would have left a media
  element waiting for bytes that never came.
- 28.3: A playlist is two things joined — the URLs written in the object's
  `TEXT`, and the tracks dropped into it, which are things inside it carrying a
  sound. Neither is more real than the other. Both come back in an order that
  does not wander (the lines as typed, the tracks by dbref), so two people
  looking at one player see the same list and a position in it means the same
  thing to both.
- 28.3: An object is a sound player because of its `VIEW`, and nothing else.
  That is what makes this something anybody can build rather than one blessed
  object: set the view and the thing is a player, whatever it is called.
- 28.3: `TEXT` is writable by anybody who can `@set` the object, so only `http`
  and `https` lines get into a playlist. `javascript:` and `data:` are the two
  that would turn a playlist into a way of running things inside somebody
  else's page, and `file:` is a way of asking their browser about their disk.
- 28.3: Playback is **not written down**. Its whole content is "where in this
  song are we now" — journalling that would be a change record per frame of a
  drag, and a world coming back up mid-song would be claiming to know something
  it does not. It dies with the process and the room falls silent, which is at
  least honest.
- 28.3: `send_room_event` takes `&self`, so `world`, `presence` and
  `send_event` sit together as immutable borrows and there is no collecting
  session ids into a vector first the way `open_panel` has to.
- 28.3: Not `push_if_changed`, and the reason is sharper than "the key would
  collide". It skips a resend when the state matches what a session was last
  sent — so walk out of a room and back in, and the digest still matches, and
  nothing is sent, and somebody stands in a room where music is playing hearing
  silence for the life of their connection.
- 28.3: An `ask` action, which is what a window sends when it opens. One thing
  covers walking into a room where something is already playing, a desktop that
  has just been swapped, and a world that has just been replaced — none of which
  any push could have reached.
- 28.3: A track ending is reported by the listener, and ignored unless it is the
  one actually playing. Two people reaching the end of the same song at the same
  moment would otherwise skip a track between them.
- 28.3: A track waiting for approval is stepped over, not stopped at — and if
  that is all there is, the refusal says so rather than silently doing nothing.
- 28.4: The room plays, not the window. Everybody standing there hears what is
  going whether or not they have opened anything, so the audio element and
  everything driving it live outside the desktop and the window is a view onto
  it. Which is also the fix for a real hazard: a desktop swap takes down every
  window, and a deploy is routine, so music that lived in one would stop
  mid-song every time somebody pushed a change.
- 28.4: Where a song should be is measured with `performance.now()`, never the
  wall clock. `Date.now()` steps when a machine syncs time and jumps when a
  laptop wakes up, and either would move the music under the listener.
- 28.4: Falling behind is nudged before it is yanked. A hard seek is audible
  and one per cent of speed is not, so a seek is kept for real divergence — a
  background tab whose timers were throttled, a stall while something buffered
  — and anything under half a second is caught up quietly.
- 28.4: The handle is dragged locally and sent on release. A message per pixel
  would be a message per pixel for everybody else in the room as well.
- 28.4: A browser will not play sound at somebody who has not touched the page,
  and one press is the whole cure — so the refusal is caught and the window
  says so. Silence with no explanation would read as a broken jukebox.
- 28.5: A Sound Player in Limbo beside Connect Four, and it is the shortest of
  the seeded tools by a long way: no script at all. An object is a player
  because its `VIEW` says so, so what makes this one a jukebox is one
  attribute, and anybody who sets the same on a shoebox has a jukebox in a
  shoebox. The object is an example rather than a mechanism.
- 28.5: A script would also have taken the double-click away from the window it
  is meant to open, since a scripted object answers its own double-click.
- 28.5: Its `TEXT` is the playlist, and the playlist starts out explaining
  itself — lines that are not web addresses are skipped, so the instructions
  live in the thing they are instructions for and cost nothing to keep there.
- 28.5: The playlist is written **only when it is empty**. `seed_admin_tools`
  runs on every start, and the playlist is precisely the part somebody is
  expected to change: a starting point that came back after every restart would
  be a starting point nobody could leave. The view and the description are
  still maintained, because those are the server's.
- 28.6: Sound Approval is a sound player whose playlist is everything waiting
  to be judged, and that is the whole trick: it reuses the window that already
  exists — the list, the bar, the controls — and adds only Listen, Approve and
  Delete against each row. Its own object beside the Approval Gallery rather
  than a section of it, because a sound cannot be blurred and a queue of them
  has nothing in common with a wall of blurred pictures except the word
  "pending".
- 28.6: What makes it the queue is its `_TOOL`, which the server sets and
  nobody else can. An ordinary jukebox cannot be turned into one by writing an
  attribute, which matters because opening it is how a sound nobody has
  approved gets heard at all.
- 28.6: It is the one part of the feature that is **not** broadcast. Everything
  else about sound goes to the room; judging is not something a room does
  together, and a queue is a list of things nobody else may hear yet.
- 28.6: Rejecting destroys the object as well as the bytes, unlike a picture. A
  picture is something a lamp wears and the lamp is still a lamp without it; a
  track *is* the sound, and an object left behind carrying nothing would be a
  nameless empty thing in somebody's jukebox.
- 28.6: The purge is best effort and the object goes either way. Bytes that
  could not be purged are a few kilobytes nothing points at any more; a track
  that survived being rejected is a moderator's decision undone. Only one of
  those is worth failing over, and it is not the bytes. A blob still wanted by
  a second track is left alone entirely.
- 28.6: Delete asks first. Approving by mistake can be undone by rejecting
  afterwards; rejecting destroys the bytes and nothing gets them back.
- 28.7: YouTube plays through YouTube's own player, in a hidden frame, driven by
  the same controls as everything else. It is the one source nothing we write
  could play: the media sits on addresses signed by running their obfuscated
  player code, locked to whoever asked for them, and served without any header
  letting another site read them — so a browser refuses to load them into an
  element of ours, and the only way round is to proxy the stream through this
  server, which is the one thing "streams from YouTube" must not mean.
- 28.7: Fetched the first time somebody plays a YouTube link and never before,
  so a desktop that plays none asks youtube.com for nothing at all. This is the
  first external resource the page has ever loaded, and that is worth it being
  the case only when somebody has asked for it.
- 28.7: The video is named by a known alphabet rather than trusted from the
  address it arrived in — whatever is in a playlist ends up inside a request to
  somebody else's site. One player is ever playing: the YouTube branch pauses
  the audio element and the audio branch stops YouTube, because two of them both
  believing they are the one playing is two songs at once.
- 28.7: A video whose uploader forbids embedding says so. There is nothing to be
  done about it, but a player sitting silently would look broken rather than
  refused. And YouTube is only ever corrected by seeking, and only past a second
  and a half: their player takes a playback rate neither reliably nor quietly.
- 28.7: Fixed the page scanner, which had now cost two real edits. `return
  /^[A-Za-z0-9_-]$/` was read as a division and its contents read as code, so a
  character class became five names declared nowhere. The character before the
  slash is a letter, so only the word can tell — it looks at the word now, and
  a genuine division is still a division.
- 28.8: A window is named by its kind as well as its object. Reported: resize an
  object's properties, then double-click it, and the player came back wearing
  the settings table's size. A window remembers how big it was made under its
  key, and the key was the object alone — so every kind of window on one thing
  shared one shape, and whichever was resized last decided it for all of them.
- 28.8: It also means the two can be open together, which is the right answer
  for a player in particular: looking at what a thing *is* should not close what
  it is doing.
- 28.8: Two places knew the shape of that key and both now agree. What looks for
  an object's windows matches either prefix and the object at the end — never a
  panel, because closing one of those answers "cancel" to whatever script is
  waiting on it.
- 28.9: A YouTube track played only for whoever pressed the button. Two causes,
  both page-side — the server was answering correctly all along, which a test
  of a non-owner pressing play confirmed before anything was changed.
- 28.9: The frame was hidden with `hidden`, which is `display: none`, which is
  the one way of hiding a frame that several browsers also refuse to *play*. It
  is a transparent one-pixel square in a corner now: rendered, so it plays, and
  invisible, so nobody has to look at it. There is no video to see in any case.
- 28.9: And a browser will not start sound for somebody who has not asked it to
  — which is everybody in the room except whoever pressed the button. The audio
  element rejects a promise when that happens and the page already said so;
  YouTube's player says nothing at all, it simply sits there, so the only way to
  tell is to look a moment later. It looks, and says the same thing.
- 28.9: The shortcut bar opens again rather than toggling. 27.8 gave the toggle
  to every way of opening a thing, and a shortcut takes one click — so one
  click opened a folder and the next click shut it. The toggle belongs to the
  double-click, which is where it was asked for; opening what is already open
  brings it to the front, which is what a shortcut has always meant.
- 29.1: The double-click toggle stops closing things nobody asked it to. Two
  causes, and the second is what the report actually meant.
- 29.1: **Space worked an icon.** An icon keeps focus after being clicked, so a
  space typed on the way to the command line reached the keyboard handler and
  shut the window that had just been opened. "It closes when you click the
  icons" was a space, not a click. Enter only now: Space is a typing key.
- 29.1: And the toggle closed **any** window standing for the object, so
  double-clicking an icon while its properties were open shut the properties
  instead of opening the folder — and a window opened from the settings control
  or a menu was closed by a gesture that had never opened it. It closes only a
  window it opened itself. A window is put away by whatever put it there.
- 29.1: Which the page cannot know in advance, because the world decides the
  window kind from the object's view — so a double-click notes what it asked
  about and claims the next window that comes back for it. A panel never goes
  through that path, so a script's panel cannot be claimed by construction
  rather than by a list of exclusions.
- 29.2: Right-click a field in a settings table and it offers to edit it. One
  gesture for every attribute, and which window opens is a question about the
  attribute rather than about the object: a script wants colour and line
  numbers, a picture wants a zoom and a crosshair, and everything else — a
  paragraph, a number, a choice, a line — wants a box the right shape, which
  the registry already says.
- 29.2: A new `value` editor for that last group, built by the same function the
  settings table uses. A value edited in a window and a value edited in a row
  are edited by the same code and validated by the same rules.
- 29.2: It saves when told to rather than as you type. A row in a table saves as
  you leave it, which is right for a row; a whole window was opened on purpose
  and is meant to be finished, and a paragraph half rewritten is not one anybody
  wanted saved.
- 29.2: The three buttons that did versions of this job are gone — "Edit with
  colour", "Adjust zoom and centring", and the portrait-as-button.
- 29.2: Removing them turned up a real hole. `PICTURE`, `ICON`, `ZOOM` and both
  focus numbers are all set by dragging rather than typing, so the settings
  table deliberately does not list them — which meant that with the buttons gone
  there was no row to right-click and **no way to reach the picture editor at
  all**. The portrait answers the same right-click instead. A test that looked
  like a stale assertion was the thing that caught it.
- 29.2: And a keyboard route, because the buttons this replaced could be tabbed
  to. Taking them away without one would have taken the editors away from
  anybody not using a pointer.
- 29.3: The profile editor's server half. Two permissions, and the difference
  between them is the design. **Seeing** is a command permission like any other:
  whoever may run `@profile` may open the editor and read every profile in it,
  which is most of what administration actually is. **Changing** is God's and
  stays God's — a profile granting the power to edit profiles would be a profile
  granting the power to grant itself anything, and the danger of the second name
  is that it looks like less.
- 29.3: Somebody who may only look is shown every profile and everything each
  one grants, but under People only themselves — and not by filtering a list
  that was gathered. A list that was collected and then trimmed is a list that
  was collected.
- 29.3: Holders are built in one pass. The only existing way to ask walks every
  object once *per profile*, so a window listing seven would have walked it
  seven times.
- 29.3: Commands are offered by canonical name only. `may_run` matches those and
  never an alias, so offering an alias would offer something that grants
  nothing.
- 29.3: Which turned up a real trap. The shipped `guest` profile lists a dozen
  **aliases** in its command set — `l`, `?`, `n`, `inv`, `wh` — alongside the
  canonical names. They grant nothing, because `may_run` never looks at them,
  but they are names somebody wrote. A round-trip through a checkbox editor was
  silently deleting them: the editor never showed them, so it could not tick
  them, so writing back the ticked list dropped them. `apply` keeps every name
  the editor did not show. An editor that lists eighty commands must not delete
  an eighty-first it never put on screen.
- 29.3: A genuinely unknown name — a command since removed — is reported rather
  than hidden, because a window that quietly dropped one would lose it too.
- 29.3: An apply is refused for anybody but God, and the window is still told
  the truth afterwards, so a refusal leaves it showing what is really there
  rather than what was asked for.
- 29.4: The profile editor's window. Profiles down the left, three tabs, and a
  footer that says what is waiting. What is held is a difference from what the
  server last said, kept per profile, and Cancel throws it away by asking again
  rather than by trying to undo anything.
- 29.4: OK applies every profile that was touched, not only the one on screen —
  ticking something, switching to another profile and pressing OK should not
  quietly lose the first.
- 29.4: Read-only is the same window with the boxes refusing to move rather
  than a stripped-down one. Hiding what is *not* granted would leave somebody
  unable to tell a narrow profile from a missing one.
- 29.4: Unticking a command on a profile that grants everything turns it into a
  list of everything-but-that, which is the only honest thing it can become —
  and the window says so before you do it rather than after.
- 29.4: The names the window cannot show — aliases, and commands since removed
  — are named at the bottom of the list and said to be kept as written, because
  a count that does not add up deserves an explanation.
- 29.5: Three ways in. A **Profiles** tool inside the Admin object, seen by
  whoever may run `@profile` — the same question the editor asks when it opens,
  so a shortcut somebody can see is one that will work. A **`@profiles`**
  command that opens the window for a browser and always prints the listing, so
  a terminal has an answer rather than silence. And a **person's properties**,
  where the profiles they hold are listed and double-clicking one opens the
  editor on it.
- 29.5: `@profile` itself now parts company between reading and writing. Whoever
  the command table lets run it may look — knowing what a profile grants, and
  being able to answer "why can that person do that", is most of what
  administration is, and it hands over no power. Every form that *changes* a
  profile still refuses anybody but God, and the check moved from the door to
  the branch that changes.
- 29.5: A person's profiles are sent to that person and to anybody who may look
  at profiles at all — and to nobody else, at all, rather than as an empty list.
  Which is why the window draws nothing instead of an empty heading: "none" and
  "not your business" must not look the same.
- 29.5: The editor is one window however it was reached, so an object whose view
  is `profiles` asks for it rather than building a second empty frame around it.
- 29.6: The desktop would not load at all. `const openedByClick` — added in 29.1
  as plain `opened` — collided with the `function opened()` that the shell calls
  when the socket comes up. A `const` and a function of one name in one scope is
  an **early** error: the module fails before a line of it runs, `import()`
  rejects, and the shell says the desktop could not be loaded. Which it did.
- 29.6: The parser test passed on it, and that is the part worth keeping. Boa
  parses the file perfectly, because early errors are not parse errors — so a
  test that says "this is valid JavaScript" says nothing about whether the
  module will start. Verified both ways: with the bug put back, the new check
  fails naming the two lines and the parser test still passes.
- 29.6: The same check found a second, quieter one shipped in 28.4. Two
  *function* declarations of one name in a scope are legal and the last one
  wins, so the `note` that writes a line to the log was shadowed by the `note`
  that builds a paragraph inside a window — and "The desktop was updated" had
  been building an orphan paragraph and throwing it away ever since.
- 29.7: OK and Cancel put the window away. Both did their work and then left it
  sitting there, which is not what either word means.
- 29.7: Cancel needs nothing put back. Nothing was written — that is the whole
  point of holding the changes — so dropping what was held *is* the revert, and
  the corner cross means the same thing. Held changes go with the window either
  way: leaving them behind would mean a window opened later started out
  disagreeing with the world for reasons nobody could see.
- 29.7: The trap in closing on OK: every apply is answered, and the answers
  arrive after the window has gone. Without a flag saying one is wanted, the
  editor would shut and then reappear, once per profile that had been changed.
  An answer to something nobody is looking at any more is worth keeping and not
  worth showing.
- 29.8: Somebody who connects into a room where music is playing now hears it.
  They did not before: playback is announced when somebody *touches a control*,
  so everybody already in the room hears it and an arrival was never in the room
  when that happened. The principle was in the plan — "told the state as part of
  arriving" — and the arriving half was never built.
- 29.8: Three ways of arriving, all the same thing: connecting, coming back
  after a restart, and walking through a door. After a restart what there is to
  say is silence, and it is said rather than left for somebody to work out from
  the quiet.
- 29.8: **Silence is a state and has to be sent.** The only thing that ever
  stops a listener's audio is being told to, so somebody walking *out* of a room
  carried the music with them. Now leaving says so.
- 29.8: The approval queue is left out of all of this. It is answered to
  whoever opened it and belongs to no room, so an arrival must not be handed
  somebody else's moderation queue.
- 29.9: The world window's scrollbar is dressed like its title bar. The
  browser's own is an opaque strip down the side of a window that is otherwise
  translucent, so it read as furniture standing on the room rather than as part
  of the window.
- 29.9: The title bar draws exactly one thing — a rule in `--edge`, with no
  ground of its own — so the scrollbar draws the same: a transparent track and a
  mark in the same colour, inset by a transparent border rather than made
  narrow, so it stops short of the window's edge the way the bar's rule does.
- 29.9: Both spellings, `scrollbar-color` and the `::-webkit-scrollbar` family,
  because they are two standards and a browser implements one of them.
- 29.9: The test also asserts the *title bar* still has no background, since
  "like the title bar" would otherwise be a claim about something that had
  quietly changed underneath it.
- 29.10: The scrollbar was noticeably thinner on Firefox than on Chrome, and the
  reason is a limitation rather than an oversight: `scrollbar-width` takes only
  `auto`, `thin` or `none` — no number — and Firefox has had no scrollbar
  pseudo-elements for years. `thin` was as narrow as it goes.
- 29.10: So the widths swapped roles. `auto` is the wider of the two keywords,
  and the gutter that *can* be set is now set to meet it: fifteen, less a
  four-pixel inset, so the mark is seven and the space around it is empty. The
  one that cannot be adjusted has to be the one the other matches.
- 29.10: Close rather than identical, and worth saying plainly: `auto` is the
  platform's own width and differs between platforms, so Firefox on Windows and
  Firefox on Linux will not agree with each other either. Pixel-for-pixel across
  every browser would mean hiding the native scrollbar and drawing one, which is
  a real widget with drag, wheel, keyboard and resize behaviour to get right.
- 29.11: The shortcut bar opens on a double-click now, like an icon. These are
  the same objects the icon column holds — what lives in the master room is
  drawn on every desktop — so opening one should not be a different gesture
  depending on which side of the screen it happens to be on. The Applications
  folder is a master-room object, which is why this was the surface the report
  landed on.
- 29.11: It was a single click, which had two consequences. The second half of
  a double-click landed as a second press, so a window that was already open
  was torn down and rebuilt in front of somebody who had asked for it once —
  which looks exactly like closing and reopening. And there was no way to put
  one away with the gesture that opened it.
- 29.11: One click now does nothing, and that had to be said out loud rather
  than by omission: a `<button>` fires on click by default, so leaving the old
  handler off was not enough — it has to be stopped, or the previous behaviour
  stays underneath the new one. Enter on a focused shortcut does what the
  double-click does, or the bar would be openable from a keyboard and not
  closeable.
- 34.1: Reported as a destroyed room still showing on the map. The cause was
  that nothing prunes `_VISITED`, and `allocate` hands a freed dbref straight
  back out — LIFO, immediately, to an object of any type — so a new room
  inherits the old one's place on everybody's map.
- 34.1: Fixing it by scanning every player at the moment of destruction would
  have made it worse. `destroy` already walked the whole store twice while
  holding the one world lock, which at a million objects is a fraction of a
  second in which nobody can type. One of those two walks — the orphan-home
  scan — is now a chore instead. The other, destroying the exits that led into
  the room, is left alone for now: deferring it would mean a door that leads
  somewhere gone, which is a decision about play rather than about cost.
- 34.1: The reason that scan came *first* was that somebody whose home is the
  room would otherwise be evacuated into it — it still exists while its
  contents are being carried out. `World::refuge_from` keeps that, bounded by
  what is standing in the room rather than by the size of the world.
- 34.1: A chore names the types its dbref must not be handed out as, rather than
  the machinery withholding it from everything. A dead room's number is unsafe
  as a room and harmless as a rock, and the next chore — about a destroyed
  player — will say `player` and nothing about rooms.
- 34.1: The queue is an attribute, `_CHORES` on the master room, because a
  snapshot is a header line and one object per line and has nowhere else to put
  state belonging to the world rather than to an object. As an attribute it
  journals, snapshots, replays, rewinds and reaches a standby with no new code
  in any of them; a new `Op` variant would have needed all five taught about it
  and would have broken a standby running the old binary.
- 34.1: How far a sweep has got is *not* persisted — a restart starts that chore
  again, which is free because chores are idempotent, and persisting it would
  have meant a journal record every couple of milliseconds.
- 34.1: `_VISITED`'s accessors moved from `cmd::movement` to `db::visits`,
  because `src/db` does not depend on `src/cmd` and now both ends of the server
  need the format: walking writes it, the sweep prunes it. Same shape as
  `db::grid` holding `_GX`/`_GY`/`_PLANE`.
- 34.1: `world.default_home` had been declared in the configuration since it was
  written and nothing read it. The rehome sweep is the first thing that does. It
  is Limbo by default, which is what a character has always been given, so a
  server that never touched the setting sees no change.
- 34.1: Left for later, found while looking: a destroyed player's belongings keep
  `owner` pointing at a dbref that can be recycled, and `perm::can` grants
  everything to an owner — so a new character landing on that number inherits
  rights over a stranger's things. That is the next chore and the most
  consequential of them. Also unpruned: `_PIC_BY`/`_SND_BY`; `@destroy` purges
  no blobs; `free` is never rebuilt at load, so a dbref destroyed before the
  last dump is unrecyclable for ever; and `Scheduler::kill_for` exists to stop a
  destroyed object's scripts and is called from nowhere.
- 35.1: The question was whether to embed Clay's `app.js` or write one. Neither,
  in the end: Clay's is 759 KB and 15,086 lines of a whole separate client — its
  own windowing, themes, keybind editor, Discord bridge — and the wanted part is
  `parseAnsi` at lines 7764–8242, whose only outside references are `escapeHtml`
  and `state`. So its state machine was taken as the specification and rewritten
  here. Its SGR coverage is exactly reproduced, including bold-meaning-bright and
  the xterm cube's odd levels.
- 35.1: The one thing not carried over is how it emits. Clay builds a string of
  spans and hands it to `innerHTML` behind a sanitiser; this builds nodes. What
  is being drawn is what one player typed at another, so the rule that the rest
  of `app.js` already keeps — nothing parses markup out of a string — is worth
  more here than anywhere else on the page.
- 35.1: Keeping the state as values rather than as CSS class names also made
  reverse video fall out for free. Clay has to recover the colours back out of
  its own class names and style strings with a regex to swap them, because by
  then the string is all there is.
- 35.1: Four of the five themes are light, and ANSI was drawn up for a black
  screen. Two of the sixteen names are therefore lies on paper: `7` is "white",
  which a world uses to mean ordinary text, and `15` is "bright white", which it
  uses to make something stand out. On a light ground those are a mid grey and a
  near-black respectively, and a palette that took the names literally would
  print those lines in invisible ink. The bright eight are more saturated than
  their partners rather than lighter, for the same reason, and yellow is an
  amber because there is no yellow that reads on white.
- 35.1: Four SGR codes Clay does not handle were added — 22, 23, 24 and 25, the
  ones that turn bold, italic, underline and blink back off. Without them a world
  that stops being bold goes on shouting to the end of the line.
- 35.1: Blink is inside the `prefers-reduced-motion: no-preference` block, which
  a test enforces: motion on this page is added for people who have not asked for
  less, never taken away from those who have.
- 35.1: Seen in a browser, in both a dark theme and a light one, with the real
  renderer sliced out of `app.js` rather than a copy of it — the sixteen colours,
  backgrounds, all six marks, reverse video, a 256-colour ramp, a true-colour
  gradient, box-drawing that still lines up in columns, and emoji.
- 35.1: Nothing emits ANSI yet, so none of this shows in the running game. That
  is 35.2, and it is where the real question is: who may write a colour code into
  an attribute, and what stops one being left open at the end of a line.
- 35.2: Colour is written `%xr` and turned into escapes on the way out, because
  there is no key for an escape character, a web form will not carry one, and a
  database full of control bytes is one nobody can read with ordinary tools. The
  scheme is PennMUSH's `%x`, which anybody who has built on a MUSH already knows.
  There is no separate set of codes for the bright eight because there never was
  one: `%xh%xr` is bright red, and the renderer written in 35.1 reads it that way.
- 35.2: Converted in `send_text_to_session` — the last place a line is a line
  rather than bytes — so every message is covered and none of them has to
  remember to be. `%%` is a literal per cent and anything else after a `%` is
  left alone, so "a 50% chance" is prose.
- 35.2: Every line that carries a colour ends reset. Without it one person
  forgetting `%xn` in a description paints every line everybody sees afterwards,
  including lines that person did not write.
- 35.2: The desktop's panels get the markup *stripped* rather than rendered —
  they draw a description as part of a window, where a bare `%xr` would be
  somebody's markup showing through the furniture. The editable copy keeps every
  character, or editing a description would quietly throw its colour away. One
  reader with two endings, so the two can never disagree about where a code
  stops. Colour inside the panels is a later step if it is ever wanted.
- 35.3: Clay's more mode pauses output until somebody has caught up. That is
  right for a terminal with no memory and wrong here: a browser keeps every
  line, so nothing is lost by scrolling past, and a room where people are
  talking is one where holding their words for a keypress means answering a
  minute late. So nothing is ever withheld — what stops is the window's habit
  of staying stuck to the newest line, once a screenful has gone by faster than
  anybody could read it. A bar says how many are below; pressing it, or
  scrolling back to the bottom, resumes.
- 35.3: A screenful is measured from the window's own height, because the window
  is resizable and a fixed number would be meaningless at one size and maddening
  at another. Never fewer than eight, or a window dragged down to two lines tall
  would stop following every time somebody spoke twice.
- 35.4: Four actions — the two history keys, catch-up and focus-input — kept in
  `_KEYS` and sent whole in the prefs message, defaults included, so the page
  never holds a second copy of the defaults to fill gaps with. `@bind` lists and
  moves them.
- 35.4: Enter is deliberately not on the list. Bound to a key that could not be
  reached it would take away the means of typing the command that put it back.
- 35.4: A key already spoken for is refused rather than shared. One keystroke
  doing two things is a list nobody can read and a race the page would have to
  pick a winner in. Swapping two means clearing one first, which is two commands
  and an obvious story.
- 35.4: Catch-up on End keeps the bargain the arrows already made: the key
  belongs to the text first. End means "the end of this line" to anybody typing,
  and only means "the end of the log" once there is no line left to go to the
  end of.
- 36.1: Asked whether to embed a model, call a local service, or run a program.
  A program: it adds no crate at all — tokio's `process` feature was already on
  — it needs no daemon kept alive, and it leaves the choice of model to whoever
  runs the server rather than fixing it at build time. Ships off; an empty
  `[caption] command` says so when anybody asks.
- 36.1: A caption is not a description, and they are kept apart on purpose.
  `DESC` is what a person wrote and what `look` shows; `_CAPTION` is a machine's
  draft of one, internal so only the server writes it, and shown only to
  somebody who can accept it. `@caption <obj>=accept` copies it across through
  the ordinary `set_attr` path as them, so it is validated and owned exactly as
  if they had typed it. A right-click must not be able to overwrite prose.
- 36.1: Two things in the plan were wrong and were found by reading the code
  rather than by running it. A command cannot reach the hub — `Ctx` carries the
  world and a list of *wishes* that `run_command_maybe_quietly` acts on, which
  is how `@boot` and `@reload` work — so `@caption` records one. And
  `push_views` pushes the room, map, shortcuts and prefs and nothing else: there
  is no way to send somebody an object window. So the person is told in words,
  which a terminal needed anyway, and the page asks again on a widening
  schedule.
- 36.1: The queue is the script fetcher's shape, not the upkeep sweep's. The
  sweep takes bounded slices under the lock; this waits minutes for something
  outside and must not be holding anything while it does. It differs from the
  fetcher in two ways on purpose: one runner rather than a task per request,
  because a machine has one model; and a bounded channel, because a fetch is
  rate-limited by the scripts making them and a right-click is limited by
  nothing.
- 36.1: The answer carries the picture's hash out and back, and is thrown away
  if `_PIC_FULL` has changed since. A minute is long enough for somebody to have
  dropped a different photograph on the lamp, and a description of the one that
  used to be there is worse than none — nothing about it would look wrong.
- 36.1: `kill_on_drop(true)`, and it matters. The supervisor sets the opposite
  for the world process because it means to stop it politely; a model is the
  other case entirely. Without it, every `@reload` would leave gigabytes and
  every core running, orphaned. A timeout does not end a process by itself
  either — dropping the future that was waiting only stops the waiting.
- 36.1: What a program prints is cleaned in an order that is not arbitrary:
  control characters go *except newline* (the existing precedent drops all of
  them, which would take the paragraph breaks this feature exists for), then
  every `%` is doubled so a model writing `%xr` cannot colour somebody's
  description, then it is cut to length — after the doubling, or the cut could
  leave half a pair and make a colour code out of the tail.
- 36.1: `_CAPTION` is `AttrKind::Text` where every `_PIC_*` neighbour is `Line`.
  `Line` refuses newlines, which is right for a hash and fatal for a paragraph.
- 36.1: Driven end to end against a real server with a stand-in describer — a
  shell script that prints two paragraphs — through upload, `@caption`, asking
  again, accept, and `look`. The staged copy of the picture is gone afterwards.
  The whole feature is testable without a model, which is the best argument for
  the subprocess shape.
- 36.1: Scope: this lands on a thing's `PICTURE`. The portrait in the properties
  window hardcodes that attribute whatever the object is, so a room's
  `BACKGROUND` is a follow-on rather than an accident.
- 36.2: Reported as there being no way to ask a room for a description, and it
  was exactly that. The properties window drew its picture from `PICTURE`; a
  room wears one as `BACKGROUND`, so a room's window had no picture in it and
  therefore nothing to right-click. The `_PIC_*` family underneath is shared, so
  `@caption <room>` had worked all along — only the way in was missing.
- 36.2: Which attribute the picture is in became the server's answer rather than
  a constant on the page. Saying `PICTURE` for everything was harmless while
  only things had one, and wrong the moment a room's was drawn: the right-click
  would have offered to edit an attribute the room does not have.
- 36.2: And so did whether it can be described at all. The page had been
  deciding from whether a picture URL was there, which is true of the paintings
  that ship with the server — those are a URL and nothing else, so "Generate
  description" appeared on them and failed when taken up. `describable` is now
  whether `_PIC_FULL` has bytes behind it, which is the actual question.
- 36.2: Seen working against llava on the GTX 1060: a background uploaded to a
  dug room, described in ten seconds, accepted into the room's `DESC`.
- 36.3: Reported as the descriptions being completely wrong, and they were. Asked
  about a photograph of the TARDIS console set, `llava` answered with
  "wood-framed portraits of the various doctors", "a small model of a Dalek" and
  "a white rug" — none of which are in it. On a nocturne painting it insisted
  the image was a collage of two paintings.
- 36.3: The cheap levers were tried first and did not fix it. A stricter prompt
  helped the wording; a temperature of 0.1 made the answer *consistent* rather
  than correct — llava called the same painting a diptych three times out of
  three. That is a model seeing something that is not there, not a model
  guessing.
- 36.3: `qwen2.5vl:3b` gets the same pictures right: circular illuminated panels
  and a raised console for the first, and moss, puddles, a flat-roofed building
  and autumn trees for the second. It is smaller than llava (3.2 GB against 4.7)
  and about twice as slow. It is now what the configuration and the README
  recommend.
- 36.3: The default prompt was rewritten by watching answers without each
  clause. "Only what is visible" is the one that matters: asked openly, a model
  explains what a place is *for*, which is where the inventing starts. Asking
  for a "room description" was tried and rejected — it made the model force an
  outdoor photograph into a room, inventing walls out of the rocks.
- 36.4: Reported as the same description coming back every time, and it was a
  fluent paragraph about a bustling market with a woman in a red dress — a
  scene from no picture anybody owned. That is what a vision model prints when
  it is handed no picture at all and answers from the prompt.
- 36.4: The cause was a relative path. `db.dir` is `data` by default, so the
  staged picture went over as `data/scratch/<hash>.jpg`; this server resolves
  that against its own working directory and the program resolves it against
  its own, finds nothing, and — in ollama's case — says nothing about it and
  describes a picture it never saw. `Handed` canonicalises now, so the name
  means the same thing to everybody.
- 36.4: Every live test of this feature had used an absolute `dir`, which is why
  three rounds of them missed it. The test added for it changes directory and
  asks with a relative path, which is what the shipped configuration gives.
- 36.4: The flashing was the second half of the same report. The page asks again
  on a widening schedule because nothing can push an object window, and every
  ask rebuilds the window — but it went on asking to the end of the schedule
  whatever happened, so a description arrived and the window then flashed five
  more times underneath somebody reading it. It stops when one arrives.
- 38.1: Double-clicking a room on the map walks you to it. It used to open the
  room, which is what a double-click does everywhere else on the desktop — but
  a map is a picture of where you are rather than a list of things, and what
  somebody wants from a place they can see is to go to it. Opening one is still
  on the right-click menu every object has, which is also how a room gets its
  background picture.
- 38.1: `grid::route` is breadth-first, so the way found is a short one rather
  than the first one stumbled on. It will not route through a room nobody has
  been to — the map draws only where somebody has walked, and taking them
  through anywhere else would be the map answering with knowledge it does not
  admit to having — and it will not route through a `DARK` door, which gets no
  button on the map either.
- 38.1: The way is worked out before anybody moves. A walk that got halfway and
  stopped would leave somebody in a room they never chose, blamed for a door
  they could not have known was shut.
- 38.1: **There are no locked exits in gom.** The flag vocabulary is ABODE,
  DARK, LINK_OK, STICKY, HAVEN, QUIET, GUEST, PICTURE, GLOBAL, ENTER_OK, and
  nothing refuses a move. So "something blocks the way" today means a door that
  is not there, a door that is hidden, or a way that only runs through somewhere
  unvisited. One sentence covers all three on purpose: standing in a room, none
  of them look any different. When locks arrive, `route` is where they go and
  the sentence will not have to change.
- 38.1: `go` was split so `step` does the moving and the announcing and `go`
  adds the looking. Five rooms walked is one description to read, not five —
  and every room in between still hears somebody cross it.
- 38.1: `Ctx::notice` is new: something worth seeing and not worth keeping. A
  refusal stays until somebody presses OK, which is right when they have to know
  and wrong when they have already found out by not moving. It goes out as a
  window that takes itself away after five seconds *and* as a line, which is the
  bargain `show_dialog` already makes — a terminal has nowhere to put a window
  and drops the event, so a notice sent only as one goes quiet exactly where it
  is needed most. That was found by running it: the first version said nothing
  at all over telnet.
- 38.2: The model answers "The scene depicts a futuristic control room", which is
  a sentence about a picture rather than a description of a place. Twenty stock
  openings are recognised and traded for one of seven in the second person —
  "You see", "Before you is", "Laid out before you is" — picked at random so a
  house full of described rooms does not read like a form letter.
- 38.2: Matched longest-first, or "The scene depicts" would lose to "The scene"
  and leave "depicts a control room" glued to "You see". Text that does not
  begin with a stock phrase is left exactly alone: something already written as
  a description would be made nonsense of by having "You see" put in front of it.
- 38.2: None of the seven may end in "in" or "on". Those put the reader inside
  whatever follows, and half the pictures anybody hangs up are of outdoors —
  "You are standing in a rugged coastline" is not a sentence. "Looking at" one
  is fine, which is why the test names the two words it means.
- 38.3: The flashing was reported again and was still there, because the first
  fix was the wrong half. The page asked for the whole object every few seconds
  until a description turned up — and a description takes twenty seconds, so it
  rebuilt the window at four, six and ten before there was anything to show.
  Stopping once it arrived never helped. The server pushes a `caption` event
  carrying the words and nothing else, and the page puts them into a slot that
  was already in the window. Nothing is asked for again and nothing is rebuilt.
- 38.3: The slot exists even when empty, and is hidden while it is. A place
  that had to be created first is a place that cannot be filled without
  rebuilding the window around it.
- 38.4: Exits are named `North` now, not `north` — they are read in a list at
  the foot of every room description, beside names like "Oak Door", where the
  lower case was the odd one out. `Direction::proper` is separate from
  `Direction::name` on purpose and the two must not be merged: `name` is the
  word on the wire, which the page turns into `map-way-north`, and a capital
  there would be a road that stopped being drawn.
- 38.4: Worlds dug before this get their capitals at the next start, by a pass
  beside the ones that seed profiles and fill in missing attributes. Only the
  first letter: `oak door` becomes `Oak door` and not `Oak Door`, because what
  somebody typed after the first letter is theirs and a pass that tidied their
  capitals would argue with them every time the server started.
- 38.4: Nothing about typing changes — names are matched without regard to case,
  so `north` still opens the north door, and `n` is still an alias. Five tests
  had the old spelling written into them and were updated.
- 38.5: The pinned window was nine tenths of the screen measured from the left
  edge, so on a wide screen it ran under the icons and on a narrow one it left
  a stripe of room showing for nothing. The desktop's grid already keeps a
  column for the icons, so it is now all of what it is given but ten pixels.
- 38.5: Its height is measured from the map's bottom edge rather than taken as
  a fraction of the screen, with a seventeen-pixel gap — ten was the first
  guess and sat tight against the map's rounded corner. The map's height follows its own width and nobody
  writes it down, so a fraction ran up behind it on a short screen. Only while
  the map is in its corner: carried off somewhere else it is not the thing the
  window has to stay clear of.
- 38.5: Icons snap to the lattice when dropped. Left where the hand stopped,
  two side by side sat a few pixels out from each other — and the nudge needed
  to straighten one was smaller than the drag that starts a move, so it could
  not be put right by hand either.
- 38.6: Most of what an object has is nothing. A thing fresh out of `@create`
  lists ten settings and seven of them are empty — both failure messages, both
  of the ones other people see, the script, the long text and who may see it —
  so the list somebody opens to find `DESC` was mostly rows saying "—". They
  are hidden now, behind a checkbox that says how many there are.
- 38.6: Hidden rather than dropped. An empty setting is still a setting, and
  somebody who wants to write one has to be able to find it. The hiding is the
  stylesheet's, so ticking the box costs no round trip and rebuilds no window.
- 38.6: The checkbox starts off every time the window opens. It is a way of
  looking at the list rather than a setting of its own, and one that remembered
  itself would be a fourth thing to explain in a window that is already a list
  of things to explain.
- 38.6: Asked also to hide what cannot be edited directly, "for example the
  zoom attributes" — those were already gone. `ICON`, `PICTURE`, `ZOOM`,
  `FOCUS_X` and `FOCUS_Y` have been kept out of this table since the picture
  editor was built, along with every server-maintained `_` attribute. What is
  left is editable: `DESC`, the four messages, `TEXT`, `SCRIPT` (through its own
  editor), `VIEW`, `VISIBLE_TO`, `ICON_SIZE` (which `@iconsize` sets), and on a
  player `SEX`, `THEME` and `ARRANGE`.
- 39.1: A calculator in GOMTalk: sixteen keys in four columns on a black ground,
  digits blue, the four operators orange, equals green, and Clear as the one
  button drawn as something to be careful with. The sum so far is the window's
  title, because a panel has nowhere else to put a line of its own.
- 39.1: The keys are panel *items* rather than buttons, and that is the reason
  the window has any colour in it: a button here is either ordinary or
  dangerous, while an item can be any of the eleven colours and either shape.
  Clear is the exception and stays a button, because `danger` is exactly what
  it is.
- 39.1: It goes wherever Connect Four is rather than at an address of its own. A
  new world has both in room 2; a world somebody has tidied has them in whatever
  they made to keep such things in, and a calculator that appeared in the lobby
  instead would be a thing they had to put away again.
- 39.1: `round(x)` and `round(x, places)` were added to the language for it.
  Nothing else could shorten a number — there is no floor, no modulo and no way
  to cut a string — so a third came out as 0.3333333333333333, which is an
  honest answer and a poor one to read off a keypad.
- 39.1: Dividing by zero stops a script dead: not an error a handler can catch,
  the end of it. Both ways in ask first, and a test counts the two guards — a
  calculator that fell over on a key anybody might press would be one nobody
  trusted.
- 39.1: Chaining took the most care. `send` queues rather than runs, so an
  operator pressed while another is pending cannot simply be stored — the sum
  that has not happened yet would overwrite it. It waits in `NEXTOP` for the
  sum to pick up, which is what makes 2 + 3 + 4 come to 9 rather than 7.
- 39.1: Driven for real over a websocket, key by key, in a fresh world: 12+3=15,
  2+3+4=9, 1.5*4=6, 1/3=0.3333333333, and 7/0 says so instead of dying. And from
  a terminal, where there is no window to press: `CALC 12 * 8`.
- 39.1: A test that every script this server ships actually compiles was added
  at the same time, and there had not been one. A tool whose script will not
  parse does nothing when it is double-clicked and says so to nobody.
- 39.2: The offer to have a description written was on one picture in the
  window — the portrait at the top. A room keeps its picture as a *setting*,
  so the row holding the very same picture offered to edit the address and
  nothing else, and the window that shows a picture full size carried no
  markers at all and fell through to the browser's own menu. It is now on every
  field that opens the picture editor, sent per row by the server, because
  whether there is a picture to look at is the server's question and not the
  page's.
- 39.2: The bigger half: what counts as a picture. The rule was "was it
  uploaded", which is a rule about the blob store rather than about pictures,
  and it refused every room nobody had dropped a photograph on — which is most
  rooms in most worlds, since every room dug without one is given one of the
  five built-in scenes. Those are files on this disk. They can be described
  like anything else, and now are.
- 39.2: `caption::Subject` says which of the two a picture is and doubles as the
  answer to "is it still the same one?", asked again when the words come back.
  That replaced comparing `_PIC_FULL` to a hash, which had no answer at all for
  a picture that was never a blob — and it means swapping a shipped scene for an
  uploaded photograph counts as a change, which comparing hashes would have
  missed.
- 39.2: What is still refused is a picture on somebody else's machine. An
  attribute holding `https://…` is an address, not bytes, and offering to
  describe one is an offer that fails a minute after it is taken up.
- 39.2: The path has to be absolute before anybody else resolves it — the same
  lesson `Handed` learned when a relative `data` directory made ollama describe
  a market that was not there. A shipped picture needs no staging, since it
  already ends in what it is, so it is canonicalised in the worker instead.
- 39.2: Proved against the real model: room #2 wears `tavern.jpg`, a Daubigny
  etching of a near-black room lit by one small candle. What came back was a
  dimly lit room, a single candle, long shadows, bare dark walls and scattered
  things on the floor. That is the picture, not a guess at one.
- 39.3: Double-clicking the map moved you and said nothing, while the arrow
  button an inch above it described the room you walked into. The walk was
  right all along: `goto` looks at the end of it like every other arrival. The
  page was sending it `quiet`, which hushes everything a command says to
  whoever sent it — right for a line the page sends on its own account, such as
  saving a field, and wrong here, because the thing being hushed was the look
  you get for arriving somewhere.
- 39.3: The refusals come back the same way now. "You do not know the way
  there." belongs where "You cannot go that way." already was, which is the
  text window, because the arrows beside it have never been hushed.
- 39.4: Reported: "I assigned my character admin and then the wizard profile and
  the profile removed the admin profile." `@assign` stated the whole list, so
  the second line read as a grant and was a grant and a silent revocation. It
  adds now, and `@deassign` says the other direction out loud. Rights are a
  union everywhere else in this server — `perm::may_run` asks every profile
  somebody holds — so the command that adds to the union is the one that
  matches what a profile is.
- 39.4: `assign` keeps its replace semantics underneath, because the profile
  editor needs them: it applies one profile's holders against what they were,
  which is a whole-state write by nature. `grant` and `revoke` are the
  read-modify-write above it, and the commands use those.
- 39.4: `grant` validates only the names being added, not the ones already
  held, and that is the bug it exists to avoid: `@delprofile` leaves its name
  behind on everybody who held it, so re-validating the whole list would mean
  one deleted profile stopped a person from ever being granted another.
  `revoke` accepts a name that is not a profile at all for the same reason — it
  is the only way to sweep one of those up.
- 39.4: Saying the same thing twice is not an error in either direction: a
  profile named twice in one line, one already held, one never held. Somebody
  making sure is not somebody making a mistake. Both commands always say back
  the whole list when they are done, because what went wrong with the old
  `@assign` was that the list it left behind was not the list the person thought
  they had asked for.
- 39.4: `@assign Ada=` used to clear every profile she had. It asks which one
  now: clearing everything is worth having and not worth doing by leaving a line
  unfinished.
- 39.4: It cost the sandbox test two commands instead of one — making somebody
  a guest is now `@deassign player` and `@assign guest`, because a new character
  already holds `player`. That was always what it meant; it used to happen as a
  side effect.
- 39.5: Reported: the calculator "just shows blue, green, and yellow squares.
  There are no numbers on each square." The page hid the label of anything
  coloured. That rule came from Connect Four and is right there — a disc with a
  letter printed across it is not a disc — and it is wrong about every square:
  sixteen keys came out blank, each knowing perfectly well that it was a 7.
  `shape` decides it now rather than colour, which is the distinction that was
  meant all along: round is a counter and wears its label as a name, square is
  a box and wears it on its face.
- 39.5: That made eleven fixed background colours load-bearing for the first
  time, because nothing had ever been written on one. The theme's own ink is
  near-black on the light themes, so a label came out dark on dark blue. Each
  colour now names its own writing, picked as the better of white and
  near-black against that exact background, with the ratio in the comment
  beside it — orange, yellow, grey and white take dark writing and the rest
  take white.
- 39.5: Reported: "The output seems to be displayed on the title bar, which
  isn't a very standard way of doing it." It was, for want of anywhere else to
  put a line. `display "…"` is a panel read-out now: large, right-aligned,
  tabular figures, above the items and on the script's ground rather than the
  window's. A title says what a window *is*; a read-out says what it reads, and
  a window behind another has no title showing at all.
- 39.5: Tabular figures and no wrapping, because what goes there is nearly
  always a number being changed a digit at a time, and digits that shift
  sideways as they are typed are digits nobody can read while typing them. The
  `direction: rtl` trick that pins the right-hand end was tried and dropped: it
  would reorder "12 + 3" as readily as it would scroll it.
- 39.5: The read-out caught a bug the title bar had been hiding: after pressing
  `+` it read "12 + 12", because SHOWN is still the number that became the
  left-hand side until the next digit replaces it. It shows "12 +" and waits.
- 39.5: Driven key by key over a websocket on a fresh world: 12+3=15, 2+3+4=9
  (reading "5 + 4" after the second operator, which is the chaining showing its
  work), 1.5*4=6, 1/3=0.3333333333, 7/0 says so and clears to 0.
- 39.5: The calculator's script is refreshed in place on boot like the other
  shipped tools, so an existing world gets the read-out without being rebuilt.
- 39.6: The corner bracket on the world window stayed drawn while it was
  pinned, which is a mark promising a resize the layout has already decided:
  three of its four edges are the layout's, and since 38.5 the height is
  measured from the map down to the input rather than dragged. Only the width
  is still anybody's.
- 39.6: The mark goes and the corner stays. That is the bargain the detail
  windows have kept since they were written — four working grips and no
  brackets, because a dozen windows over somebody's picture lighting up as the
  pointer crosses them is furniture — and it is the reason this is a change to
  the stylesheet and not to what a drag does.
- 39.6: The cursor stopped lying with it: `nwse` is two directions and only one
  of them moves, so a pinned corner says `ew`. It also found a stale comment
  three hundred lines further down still claiming the pinned grip moved the top
  edge as well, which has not been true since 38.5.
- 39.6: The other three corners needed nothing: they are `display: none` unless
  the window is floating, which is the same sentence said one step earlier.
- 39.7: `http://` and `https://` and nothing else. The log is whatever somebody
  in the room typed, so a pattern that took any scheme would take
  `javascript:`, which is not a link but code running in the reader's page —
  and one loose enough to catch a bare `www.` turns somebody's sentence into a
  link they did not write.
- 39.7: The address is built from the characters on the screen, which is the
  property worth having: they cannot disagree, so a line can never show one
  place and lead to another. Nothing takes an address from anywhere else.
- 39.7: Trailing punctuation is the sentence's. A closing bracket is the
  exception and is counted rather than trimmed — dropped only when nothing
  inside the address opened it — because
  `https://en.wikipedia.org/wiki/Foo_(bar)` ends in one that belongs to it.
- 39.7: Put into `withLinks`, which both paths through the painter call: the
  plain-line fast path and the run inside a coloured line. One of them alone
  would have meant links everywhere except in the output of a world that uses
  colour, which is most of them. A link split down the middle by a colour code
  is not found, and that is the price of painting a run at a time.
- 39.7: Nodes, never `innerHTML`, like everything else that draws a line of the
  log — the rule is that there is nothing to sanitise rather than that the
  sanitiser is a good one.
- 39.7: It keeps the colour the world gave the line and underlines instead of
  recolouring. A link that repainted itself would be the page overruling the
  world about how the world's own text looks.
- 39.7: Checked against the awkward cases by porting the function line for line
  and running both over the same list: a trailing full stop, Wikipedia's
  bracket, two addresses in one line, `javascript:`, `data:`, `ftp://`, a bare
  `http://`, and `www.` — and then against a real `say` through a websocket,
  where the closing quote of `You say, "…"` falls outside the link as it
  should.
- 37.1: Built, and the five open questions answered as small as they would go.
  Which dbref: whatever is free, found by the marker every seeded object
  already carries — it cannot be a fixed low number, since #0 #1 #2 are the
  master room, God and Limbo and #3 is a real object in every world that
  exists. Emptying it: not offered, because emptying means destroying and that
  raises chores of its own. Taking something back: `@chown`, which already
  exists; moving a thing has never been the same as owning it here. `WHO`
  lists the connected, and Trash never connects. `@destroy` on a thing raises
  nothing, because a destroyed thing has no belongings.
- 37.1: Trash can do nothing, and that is the absence of a rule rather than a
  rule: rights are the union of what somebody's profiles allow, so no profiles
  allow nothing. A script on an object it owns is judged the same way, since a
  non-player actor is judged by its owner's profiles. The registry gives a new
  character `player`, so this is cleared rather than left.
- 37.1: No password, and `password::check` refuses an empty stored hash
  outright rather than comparing against it — so there is no password that
  connects as Trash, including none.
- 37.1: Indestructible, by its marker rather than its number or its name. That
  is the whole point of it: an owner that could be destroyed would leave
  exactly the dangling owners this exists to prevent, one level up and all at
  once, since everything ever thrown away points at it.
- 37.1: `Inherit` withholds **every** type, which no chore had needed before.
  What is dangerous about a dead player's number is that something comes back
  wearing it and is treated as the owner of what they left — and `perm::can`
  compares the owner field to whoever is asking without caring what kind of
  thing either is, so a room taking the number back would inherit as surely as
  a person.
- 37.1: `ForgetUploads` is a second chore rather than a branch of the first,
  the way `ForgetVisits` and `Rehome` are two. `_PIC_BY` and `_SND_BY` are
  cleared rather than pointed at Trash: Trash did not upload it, and knowing
  who did is the only thing the field is for.
- 37.1: `Progress::Blocked` was added because a test caught the worst outcome
  available. A world made before Trash existed has the chore and nowhere to put
  what it names; the sweep ran, found nothing to do, and reported itself
  finished — which freed the dbref *and* left the objects pointing at it, worse
  than either alone. A chore now says whether it can be attempted before it is
  handed a slice, and the tick picks the first one that can, so a blocked chore
  does not hold up the queue behind it.
- 37.1: Trash is looked up once per slice rather than once per object. Finding
  it is a walk of the store, and a walk inside a walk is the shape this whole
  module exists to avoid.
- 37.1: A seeded object with no script has nothing to fingerprint, which the
  stamp invariant had not had to consider — every seeded object until now was a
  script. Trash is marked so a second one is never made, which is the other
  half of what the marker is for.
- 37.1: Driven on a real server: Ada made, given a room and a lamp, destroyed.
  The lamp is inside Trash and Trash's; the room is Trash's and still where it
  was; the doorway God dug stayed God's, because it was never hers. Her number
  came back free once the sweep finished, `@destroy` on Trash says it cannot
  be, `WHO` does not list it, and neither a blank password nor a guessed one
  connects.
- 40.1: `Scheduler::kill_for` was written to stop a destroyed object's scripts
  and was called from nowhere. A script went on running after its object was
  gone: as an owner that no longer exists, still able to speak into the room it
  was standing in, and a sleeping one would wake minutes later to do it. Swept
  on the tick rather than by whoever destroys something — the scheduler is the
  hub's and a command cannot reach it, which is the same reason everything else
  in that file works that way, and it covers every way an object can die
  including the ones nobody has written yet. The list is bounded by what is
  actually running, not by the size of the world.
- 40.1: `free` was only ever pushed to, by a destruction or by replaying one. A
  snapshot holds the objects that exist and says nothing about the ones that do
  not, so a world read off disk came back with an empty free list: every dbref
  destroyed before the last dump was unrecyclable for the rest of that world's
  life, and the store only ever grew. It is rebuilt where the owner index
  already was, and the two are now one `reindex` so that a derived thing added
  later is rebuilt everywhere a world can arrive.
- 40.1: Built downwards, so `allocate` pops the lowest free number first.
  Nothing depends on it — the order was whatever destruction happened to leave
  — but a world that fills its gaps from the bottom keeps its dbrefs small.
- 40.1: The test written for the second of those found a third, older one.
  `allocate` checks the withholding when it reuses a gap and did **not** when
  it grows the store, which is only reachable after a reload and is exactly
  when it matters: a world comes back sized to its highest *living* dbref, so a
  room destroyed just before the dump is not a hole in the store but past the
  end of it — and the next object created was handed that number with the
  chores about it still owed. Both paths ask now.
- 40.2: The blob store had one way to delete anything: a moderator rejecting a
  picture, where somebody has said out loud that the bytes should go. Everything
  else leaked. `@destroy` took the object and left the file, and so did dropping
  a second picture on something, which overwrites the attribute and abandons
  what it pointed at. A world used for a year was a directory of pictures of
  nothing.
- 40.2: A sweep rather than a chore, which is the opposite of every other
  tidying here, and for two reasons. A chore would have to carry the hashes
  rather than the dbref — by the time it ran the object would be gone and there
  would be nothing to read them off — so the queue, which is three words a line,
  would have to grow somewhere to keep sixty-four-character names. The better
  reason is that a chore only covers the paths somebody remembered to raise it
  from, and this has already leaked from three. Asking from the other end —
  which files does nothing name — is right about paths nobody has written yet.
- 40.2: Two guards, because deleting a file is the one thing here that cannot
  be undone. `attr::HOLDS_BLOB` is the one list of attributes that hold a hash,
  in the registry beside the specs it names, and a test walks the registry and
  fails on anything called `_*_FULL`, `_*_THUMB` or `_*_BLUR` that is not on
  it — the compiler cannot check this, since nothing about a spec says "this is
  a hash", and a list that forgot one is a sweep that deletes live pictures.
  `pictures::remove` reads the same list now instead of its own copy of three
  of the four.
- 40.2: The other guard is an age. An upload writes the bytes and then writes
  the attributes that name them, and a sweep landing between the two would
  delete a picture somebody was in the middle of sending. A day of grace closes
  that with no locking at all: a blob old enough to be considered is one whose
  upload finished long ago.
- 40.2: Daily, beside the snapshot, because it is a walk of the store *and* a
  listing of the blob directory — far too much for a hundred-millisecond tick
  and nothing at all once a day. After the dump rather than before, so the
  snapshot on disk names every file the store still holds.
- 40.2: What it does not protect is winding the world back past a sweep: a
  rewind that restores an object whose picture has gone finds the hash written
  down and the bytes missing. That has been true of the moderator's delete
  since it was written. It is the price of ever deleting anything in a
  content-addressed store, and the alternative is keeping every byte ever
  uploaded for ever.
- 40.3: A sound gets its own program rather than the same one told what it was
  handed. `--image` means nothing to something reading audio, the models are
  different models, and an operator with a looker and no listener should be
  able to say so — which they do by leaving `sound_command` empty, which is
  what it ships as.
- 40.3: So which program runs became a property of the subject:
  `Subject::Sound` beside `Uploaded` and `Shipped`, and `Settings::program_for`
  picks. The alternative was a flag passed beside the file, which is the same
  thing said in a place where it can be forgotten. The timeout and the length
  cap stay shared: they are about how long anybody should wait and how much a
  window can hold, which do not change with what is being described.
- 40.3: A picture wins over a sound on the same object. A thing you can see is
  usually described by what it looks like.
- 40.3: The staged copy is named with a real extension either way, and that
  matters more for audio than it ever did for pictures: a decoder that cannot
  tell an mp3 from a flac by its name refuses rather than guessing, where an
  image library sniffs the bytes. `extension_for` learned the six audio types
  the uploader accepts.
- 40.3: `fill` replaces `{sound}` and `{image}` both, always, because a program
  is handed one file and the two names are two ways of saying "the one you were
  given". The startup check still asks for the right one, so a config that
  mentions neither is caught before anybody waits on it — proved by running the
  server with `{prompt}` and no `{sound}` and watching it refuse to start.
- 40.3: Driven end to end with a stand-in listener, since no audio model is
  installed here: a WAV uploaded, `@caption` run, the listener program called
  with the staged `.wav` path and the sound prompt, the answer arriving as a
  draft and being accepted into DESC. The vision program was not the one that
  ran, which is the thing that had to be true.
- 40.3: It says "Listening to tone" rather than "Looking at" it. A small
  wrongness, and here a fair question to raise: two different programs do these
  two jobs, so somebody reading "looking at" a recording would be right to
  wonder whether the right one was running.
- 40.3: A picture's alt text is now the name *and* the description, where the
  picture is the point of the window. The name alone says whose picture it is
  and nothing about what is in it, which is the whole of what somebody who
  cannot see it wants to know — and on an object described from its own picture
  the description is a description *of* it. Icons keep the name alone: reading a
  paragraph for each one as somebody tabs along a row would be worse than saying
  what it is.
- 40.5: Four checkmarks became three. "Objects" and "All" were two controls for
  one scope: without "All", ticking "Objects" searched `owned_by(you)` and
  nothing else — so the label said Objects and meant yours, and the tick that
  widened it to everybody's sat next to it saying All. One control called "My
  Objects" says what it does. "People" became "Players", and "Connected only"
  lost a word it did not need.
- 40.5: The whole-world search is no longer offered in the window. Said out
  loud because it is a capability an admin had: the permission behind it is
  still checked where a search is answered, so nothing was loosened — there is
  simply no longer a tick that asks for it.
- 40.5: `WHO` opens on Players and Connected; everything else opens on My
  Objects. It used to open on people *and* objects at once, which answered
  neither question: a list of every character in the world with your lamp
  somewhere in the middle of it.
- 40.5: The mark was two background gradients placed by percentage, and a
  background placed by percentage is placed by what room is left over — so the
  short arm started about a pixel outside the box and the first of it was cut
  off. Reported as the left of the X not showing, and rendering it side by side
  with the replacement showed it was worse than that: it was drawing an X
  rather than a tick, and the X was clipped on both left corners. It is one box
  with two of its four borders turned forty-five degrees now, positioned in
  pixels inside a box measured in pixels, so there is nothing left over for it
  to overhang.
- 40.5: There were two copies of that overhang — the profiles window had the
  other, cut off in exactly the same way. Both windows share one tick now
  rather than keeping two that have to agree.
- 40.6: Reported: Players and My Objects ticked together did not come down to
  the one player that is mine. They were not filters at all — `people` fetched
  the characters and `objects` fetched what you owned, and the two answers were
  added together. Ticking both asked for "every character, and also my things",
  which is not what two ticks look like they mean.
- 40.6: All three are filters now, **and**ed, each a question about a single
  object: is it a player, is it mine, is it connected. Ticking none asks for
  everything, which is the only question that is a walk — and so the only one
  that needs permission. `Ask` lost `all` for the same reason: "everything" is
  what no filter looks like, not a fourth thing to ask for.
- 40.6: The cost argument survives intact and got better. Each filter names an
  index that already holds the answer, so the candidates come off the smallest
  list any ticked filter can supply and the rest are applied as tests —
  `Players + Connected` walks the four people who are here rather than every
  character who ever existed. Where two filters could both supply the list, the
  shorter one wins, which depends on the world: a builder owns a hundred things
  and a server has ten thousand characters, or the other way about.
- 40.6: `Connected` is never idle now. Nothing but a character can be on a
  socket, so it narrows to people whether or not Players is ticked, and it is
  never a question about nothing. It also stopped being "connected or not a
  person" and became "connected", which is what it says: somebody asking what
  is connected did not ask for chairs.
- 40.6: The test fixture was making characters owned by God. Real ones own
  themselves — the login path does `set_owner(who, who)` as it makes one — and
  with God owning everybody, "Players and My Objects" would have quietly meant
  every player in the world. A fixture that cannot happen is a test that proves
  nothing.
- 40.6: Driven live through all six combinations: My Objects alone gives the
  seventeen things God owns, Players alone gives three, both together give God
  and nothing else, Players and Connected give the two who are here. Nothing
  ticked gives God the world and gives Ada her own two things with the tick
  turned back on to say so.
- 40.6: The input box lost its placeholder. It is the only box on the screen
  and the caret is already in it, so the grey text was telling somebody what
  they were already doing — and it sat under the cursor for exactly as long as
  they had not typed. The words are the box's label now, which is where a
  screen reader looks anyway.
- 40.7: Asked whether the code or the profile was wrong, by a wizard who could
  not untick their own name. The code. `may_see_everything` asked
  `perm::may_moderate`, which is `@approve` — the permission for looking at
  photographs waiting to be moderated — while the module's own header had said
  since it was written that the walk belongs to "whoever may control other
  people's things". The wizard profile says "May change anything that is not
  God's" and does not carry `@approve`, so the one role the sentence describes
  was the one it turned away.
- 40.7: `perm::looks_after_others` asks the profile system its own question
  instead: does this person's **write** reach go past their own things —
  `Scope::NotGods` or `Scope::Everything`. God, admin and wizard yes; builder,
  player and guest no.
- 40.7: Write and not read, which looks like the closer fit and is not: every
  built-in profile down to `player` has `read: Scope::Everything`, so gating on
  reading would hand the walk to everybody. What a caretaker has that an
  ordinary character does not is the reach to change something that is not
  theirs.
- 40.7: A test asserts the fixture has not drifted — that a wizard is *not* a
  moderator — so the case this was reported for cannot quietly stop being the
  case while the test goes on passing.
- 40.7: Checked on a real server with a real wizard: unticking all three gives
  eighteen rows including God, and `may_see_all` comes back true so the tick
  is theirs to move.
- 40.8: A drawn smiley in the corner of the command line, and a panel of glyphs
  above it. The button's glyph is a stroked SVG rather than an emoji, which is
  the house rule said three times already and the button most likely to break
  it — the obvious mark for "emoji" is an emoji, and a colour glyph reads as a
  sticker stuck to the corner of the box.
- 40.8: The panel wears `.menu` as well as `.picker` and lives in `openMenu`.
  Not tidiness: the page already knows three ways to shut a menu — the press
  outside it, the Escape beside that, and the `closeMenu()` in `detach` — and a
  picker that was its own kind of open thing would be a fourth case for each of
  them, including the one that stops a desktop swap leaving it over the new
  desktop. `makeWindow` was the alternative and is the wrong shape: a title
  bar, a close button and a remembered position for something that is open for
  four seconds. A window is furniture; this is a gesture.
- 40.8: `floatAt` came out of `showMenu` so both could use the placement, and
  gained `Math.max(6, …)` on the way. A menu opens at a pointer and is never
  off the top or the left; a panel placed from a button's corner *minus its own
  width* can be.
- 40.8: It is filled before it is placed, and that order is the whole of whether
  it fits on the screen — caught by looking at it. `floatAt` measures what it is
  given, and an empty panel measures two rows high, so placed first and filled
  after it was positioned as though empty and hung off the bottom edge.
- 40.8: Pressing a cell calls `preventDefault` on `pointerdown`, which is what
  keeps the cursor in the command line: on a phone the keyboard is not where
  the caret is, and this is that arrangement. Somebody who arrived by Tab gets
  the search box focused instead, because they have no other way in.
- 40.8: The insert dispatches an `input` event, and this is not ceremony.
  Setting a value fires nothing — the same thing `typeInto` has a comment about
  — so without it `growInput` never runs. Demonstrated: a box holding two
  newlines stayed two rows high when its value was set directly, and went to
  three the moment an emoji went in through the picker.
- 40.8: `#input` had no emoji font at all. An emoji put in it was a box in the
  one place somebody was looking while they picked it and a picture in the log
  a second later. The three families are a `--emoji-fonts` token now, asked for
  by the log, the box and the picker's cells — three copies of one list being
  three chances for the next place to get two of the three.
- 40.8: The tabs wear a glyph rather than a word. Ten names wrapped onto three
  rows and left the panel more strip than grid. The rule against emoji as
  furniture is about a *control* wearing one; these are a sample of what is
  behind the tab, in a panel that is nothing but colour glyphs, and a drawn
  outline among them would have been the thing that looked wrong.
- 40.8: It opens on the first tab with anything in it. Recently used is first
  and is empty until somebody has used something, and a picker whose first
  sight of itself is an empty grid is one nobody presses twice — which is what
  the first screenshot showed.
- 40.8: An alias beats a name that merely starts with the same letters. "lol"
  is one of the words written down for the crying-laughing face and also the
  first three letters of "lollipop"; ranked the other way round, the sweet came
  first.
- 40.8: The table is generated from the colour emoji font's own cmap and from
  `unicodedata`, both already on the machine. The font's coverage *is* the
  emoji list, so nothing is offered that would draw as a box. Filtered to
  Unicode category `So`, which is what takes out the ASCII digits and `#` and
  `*` — covered because they are the base of the keycap sequences — along with
  the zero-width joiner and ninety-odd invisible tag characters. A picker with
  an invisible cell in it is a picker with a hole.
- 40.8: 1,402 glyphs, 37 KB on disk and 15 KB over the wire, fetched once on
  first open. Not added to `PAGE_FILES`: that list drives `/version`, and
  `shell.js` acts on each part it names — a fifth would be a version reported
  to nobody. `no-cache` already means a swap re-fetches and gets a 304 when
  nothing changed.
- 40.8: Driven in headless Chrome rather than only asserted about: the panel
  opens above the button and inside the screen, "lol" finds the right faces in
  the right order, three picks land in order and leave the panel up, the
  recents survive in `localStorage` newest-first, Escape closes it and puts the
  caret back at the right offset, and the line sends as `You say, "look at this
  😂"`.
- 40.8: GIFs were asked for and are not here. Every service that searches them
  wants an API key and there is no keyless one worth building on — and showing
  a picture in the text window is a larger change than it sounds, the log being
  text and only text. It would want a new field on the wire, a new way to draw
  a line, and an answer for what telnet sees. The picker's tabs are a list, so
  it is an entry in that list whenever those get decided.
- 40.9: Reported: the picker had no close button, and a quarter of it was off
  the screen the first time it was opened. Both were real and the second was
  two bugs wearing one coat.
- 40.9: The cross goes beside the search box rather than in the tab strip,
  which is full: ten tabs and a cross would be eleven things in a row meant for
  ten. Escape, a press outside, and the button that opened it all shut the
  picker and always did — but none of the three can be seen, and a panel with
  no visible way out is one somebody has to guess at. Every other window on
  this desktop carries a cross.
- 40.9: Off the screen only on the *first* opening, which is the only time the
  table has to be fetched. `floatAt` measures what it is given, and until the
  table lands the panel is two rows high: placed at that size and then filled,
  it grew a couple of hundred pixels downward past the bottom edge. Measured
  cold and throttled: 302x146 at first, 302x325 after.
- 40.9: The quieter bug was in the fix for that. It built a *second* panel and
  swapped it in, which took `closeMenu()` on the way past — and `closeMenu`
  runs the callback that clears `caretAt` and clears itself. So the first emoji
  anybody picked after the very first opening went to the end of the line
  rather than to the cursor, and the button stayed lit after the panel had
  gone. Nobody would have connected either symptom to the fetch.
- 40.9: Redrawing the same panel in place cannot do any of that, so the swap is
  gone. The tab strip is built by `draw` rather than once at construction,
  which is what lets a panel opened without a table learn one later; and
  `placePicker` says the placement once, because it is now done twice — as it
  opens, and again when it has stopped being two rows high.
- 40.9: Proved cold and throttled rather than reasoned about: the panel moves
  from 520 to 341 as the table lands and is never off the screen, an emoji
  picked straight after a first opening lands at the caret — "say hello" with
  the cursor at nine gives "say hello☹ there" — and the cross shuts the panel
  and gives the cursor back.
- 40.10: Reported: the picker opens lined up with the input box and then walks
  off the screen when a bigger tab is pressed. The same bug class as 40.9 and
  the general case of it — tabs do not hold the same number of things, so the
  panel is a different height on each, and it hangs *above* its button, which
  means growing is growing downward past the bottom edge. `draw` now puts it
  back after every change of size, guarded on being the open one because the
  first drawing happens before it is on the page at all.
- 40.10: Measured: Recently used with one glyph is 123 tall and Smileys is 325,
  and the bottom edge stays at 666 for both — level with the input box, which
  is what was asked for.
- 40.10: Reported: the Flags tab was letters and worthless. It was, and the
  reason is that a flag is not a character. It is two regional indicators — the
  letters of the country's code — drawn as one picture by a font that knows the
  pair, so walking the character map finds the twenty-six letters and none of
  the flags.
- 40.10: Which pairs the font can draw is in its own GSUB ligature table, so
  the generator reads that: 259 flags, verified against the thing that has to
  draw them rather than assumed from a country list. That is the same authority
  the rest of the table uses, asked a second way. Names come from the ISO 3166
  list in `/usr/share/iso-codes`, with nine hand-written for the flags that are
  not countries — the European Union, the United Nations, Kosovo and the like.
  262 in the tab once the three standalone flag characters are counted.
- 40.10: The twenty-six lone regional indicators are dropped. A tile reading
  "G" is worthless by itself and was most of what the tab held.
- 40.10: An exact name now outranks a prefix, which searching for a country
  made obvious: "japan" is what the flag is called and also the first five
  letters of "japanese ogre", "japanese goblin" and four more, so the country
  came back behind a row of ogres. Four piles now — exact name, alias, prefix,
  contains — and each boundary is there because something came out wrong.
- 40.11: Asked whether the calculator's script could be improved so that it did
  not hide the window and show it again to change one character. It could not,
  and it did not need to: the script was not the problem. A script that wants
  to change one thing about its panel has to describe the whole panel again and
  show it, because that is the only way GOMTalk has of saying anything about a
  window — and `makeWindow` was rebuilding the frame for that, removing the
  element and making another, which replays `window-in`, the fade and scale
  every window opens with.
- 40.11: So a panel shown again keeps its frame and only the inside is
  replaced. No animation, no new z-index, nothing to place again, and whatever
  the window was — minimised, filled, dragged into a corner — it still is.
- 40.11: Not raised on a redraw, which is a behaviour change worth naming.
  Rebuilding took a fresh z-index every time, so a board climbed over
  everything else on the desktop a move at a time. A redraw is not an opening.
- 40.11: Measured both ways in a browser rather than argued about. Before: the
  panel element was replaced on every key and its z-index went 22, 24, 26, 28.
  After: the same element throughout, z-index 22, same position, with the
  display going 0, 1, 12, "12 +", "12 + 3", 15.
- 40.11: It is `openPanel` that asks for this, so every script gets it —
  Connect Four's board redraws down the same path, and so does the Approval
  Gallery and anything anybody writes.
- 40.12: Reported: challenged to Connect Four, told to type `accept`, and
  nothing happened — with the guess that the scan for something to answer a
  word did not reach the master room. The guess was right and there was a
  second half to it.
- 40.12: The scan looked in two places: the direct contents of the room, and
  what the person was carrying. So an object in the master room was never asked
  — and the master room is what "global" means here, since `@global` is
  implemented by moving a thing there and the page draws its contents on
  everybody's shortcut bar from every room. A thing on your screen wherever you
  stand was not answering you anywhere.
- 40.12: And it was one level deep, which is the half that was not guessed. A
  game standing in the open was heard; the same game put away in a folder was
  not. Putting things away is what people do with them — the calculator was
  seeded beside the game precisely so both end up wherever somebody keeps such
  things — so this is the ordinary case rather than the odd one.
- 40.12: `within_earshot` gathers the three roots and descends three steps,
  capped at 256 objects. Bounded because this runs on every word nothing built
  in answers to — every typo — and it must stay a lookup rather than becoming a
  walk of the store. `script::fire` costs a map lookup for an object with no
  script, which is what makes a set this size affordable.
- 40.12: Both new tests were run against the old scan to be sure they catch it,
  and both fail there with the reported words: `I do not understand "accept".`
- 40.12: Then driven for real. God made an Apps folder, put it on the bar with
  `@global`, dragged Connect Four inside it — two levels deep, in the master
  room — and two players standing in another room challenged, accepted and
  played. `STATE` came back `playing` with one disc in column four.
- 40.12: Worth knowing for later: there is no command that puts a thing inside
  another thing. `put` is an alias for `drop`, and `@teleport` takes a room, so
  nesting is done by dragging on the desktop. That is why the live test had to
  send `put_in` over the socket.
- 40.13: Reported against the window that asks who to play Connect Four with:
  the picture was far too big and there was no room for the name beside it.
  Measured before the change: a 161-pixel portrait in a 262-pixel panel, with
  58 pixels left for "Bartholomew", which wrapped it onto two lines.
- 40.13: `.panel-art` is `width: 100%` because in the thumbnail grid the cell
  *is* the picture and the name sits underneath it. The chooser is a list, not
  a grid — `add who` with no `arrange` — and in a row that made the picture as
  wide as the whole panel.
- 40.13: Sixty-four square now, which is what `.icon-art` is: the same person
  in the same world should not be one size on the desktop and another in a
  list. A test compares the two rules rather than writing 64 down twice, so
  changing the desktop icon moves this with it.
- 40.13: The name takes what is left, which needs `min-width: 0` as well as
  `flex: 1 1 auto` — without it a flex item will not shrink below its content,
  so a long name pushes the row wider than the panel rather than wrapping
  inside it.
- 40.13: Scoped to `.panel-list`, and a test says so. Shrinking the thumbnails
  to sixty-four would be the same bug from the other side: a gallery is meant
  to be pictures.
- 40.13: Only a player with an *uploaded* picture has art at all — `item_from`
  sets an image only when `_PIC_STATE` is set — which is why this needed two
  connected characters and a real upload to see rather than a fresh world.
- 40.14: Asked for: accept a Connect Four challenge by typing and you should get
  the text board only; accept it with the button and you should get the windows
  only; and somebody playing in words stays in words.
- 40.14: So the game remembers how each of the two answered. `HOWO` and `HOWX`
  are written at the moment somebody acts — `"window"` in `panel_action`,
  `"text"` in `command_challenge` and `command_accept` — and `begin` copies them
  into `MODEO` and `MODEX`, which are what `draw` reads. Written at the act
  rather than read back in `begin` because `send` queues: a handler cannot ask
  another one anything.
- 40.14: Per player, not per game. A terminal challenging a browser is the case
  that proves it, and it is the case the new test plays.
- 40.14: One rule rather than three states: a window when the mode says
  `"window"`, words otherwise. An unset mode is therefore words, which is what a
  game already in progress in an existing world falls back to — playable rather
  than blank.
- 40.14: The board in words is now `tell`ed to each person rather than `emit`ted,
  which was the only way to leave one of two people in the same room out of it.
  It fixes a second thing on the way: `emit` speaks into the room the *object*
  is in, so a game put away in a folder had been announcing the board to the
  folder. Same class of bug as 40.12, found by looking at `emit` rather than
  reported.
- 40.14: Watchers still get the board. Being told it is the only way to follow a
  game you are not in from a prompt, and `the_room_is_told_what_is_happening`
  now says so with a third person in the room rather than with a player.
- 40.14: Bounded at a dozen, because an object is stopped after `MAX_LINES`
  (500) and a board is eleven lines: telling forty-five people would stop the
  game mid-move. `emit` counted one line however many heard it, so the bound is
  new and the comment in the script says why it exists.
- 40.14: The challenge itself still goes out both ways at once, and that is not
  an oversight — which way somebody wants to be shown the game is only knowable
  from the way they answer it. There is a test whose whole job is to stop
  somebody "fixing" that later.
- 40.14: `Watch` in the test module gained `heard`, text kept per session. The
  old single pile cannot tell one player's log from the other's, and telling
  them apart is the entire question here.
- 40.15: Reported: `drop shadow` would not drop a thing called `theshadow`, and
  the matching order wanted was exact, then `shadow*`, then `*shadow*`, taking
  the first degree that names one thing.
- 40.15: There were two degrees, not three: the whole name, then the start of
  any word in it. A name run together has one word, and that word starts with
  `the` — so no part of the thing's own name would reach it. `look`, `take`,
  `examine`, `drop`, `give` and the `@` commands that reach anything you own
  were all affected; the report happened to be about `drop`.
- 40.15: One scale now, `Closeness` on the object, with `how_close` returning
  the nearest degree a typed name reaches. `matches_name` is `== Exact` and the
  old `matches_name_partially` is gone — every caller went through the new
  `look::nearest` or through `candidates`, so keeping a second spelling of the
  middle degree would have been a way for the three lookups to drift apart
  again. They had already drifted: `drop` had a matcher of its own.
- 40.15: The degrees are disjoint: a name is placed at the nearest degree it
  reaches and at no other. That is what makes "the first degree that names one
  thing" safe — a looser degree can never contain the nearer degree's members,
  so it can never break a tie that a nearer one had. Without it, two things
  called `shadow` in your hands would lose to a `shadowbox` in the room.
- 40.15: Nearness of name still outranks nearness of place, which is the older
  decision and is left alone: a thing actually called `lamp` on the floor beats
  a `Brass Lamp` in your hands.
- 40.15: A panic fixed on the way. The prefix test was
  `word.len() >= want.len() && word[..want.len()]`, which checks the byte
  length and then slices by bytes — so a name beginning with an accented letter
  and a one-letter guess sliced through the middle of a character and brought
  the command down. Folding both sides once with `to_lowercase` is correct for
  every character and reaches accented names case-insensitively, which
  comparing ASCII never did.
- 40.15: One existing test said the middle of a word reaches nothing at all.
  That was the old rule stated deliberately, so it was rewritten to state the
  new one rather than deleted: the middle counts now, and the test is that it
  still counts *last*.
- 40.15: `drop sigil` with two `sigil`s in hand still drops one of them rather
  than refusing. Dropping takes the first of the group, as it always has;
  `candidates` is what reports a tie, and it is what the commands that cannot
  be undone ask.
- 40.16: Reported: a newly made media object showed another object's picture
  rather than blank or the still for the YouTube address it had been given.
- 40.16: It was `screenHasSomething`, which asked whether the engine *existed*
  rather than what it was holding. The screen is one box outside the desktop
  positioned over a hole in whichever media window is current — an iframe
  cannot be re-parented without reloading — and `stopTube` only pauses their
  player, which keeps the frame of the last video. So a second jukebox opened
  while the first was playing had the first one's video moved over it, and its
  own poster suppressed, because a poster is only drawn where the screen has
  nothing to put there.
- 40.16: Asked properly now: `getVideoData().video_id` for YouTube, `vimeoFor`
  for Vimeo, and our own element's `src` against the track's. All three had the
  same shape of bug; only YouTube's was reported.
- 40.16: Which video their player holds changes at `onStateChange`, so that is
  where the screen is placed again — without it, tightening the question left
  the picture parked in the corner while something played.
- 40.16: Reproduced in a real browser before the change and after it, two media
  objects and two videos. Before: opening the second parked nothing, moved the
  screen to 165,131 over the second window, and left both posters hidden.
  After: the screen parks (opacity 0), the second window shows its own
  `aqz-KE-bpKQ` still, and the first window's hole hides.
- 40.16: And the second half of the ask: a media object wears its video's still
  as its icon, after `ICON` and `PICTURE`, so the icon and the window agree.
  `icon_for` takes the world now, because a playlist is not on the object alone.
- 40.16: The cost is stated in the README rather than buried: the still comes
  from Google, and an icon tells them which videos are in a room anybody is
  standing in, where the poster only told them what somebody had opened. An
  `ICON` of your own wins, which is the way out.
- 40.16: The approval queue is excluded. It is a media object whose playlist is
  everything waiting to be judged, so it would wear whichever video was at the
  front of a queue, and change under somebody as they worked through it.
- 40.17: Asked for: highlight the winning move in the text output. The window
  rings the four; the words said nothing, so a game finished at a prompt ended
  with a board somebody had to count across to read.
- 40.17: `%xi` and `%xn` around each of the four, which `colour::to_ansi` turns
  into inverse video at the last moment before a line goes out. No language
  change was needed and none was made — the `%x` scheme has been there all
  along and a script can write it like any other text, which is worth knowing
  because the lexer has no escape for ESC and a script otherwise cannot make
  one.
- 40.17: Inverse rather than a colour, because the pieces are already red and
  blue in the window and a third colour in the words would be saying something
  the board does not mean. And zero-width rather than brackets or stars: the
  board lines up under its column numbers, and a mark that took a column would
  push it out of true. The test takes the escapes out again and checks the
  row still lines up, which is the part that would break silently.
- 40.17: Nothing is marked while a game is going on, because `WIN` is empty
  until there is a winning four. Tested, since a board speckled with inverse
  video would be claiming something that is not true yet.
- 40.17: Seen at a prompt and in a browser. Telnet shows `ESC[7mO ESC[0m` around
  each of the four; the page draws four spans with a background, which is the
  ANSI renderer doing what it already did for anything else a world says.
- 40.18: Reported: when the desktop is updated, the size of the text window is
  not retained. Two faults behind it, both real, and the reported one is the
  second of them.
- 40.18: A pinned window nobody has resized is as tall as the room left under
  the map, so drawing it needs the map's height. A swap empties the map and
  then replays what the page was last told in the order `CARRIED` is written
  — the saved layout *before* the map. Measured against an empty corner the
  window came out the height of the map too tall (448 to 606 on an 800-pixel
  screen), and nothing measured it again. On a first load the server sends the
  map before the layout, so that ordering had never shown.
- 40.18: Fixed where the map is drawn rather than by reordering `CARRIED`: the
  moment the map's own height changes is the moment the answer can have
  changed, whatever put it there. Guarded on the height actually moving,
  because `drawMap` runs on every step anybody takes.
- 40.18: The second fault, found while reproducing the first: the one grip a
  pinned window has wrote `geometry.height` and the pinned branch of
  `applyGeometry` threw it away and filled the space again. So dragging the
  corner of a pinned window — which is the arrangement it starts in — moved
  its left edge and did nothing at all to its top. The width two lines above
  had been doing this correctly all along, which is what marks it as an
  oversight rather than a decision.
- 40.18: Height stays one number across both arrangements, where width is two.
  Width had to split because the pinned default is nine tenths of the screen
  and the floating default is 420; the two heights are close enough that one
  number carried between them is a size somebody would recognise.
- 40.18: Measured in a browser, before and after, and both faults separately.
  Before: with nothing resized, a desktop update took the window from 448 to
  606; with a height dragged to 606, the drag did nothing until the update,
  when it jumped. After: the drag takes effect at once, and the update changes
  nothing in either case.
- 40.18: And five comments carrying a literal `\u2014` instead of an em-dash were
  fixed — four of them written earlier today by an edit script that did not
  resolve its own escapes, and one older one beside them.
- 40.19: Reported: the pinning of the text window is not right — connected to
  find it pinned and lying over half the map. Asked for instead: room for the
  column of icons on the left, a stop seven or so pixels under the map on top,
  and a pinned size that is the same for everybody unless they unpin.
- 40.19: The height was the fault reported. 40.18 had the pinned branch take a
  height somebody had dragged, and a height dragged on one screen is the wrong
  height on another — and the layout rides on the character between machines,
  which is the whole point of it being there. Taken back: pinned, nothing saved
  is read. The height is measured from the map down to the input every time;
  `height` and `width` are the floating window's and wait for the unpin, which
  is when they come back.
- 40.19: The width was wrong on its own. `calc(100% - 10px)` on a `position:
  fixed` box is the screen, not the grid column its comment said it was, so
  the window ran under the icons. The stylesheet now holds it by both edges:
  `left` is the desktop's padding, the icon column and the gap after it, and
  `right` is the gap. The column's width is `--icons-width`, said once and
  read by the grid and the pinned rule both. `PINNED_WIDTH` and the saved
  `pinnedWidth` are gone; a layout still carrying one is read past.
- 40.19: The seven. `BELOW_MAP` was seventeen, "set after looking at it", and
  the gap it produced measured seven — because `pinnedHeight` worked down from
  the bottom of the screen and forgot the `--gap` the input hangs above it, so
  the window was ten too tall and the seventeen was making up for it. It is
  measured to the input's own top now, and the constant is the seven that was
  asked for and means what it says. The 85% ceiling went with it: on a tall
  screen it moved the top away from the map, which is the one edge this
  exists to place.
- 40.19: The grip is hidden while pinned, and refused if anything reaches it —
  pointer, keyboard, and the three corners. It used to stay, unmarked, and
  move the left edge.
- 40.19: Measured in a headless browser at 1280x800, 900x600 and 1600x1000:
  icons to window 10, map to window 7, window to edge 10, input to bottom 10,
  every time — with a fresh layout, with a saved one claiming 700 tall and
  1200 wide, and after unpinning, dragging the corner up 350 and across 200,
  pinning again and reloading so the character's copy is what draws it.
  Unpinned again, the dragged size comes back.
- 40.19: The 40.18 tests that pinned the dragged-height behaviour were turned
  round rather than deleted, and say why.
- 41.1: Asked for: drop files on a person to send them, with accept or download
  offered, a view for pictures and media, and a virus check before anybody can
  accept. Decided with the owner before starting: ClamAV through `clamdscan`,
  title-bar faces as the only target, recipient online and in the room, off
  and refusing when no checker is configured, 64 MB like a video.
- 41.1: Built as `src/scan.rs` in the captioner's shape (bounded queue, one
  runner, answers drained on the tick) and `src/net/transfer.rs` for the rest.
  Clean needs exit 0 *and* no `FOUND` line; every other outcome refuses. The
  recipient is told nothing until the file passes, and nothing at all if it
  does not.
- 41.1: Kept out of the world's blob store on purpose: the orphan sweep would
  delete transfers, content-naming would let a declined offer delete somebody's
  identical picture, and `put_blob` journals bytes nobody has checked. Its own
  `Blobs` under `data/transfers/`, one JSON record per transfer, reloaded on
  startup; a record still being checked is queued again, and stray files with
  no record are removed.
- 41.1: Deviations from the plan. `Reply::File` carries the name rather than a
  new `Download` reply beside `Bytes`, and view and download share it. `sound`
  was not split into a shared `ranged_bytes`: a transfer is immutable, so it
  needs none of the `If-Range` handling, and `transfer_response` is short
  enough to stand alone. The recipient need only be connected, not on a
  browser — a terminal is told in words. `purge_on_download` was left out as
  nothing asked for it.
- 41.1: Found by the first integration test: `Call::TransferGet` had a field
  called `id`, and a call is flattened into `ToWorld::Ask`, which has its own.
  The frame could not be read and the world said only that the gate had sent
  something it did not understand. Renamed `transfer`, and a round-trip test
  says why.
- 41.1: `MAX_FRAME` went from 64 to 80 MB. It counted the header too, so a
  video at exactly its 64 MB limit could never have crossed either.
- 41.1: `protocol::VERSION` is 3. This build needs a full restart, not
  `@reload`, and the README says so. ClamAV is not installed on the machine this
  was built on; the integration tests use a stand-in script that behaves like
  `clamdscan` on a marker string.
- 41.2: ClamAV installed by the owner. `clamd.conf` raised to `MaxFileSize 64M`,
  `MaxScanSize 256M`, `StreamMaxLength 64M`, with `AlertExceedsMax true` added;
  `gom.toml`'s `[transfer]` switched on with `/usr/bin/clamdscan`. The daemon
  had not started after install because its start condition wanted the
  signatures, which freshclam had not finished fetching; a restart was all it
  needed. Checked directly: a clean file exits 0, EICAR exits 1 as
  `Eicar-Test-Signature`, and a 70 MB file is `Heuristics.Limits.Exceeded.
  MaxFileSize FOUND` rather than OK. Then the two-browser pass again against
  the real daemon: all as in 41.1, EICAR refused by name, nothing reached the
  recipient, and only the accepted transfer was left on disk.
- 41.3: Asked for: no files to somebody connected by telnet, unless they can be
  given a URL to click. Neither half existed. The world did not know which
  sessions were browsers (it forgot the moment a connection opened) — now a
  set beside `live`, filled in `browser_opened` and a browser `rejoined`,
  emptied in `detach`. And the server did not know its own address, which it
  cannot work out behind a router or a proxy — now `web.public_url`, empty by
  default.
- 41.3: With no page open and no `public_url`, a send is refused before any
  bytes are kept, and the sender is told why. With one, the recipient is sent
  a line carrying `<public_url>/transfer/<id>/file?key=<key>`. The key is 128
  random bits kept on the record, separate from the id, compared without an
  early exit, and good only for the file (not the view). Following it with no
  cookie at all is accepting: the sender is told, and it keeps working until
  the offer expires. Logging in again on a terminal says the link again.
  Somebody with a page open as well is offered it on the page, not by link.
- 41.3: `Call::TransferGet.viewer` became an `Option` and grew a `key`, so
  `protocol::VERSION` is 4 and this needs a full restart again, not `@reload`.
- 42.1: Asked for: right-click something you said, Edit, change it in a
  window, for ten minutes, marked "(edited)" afterwards; a terminal is given
  it again. Decided with the owner before starting: say, pose, semipose,
  whisper and page, and nothing else; a page rewrites the line where it is and
  a terminal gets a second line; and only the connections that heard the
  original are told, not whoever is in the room by then.
- 42.1: No line carried anything but its words, so a thing said now does. The
  four commands word their lines through one `comm::render` and leave a
  `Spoken` on the `Ctx`, and the hub delivers it with `deliver_said` instead of
  `deliver_from`. The routing both use is `routes`, split out of `deliver_from`
  so they cannot come to disagree. A page is sent the same words as a `text`
  event with a `said` id, and the speaker's own pages the words as typed and
  the time left; a terminal is sent exactly the line it always was.
- 42.1: Kept in the hub by id with every session that heard it, for ten
  minutes and not saved. After a restart an edit is "too late", which is the
  answer it would have had shortly anyway. Somebody else's id gets the same
  answer as an old one, so ids cannot be probed. The ten minutes run from the
  first saying, not the last edit.
- 42.1: The audit log is not rewritten. The edit is a second entry, of the same
  kind and to the same person, ending in "(edited)". `say_heard` scripts are
  not run again: a correction is not something new said.
- 42.1: The keyboard route to the menu (ContextMenu, Shift+F10) was not given
  Edit. A line in the log cannot take the focus, so the key never lands on
  one.
- 42.1: No protocol change; `@reload` is enough. Checked in two headless
  browsers and a terminal: all four ways of talking offered Edit, the window
  opened holding the words as typed, and after Save both pages rewrote the
  line with a quieter "(edited)" and the terminal had the new one underneath.
  Somebody else's line, and one's own past its time, got the browser's menu.
- 43.1: Asked for: Doom in the server, at a reasonable frame rate, that
  everybody in the room can see. Decided with the owner: everybody in the room
  plays (Doom has four players; a fifth watches), it runs on the server and
  pictures are sent, a terminal is told in words, and the data is Freedoom.
- 43.1: The engine is doomgeneric, vendored unchanged into `doom/c` in its own
  commit, so every change for GOM is a diff of its own. It is GPL-2 and built
  into a separate program, `gom-doom`, in its own workspace package; `gom`
  links none of it. `cargo build --release` at the top builds both.
- 43.1: Not one process holding four players, as planned, but one process per
  player running the same game — what Doom's own network game did across four
  PCs. The status bar, messages, automap and face are all per-console state in
  the engine, and taking them apart per player would have been most of the
  work; this way each copy has its own and none needed touching. Whoever drives
  them collects each player's command for a tic and hands every copy the whole
  set. Doom's simulation costs nothing next to its drawing, so four copies are
  four times nothing.
- 43.1: Somebody arriving late gets a copy that replays every tic so far
  without drawing, then is put in the game on the same tic in every copy — as
  a respawn, which in a network game finds them a free start. Four hundred
  tics replay in about a hundredth of a second. Somebody leaving takes their
  marine with them.
- 43.1: The patches, each marked `[GOM]`: no menu (it could quit, pause or
  save for everybody); no tics on a clock of the engine's own; always a network
  game, with the player and the players from the command line; a respawn for
  somebody with no body yet; a desync said on stderr rather than fatal; the
  status bar, map and messages not ticked for a player not yet there (it
  crashed, with nobody to point at); and the finished picture and palette
  handed to `gom.c` rather than scaled into a true-colour buffer. No melt
  between levels: it runs on the clock.
- 43.1: Measured, one player, Freedoom MAP01: 2,210 tics a second with a
  frame drawn every tic, against the 35 wanted, and a frame deflates to about
  13 KB. Three players, one arriving at tic 400: three different views, the
  others' marines visible, no consistency failure.
- 43.2: `src/net/doom.rs`, in the gate. The world will say, for a room, who is
  in which of the four seats and who is watching whom (`ToGate::Doom`, the
  whole table every time, so a lost or repeated order changes nothing), and the
  gate makes its copies match: a new seat gets a copy that replays the game
  and then says so, an emptied one loses its copy, and an empty table ends the
  game. A new world ends every game, since it would never know to end them.
- 43.2: Pictures never go near the world. A copy's picture is deflated once,
  with the palette in front of it, and handed to every connection of everybody
  looking through that player's eyes. Each browser connection holds the newest
  picture and nothing else (`tokio::sync::watch`), beside its ordinary queue,
  so a page that cannot keep up sees fewer pictures rather than older ones and
  nothing piles up behind it. The palette goes with every picture because a
  palette sent on its own could be the one that is skipped.
- 43.2: Keys go the other way just as directly: binary WebSocket frames, which
  were ignored until now, go from the gate to the game of whoever is on that
  connection. Only `k` and `m` get through to C. A command a copy builds loses
  its special buttons on the way through, so nobody can pause or save the game
  for the other three.
- 43.2: `[doom]` in `gom.toml`: `wad` (Freedoom Phase 2 by default, under
  `data/doom`), `program` (beside the server by default), `fps`, `skill`.
  `protocol::VERSION` is 5: a full restart, not `@reload`.
- 43.2: Tested against the real program when the data is present: two people
  each see only their own view at 35 pictures a second, somebody watching sees
  what they watch, a third arrives two seconds in and is playing a moment
  later, the copies never disagree, and an empty table stops the pictures.
- 43.3: A Doom beside the Media Player in Limbo, and anything else whose
  `VIEW` is `doom` (a new value on the list). Double-clicking one opens its
  window; the window asks the world to start (co-operative or deathmatch),
  join, leave, watch a seat or close (`ClientMessage::Doom`). Four seats; the
  fifth person is told they can watch.
- 43.3: `src/net/doom_table.rs` keeps only what people chose — who took which
  seat, whose eyes each watcher picked, who shut the window — and works out
  the rest after every command, from `push_views`, out of who is actually
  standing in the room. So walking out, a teleport, a disconnection or a
  `@boot` all take somebody out of the game without any of them knowing there
  is one. The gate is told only when the table changes.
- 43.3: Everybody in the room with a page open is a watcher unless they shut
  the window, which is what "everybody in the room can see it" comes to. A
  terminal is not sent pictures on anybody's account, and everybody, page or
  terminal, is told in words when a game starts, when somebody joins or
  leaves, and when it is over.
- 43.3: Starting with no game data says where to get it rather than failing
  out of sight. `fetch-art --doom` fetches Freedoom 0.13.0, takes the one file
  it needs out of the zip, checks its SHA-256 and puts it where `[doom] wad`
  looks. Not committed: 28 MB, for a feature a server may never use.
- 43.4: The Doom window. With no game it offers co-op or deathmatch. With one
  it shows the four seats in Doom's colours (click a seat to watch it), Join or
  Leave, and the picture: a 320×200 canvas at 4:3 and pixelated, since that is
  the shape Doom was drawn for. A game starting opens the window for everybody
  in the room with a page; shutting it stops the pictures and, for a player,
  gives up the seat.
- 43.4: Pictures are unpacked with `DecompressionStream("deflate-raw")`, one at
  a time, with only the newest waiting. Keys go by `code`, so WASD is WASD on
  any layout. Held keys are let go when the window loses focus, or a marine
  walks on into the lava. Clicking the picture catches the mouse for turning.
- 43.4: Found in a browser and nowhere else: the desktop handed `picture` to
  the shell, but the module the shell imports did not pass it on. Every
  picture arrived and none was drawn. There is a test for it now. The name
  scanner in the page tests also learned that `0xff` is a number and not a
  zero followed by a name.
- 43.4: Two headless browsers and a terminal, same room. Ada double-clicked
  Doom and started co-op, God's window opened by itself watching her, and God
  joined. Both received 35 pictures a second at about 0.9–1.0 MB/s each, and
  each saw their own view: Ada walked and turned and took damage, God fired.
  The terminal was told when the game started, when God joined, and when God
  shut the window and so left.
- 43.4: The pictures are larger than 43.1 measured (about 25 KB, not 13),
  because a room with things in it deflates worse than a wall. Recorded, with
  `doom.fps`, in the README. Sound is not done.
- 43.4: Reported on the first real server: "the wad file is not found". A copy
  runs in `data/doom`, so it can keep its saved-games folder there, and it was
  handed `doom.wad` as written. `data/doom/freedoom2.wad`, read from inside
  `data/doom`, is not there. Every test had used absolute paths. The program,
  the data and the run directory are made absolute before anything moves.
- 43.4: The same report left a copy running for good. On a fatal error the
  engine opens a zenity dialog on the machine's screen and waits for OK. Copies
  are now started with `-nogui`, so an error goes to the copy's log and the
  copy exits, and the game loses that player instead of waiting forever.
  Checked with the server's own relative config: 35 pictures a second.
- 43.5: Asked for: sound. Effects only; music is Doom's MUS note data, would
  need a synthesiser in the page, and is left for later.
- 43.5: No audio crosses the network. Each copy's engine keeps doing the work
  it always did, choosing a channel and working out volume and separation from
  its own player's position. `gom.c` gives it a sound module that turns each
  start, change and stop into a few bytes instead of playing anything. They go
  out just before the next picture, and the gate sends them to that player's
  viewers as a `doom_sound` message on the ordinary queue, not beside the
  pictures: a skipped picture is harmless, but a skipped gunshot is a sound
  nobody heard. The module reports a channel as playing for the length of its
  sample, read from the sample's own header, so the engine frees channels and
  moves sounds with their sources as it always did.
- 43.5: The page fetches each sample once, `/doom/sfx/<name>`. The gate reads
  just that lump out of the WAD (its directory and the lump, not 28 MB) and
  turns Doom's own format into a WAV with the sixteen bytes of padding at
  either end left off. Logged in only: the data is whatever the operator put
  there. Played with Web Audio, sixteen channels, a gain and a stereo panner
  each. Any press in the window wakes the audio, since a browser will not let a
  page make a sound before one. Sound on / Sound off is remembered per browser.
- 43.5: Found reading the code, before it could happen: `S_StartSound` works
  out volume from this copy's own player's body, and a copy catching up for
  somebody not yet in the game has no body. It had not crashed only because
  nothing near a replayed start had made a sound. Now it hears nothing until
  its player arrives.
- 43.5: Checked in two browsers: Ada fired four shots, and both Ada and God
  (watching her) played four pistol samples of half a second each. With the
  sound turned off, Ada played none. Without a cookie a sample is refused.
- 44.1: Asked for: animated GIFs. Decided with the owner: they move in the
  picture window and on the icon, not as a background. Limits are 8 MB, 480
  pixels and 300 frames.
- 44.1: Every upload used to keep only its first frame. `media::derive` now
  sends a GIF with more than one frame, for anything but a background, to
  `derive_animation`. The file is refused before any decoding if it has too
  many bytes, too many frames, a canvas over the pixel limit, or too much of
  both together. The frame count and size are read by walking the GIF's own
  blocks, because the decoder's count costs decoding every frame. Then each
  frame is decoded, shrunk and written into a new GIF, one at a time, so 300
  frames take the memory of one. The blur and a still poster, used by the
  describer, come from the first frame. `_PIC_TYPE` gains `image/gif`, and
  `_PIC_POSTER` is a blob the orphan sweep and removal both know about.
- 44.1: `image`'s own GIF encoder writes every frame whole, on top of the
  last. That made a 3.1 MB upload into 8.5 MB, and it would have smeared
  anything see-through, because a transparent pixel showed the frame before.
  The `gif` crate is now used directly: each opaque frame is cropped to what
  changed, with unchanged pixels inside the box made transparent. A frame
  that is itself see-through is written whole and cleared once shown.
  "Unchanged" means within six levels of what is on screen, because frames
  with their own palettes give an unmoving background slightly different
  colours every time.
- 44.1: Measured, not guessed: shrinking a frame smoothly turns its 256
  colours into thousands, which then have to be quantised back down, slowly
  and lossily. On 300 frames of 500 pixels that took 8 s and made 8.5 MB;
  nearest neighbour took 3.4 s and made 3.7 MB. Animations are shrunk by
  nearest neighbour.
- 44.1: The first test fixture, 400 frames at 700 pixels, took more than ten
  minutes to make in a test build. The work limit became a field on `Limits`
  so a test can trip it with a tiny file.
- 44.1: The page never draws a GIF onto a canvas, which keeps one frame. It
  sends the file as it is, or refuses one over 8 MB with a reason. A GIF
  dropped as a background, which the browser has not shrunk, is allowed the
  animation's byte limit and kept as its first frame. The Picture Editor
  needed nothing: it sets zoom and focus and never redraws the pixels.
- 44.1: In a browser: God made a Spinner and dropped a 24-frame GIF on it.
  The picture and the thumbnail are both `image/gif` with 24 frames, the full
  one 11 KB against 13 KB uploaded, and the icon on the desktop was different
  in two screenshots taken a third of a second apart.
- 45.1: Asked for: mail. Decided with the owner: a subject, a body and
  attachments; attachments deleted after two weeks with the letter kept and a
  note added to it; sent to people or to everybody holding a profile; usable
  from a terminal; kept until deleted, with a cap.
- 45.1: Not in attributes. The journal keeps the whole value before and after
  every write, so a mailbox in one would be copied into the log twice for every
  letter (the argument `history.rs` makes about transcripts). `src/mail.rs`
  keeps one JSON file per copy under `data/mail/letters`, in the transfer
  store's shape: written beside itself and renamed, read back on start, with
  half-written and unreadable files cleared away. Sending to three people
  writes four copies, one in each inbox and one in the sender's Sent. Each is
  its owner's to read, mark and delete. Attached files are kept once, by
  content, and go when no copy names them.
- 45.1: The cap (500) lets the oldest *read* letters go, never unread ones. A
  mailbox with nothing read in it grows rather than losing somebody's news
  before they have seen it.
- 45.1: `src/net/mailroom.rs`, the world's half. A To line is names, split on
  commas and spaces, each a character's in full, or `@profile` for everybody
  holding it. A profile needs the `@wall` permission, so nobody else can mail
  everybody. Everything wrong is said at once: guests (who have no mailbox,
  since their characters are emptied and handed on), each unknown name,
  a group not allowed. Twenty letters per sender per ten minutes.
- 45.1: Somebody here is told at once: a notice that goes away by itself on a
  page, a line on a terminal. HAVEN keeps the letter and the count and skips
  the interruption. Somebody who is not here is told how many are waiting
  when they log in, on a page or a terminal, but not when the world is merely
  replaced under them. The unread count is a badge on Messages, added to the
  shortcut bar where it is built, so the bar's own comparison sends it only
  when it changes.
- 45.1: `@mail`, `@mail <n>`, `@mail <names>=<subject>/<text>`, `@mail/sent`,
  `@mail/reply <n>=<text>` and `@mail/delete <n>`. The dispatcher has no
  switches, so each is a command of its own. They record what they want and
  the hub does it, since the letters are the hub's. Given to the builder and
  player profiles; existing worlds gain them from `upgrade_builtin` on the next
  start. Not the guest profile, and Messages is `VISIBLE_TO @mail`, so guests
  do not see it.
- 45.1: Messages is seeded into the master room, on everybody's bar, with
  `VIEW messages`. Its window comes in 45.2; a double-click already answers
  with the inbox as a `mail` event.
- 45.2: The Messages window: New message, Inbox and Sent, the list (unread in
  bold, a paperclip for attachments) beside the letter being read. Links in a
  letter are clickable, drawn by the text window's own `withLinks`. Reply and
  Reply all quote the letter, and Reply all leaves the reader out. Forward,
  Mark unread and Delete work too. Writing is a window of its own, which stays
  open until the server says the letter went, so a name it does not know is
  refused with what was written still there to fix. A letter arriving
  refreshes the window if it is open; the badge on the shortcut takes care of
  itself.
- 45.2: Right-clicking somebody's icon offers "Send a message".
- 45.2: Found at phone width: every window a page opens for the first time was
  put 120 pixels in, which is room for the icon column on a desktop and pushed
  the right half of the window off a phone. Now against the edge below 720
  pixels. Also seen there and not fixed: at 390 pixels the icon column covers
  most of the shortcut bar, so Messages cannot be double-clicked by hand. That
  is older than this and wants a layout change of its own.
- 45.2: Checked in two browsers. Ada wrote to God. God got the notice and the
  badge, read the letter with its link live, and the badge went. The reply
  came pre-filled and quoted, and Ada got her badge. "Nobody" was refused by
  name with the draft kept. On a phone the window opens from 8 to 367 pixels
  of 390.
- 45.3: A file goes up the moment it is chosen, to `POST /mail/attach`. It is
  kept aside under a token (`Staged`, in memory, not saved: a letter still
  being written does not outlive the world) and handed to the virus checker
  the transfers use. The checker's answers come back on one channel for both,
  told apart by an id of `mail:<token>`. The page hears each file's verdict and
  shows it on the file's chip.
- 45.3: Sending checks that every file is the sender's and not refused, and
  that there are few and small enough, before the rate limit is spent. If all
  have passed, the letter goes. If any is still being checked, the letter is
  held, with everything about it already settled, and goes when they have all
  passed. If one fails, the letter is not sent at all, and the sender is told
  in a window which file and what the checker said. Files put aside and never
  sent go after an hour.
- 45.3: `/mail/<letter>/file/<n>` is for the owner of that copy and nobody
  else, always as a download, with the headers a file sent between people has
  (`nosniff`, a sandbox, no caching). Ranges work, through the same errand the
  pictures and transfers use.
- 45.3: Two new calls from the gate to the world, `MailAttach` (its bytes in
  the frame's body, like `Transfer`) and `MailFile`. `protocol::VERSION` is 6:
  a full restart, not `@reload`.
- 45.3: Not done from the plan: a picture sent by letter is not shown in the
  page's viewer, only downloaded, and a terminal is not sent a link to a
  letter's file even with `web.public_url` set. It is told the name and size
  and to open the desktop. Both are small to add on the transfer's pattern.
- 45.3: Tested end to end with the stand-in checker. Ada attached a file,
  heard it pass, and sent it. God downloaded exactly what was sent, as an
  attachment, and Ada's cookie on God's copy was a 404. An infected file
  stopped its letter, with Ada told the file's name. In two browsers, a file
  chosen in the compose window went up, was checked, and showed its size with
  a way to remove it; God's list showed the paperclip, and the file came down
  as `report.txt`. Separately, a letter sent while its file was still being
  checked arrived once the file passed, and one whose second file failed did
  not arrive at all.
- 45.3: Reported on the first real server: Messages was in #0 but not on the
  bar. The owner plays a wizard, and the bar shows Messages to whoever may run
  `@mail`; the builder and player profiles had been given it and the wizard
  profile had not. Given now, and `upgrade_builtin` adds it to a world's stored
  wizard profile on the next start. A test asks every built-in profile, so the
  next one added cannot be left off the same way.
- 45.3: Asked by the owner: if a wizard could not use mail, why did
  double-clicking Messages in #0 work? Because only two of the three doors
  asked. `@mail` at a terminal goes through the dispatcher's profile check, and
  the shortcut bar hides Messages without it, but the window's own requests
  went straight to the mailbox. Anybody whose profile lacked `@mail` could
  open it from the object and send from it (attachments alone were refused,
  since that route did ask). The window now asks the same question first, and
  a test tries the object, sending, a folder and the command for somebody
  whose profile can look at anything but has no `@mail`.
- 46.1: Reported: Messages could be dragged into the open Apps window, but
  not onto the Apps icon. Only open windows were ever drop targets
  (`folderUnder`); an icon never was, so dropping on one only moved the dragged
  icon to that spot. An icon now says whether its object holds things
  (`IconView.folder`: its window would be a folder or a gallery, the same test
  `view_of` makes). A folder's icon under the pointer is a drop target, in the
  room, on the shortcut bar or inside an open window, and wins over the window
  around it. It is outlined while something is over it. Only folders: dropping
  a thing on the Calculator should not put it inside the Calculator. Whether
  the move is allowed is still `put_in`'s to say.
- 46.1: In a browser, as God in #0: Messages dragged onto an Apps icon lit it
  up, and afterwards `@find` said "Messages(#12T) in Apps". The first attempt
  missed, and the reason is worth knowing: lifting an icon out of the column
  closes the gap it leaves, so the icon below moves up. The script let go where
  Apps had been, not where it was.
- 47.1: Asked for: a notifications bell, and News that "anyone who passes the
  lock on the news object" may post to — "if a lock system hasn't been added
  for all objects, see how they work for tinymush systems and implement them
  that way". There was none. Plan: `~/.claude/plans/add-a-notification-icon-rustling-lemon.md`.
- 47.1: `perm::lock`: TinyMUSH's key language (`obj`, `=obj`, `+obj`, `$obj`,
  `@obj`, `ATTR:pattern`, `& | ! ()`), stored in TinyMUSH's attributes (`LOCK`,
  `ENTERLOCK`, `LEAVELOCK`, `PAGELOCK`, `USELOCK`, `GIVELOCK`, `RECEIVELOCK`,
  `DROPLOCK`, `TPORTLOCK`). Names become dbrefs when the lock is set. God passes
  everything; unset passes everyone; a stored key that will not read fails
  closed. `@obj` asks obj's *default* lock, as TinyMUSH's BOOLEXP_INDIR does.
- 47.1: One addition, `profile^name`, like PennMUSH's `flag^`/`power^`: GOM's
  authority is profiles, not a WIZARD flag. One omission: evaluation locks
  (`ATTR/value`) are refused with the reason — they run MUSHcode and GOM has
  GOMTalk.
- 47.1: The lock attributes are not in ATTR_SPECS, which would have given nine
  empty rows to every object in every world. They are `LOCK_ATTRS`; `@set`,
  `&attr`, the settings window and scripts are all refused them (`validate`
  and `clear_attr`), so the only way in is `@lock`, which knows where the
  person is standing to turn names into numbers. Hidden from the settings
  window and the maintenance summary; `examine` shows them by label.
- 47.1: `@lock/<type>` needed switches. The dispatcher now splits `verb/switch`
  for the commands in `TAKES_SWITCHES` only, after exact names are tried, so
  `@mail/sent` is untouched. `@lock` finds things in the room, then on the
  shortcut bar (nobody stands in #0), then players by name.
- 47.1: Guarded: take (and dragging onto yourself), exits (and `goto` plans
  round a locked door rather than stopping at it), enter, leave (`home` still
  works, as in TinyMUSH), give (GiveLock then the recipient's ReceiveLock),
  drop (and dropping by dragging), page, `@teleport` (asked of the thing sent,
  skipped by whoever controls the place), and use (a scripted double-click,
  and a script's typed words, which just don't match). FAIL/OFAIL, EFAIL/OEFAIL
  and LFAIL/OLFAIL say the thing's own words; the latter four are unregistered
  attributes, for the same reason as the locks.
- 47.1: Two differences from TinyMUSH, both on purpose. A ReceiveLock is asked
  of whoever is putting something in, not the thing — "anyone who passes the
  lock" is about people. And `put_in` lets whoever controls a container use it
  as before; the receive lock lets *others* in, rather than the owner needing
  to pass their own lock.
- 47.2: News is seeded in #0 beside Messages: `VIEW folder` (so it opens as a
  folder while empty, and its icon takes drops, from 46.1), `VISIBLE_TO @news`,
  an icon of its own at `/assets/icons/news.svg`, and `RECEIVELOCK
  profile^admin` — set only when News is made, so an owner's `@unlock` or
  different lock survives restarts. `@news` is in every built-in profile,
  guests included; `@news/post` in all but guest's, and the lock decides.
- 47.2: What makes something news is `_POSTED`, stamped the first time it is
  seen in the folder by `sweep_news`, which runs at the top of `push_views`.
  So anything that moves a thing there — a drag, `@news/post`, `@teleport`, a
  script — is announced without knowing News exists. Announced once: a 5 s
  notice to pages and a line to everyone, nothing to HAVEN, nothing to the
  poster (the actor if a person, else the item's owner), who has it marked
  read. On arrival: "There are N items of news you have not read."
- 47.2: Read is kept on the person, `_NEWS_SEEN`, as `#dbref:posted` pairs,
  pruned to what is still in News. The stamp in the pair means a reused dbref
  is news again. Taking an item out and putting it back keeps its stamp, so it
  is not announced twice; that is on purpose. Opening an item, however it is
  opened (`double_clicked`), reads it. A guest's list is emptied with the rest
  of the character when it is handed on, so a new character — guest or not —
  has all current news unread, as asked.
- 47.2: `@news` lists newest first with `*` on unread, `@news <n>` shows Title,
  From, Date and TEXT (else DESC) and marks it read, `@news/post <title>=<text>`
  makes a `VIEW note` thing owned by the poster, homed in News.
- 47.3: Notifications is seeded in #0 for everybody (`VIEW notifications`, a
  bell at `/assets/icons/bell.svg`, no `VISIBLE_TO`). `push_views` works out
  each person's list — unread Inbox letters if they may `@mail`, unseen news
  if they may `@news`, newest first, the whole count and at most 50 rows —
  puts the count on the bell as `badge` and `opens: "notifications"` on it, and
  sends `{type: "notifications", count, show, items}` when it has changed.
  Messages keeps its own badge. A letter row is `{kind: "mail", id, from,
  subject, at}` and is read with the `mail read` the window already sends; a
  news row is `{kind: "news", dbref, title, from, at, icon}` and is read by
  opening it. A double-click on the bell from anywhere answers with the list
  and `show: true`. No new client message and no protocol change.
- 47.4: One click on the bell opens its list under it — the one thing on the
  bar that opens on a single click, because that is what a notifications list
  does everywhere else; `event.detail < 2` keeps a double-click from opening
  and shutting it. Enter and Space too; Escape, a press outside, or the bell
  again shut it. It is a `.menu`, so it closes the way menus do, placed with
  `floatAt` under the bell, right edges together, above it if there is no room
  below, with a nub on the bell. A row is the item's icon (✉ for a letter),
  subject or title, and who and when. Clicking one takes the row and a count
  away at once and opens it — a letter in Messages, news in its window — and
  the server's next list confirms it. "Nothing new" when empty. No "mark all
  read": it would mark letters read that nobody had read.
- 47.4: Checked in two headless Chromes, God and Ada. God posted by telnet;
  Ada got the notice and a 1 on the bell, God none. The bubble sat under the
  bell; the item opened "Opening hours" and the bubble said Nothing new. A
  letter from God opened Messages and cleared both badges.
- 47.4: Found at 390 px: the bell could not be reached at all, and nor could
  Messages — the 45.2 note blamed the icon column, but the cause was the bar's
  `justify-content: flex-end`, which pushes a row too wide for its box off the
  *left* edge, where scrolling cannot go. The bar is now start-justified with
  `margin-left: auto` on its first icon: the same look at full width, and a
  bar that scrolls when it overflows. The bubble also blurs what is behind it,
  as glass windows do; over the icon column it was unreadable.
- 48.1: Looks like clay's visual mode (`~/claude/src/rendering.rs`) and does
  as little as it can: wrap, More/Tab, the bar, and an edited input line. No
  /commands, no scrollback, nothing that runs. The world says on or off with a
  `visual` event pushed to terminals only, hashed like every other view, so it
  needed no new IPC frame; the screen lives in `serve_telnet`, in the gate.
- 48.1: Telnet input is now decoded a byte at a time (`telnet::Decoder`) rather
  than line by line, which is what lets NAWS be read. It also fixed a bug
  nobody had hit: a subnegotiation containing byte 10 was split as a line.
- 48.1: Output uses a scrolling region instead of clay's full repaint per frame,
  since every repaint would cross the network. Rows wrap a column short of the
  edge, so no terminal is ever left at the last column waiting to wrap.
- 48.1: Escapes other than colour are dropped from output on this screen; a
  cursor move in somebody's text would land on the bar.
- 48.1: Waiting rows are capped at 10,000, the oldest let go, so a client that
  stops reading cannot make the gate hold everything said to it.
- 48.1: The clock needs the local UTC offset, which the `time` crate gives only
  to a single-threaded process, so `main` asks before starting the runtime.
- 48.1: Not committed as a step: the tree held other uncommitted work.
- 48.2: Off unless set, and not the usual way in: the main port still takes
  telnet and still waits for Enter. Connections on the second port skip
  `mux::detect` and go straight to `serve_telnet`, whose `open_terminal` is
  what has the world send the banner.
- 48.2: Measured first, in headless Chrome 154 and Firefox 156, whether the main
  port could simply greet after a wait. Real logins with a 2 s and a 250 ms
  greeting all succeeded — Chrome closed its spare connection unused after
  about a second, Firefox discarded the one that had a banner on it — but the
  250 ms run did not reproduce the original failure either, so it proved
  nothing about safety. A banner ahead of a reply is fatal regardless of what
  it says: Chrome allows four stray bytes before `HTTP/`, Firefox none, and an
  HTML comment does not help because no HTML parser sees bytes in front of the
  status line.
- 49.1: A setting is a path into `Config`, moved by serde: the config becomes a
  JSON tree, the stored values are laid over it, and the result is read back and
  passed through `Config::validate`. No per-field code, and an in-game value is
  checked exactly as a line in the file is. A test fails if a field is added to
  `Config` without being made a setting, kept in the file, or retired.
- 49.1: Stays in gom.toml: server.bind, server.port, server.telnet_port, db.dir —
  needed before there is a database. Everything else, including the programs the
  server runs, moved, at the owner's choice: God's password now reaches the
  host's programs, which the README says plainly.
- 49.1: Found dead: the five script limits in [script] beyond tick_ms and the
  network two were never read (the scheduler used its own copies), nor were the
  three crowd settings (the view used `World::default()`), nor
  world.master_room/start_room. The first eight are obeyed now; the last two are
  retired with a warning.
- 49.2: The gate's settings are swapped whole and read when a connection opens,
  which made most of the gate live without touching the code that reads them.
  The session sweeper, Doom and the certificate are told separately.
- 49.3: `VISIBLE_TO=god` is new: a command cannot say "God only", because the
  admin profile may run every command. Hidden in the Admin folder too, which
  until now showed whatever was in it.
- 49.3: Checked in headless Chrome as God and as an admin: open, edit two
  sections, Review, Save, the summary; a refused value keeps the edit and says
  why. The admin's Admin folder has no Server Settings. A refusal's dialog was
  hidden behind the redrawn window at first: the window is now raised only
  when it is asked for.
- 49.4: The password length moved out of `password::hash` to where a person
  chooses one, since the setting cannot reach inside the hasher; `hash` refuses
  only an empty password.
- 49.6: Fixed on the way: cutting the login banner could land inside a
  multi-byte character and panic.
- 49: Not committed as steps: the tree held other uncommitted work.
- 49.7: Sixteen seeded tools showed a letter. Their icons are Microsoft's Fluent
  Emoji, Flat style, MIT — picked because the bell and the newspaper drawn for
  47.2 were already in that style; credits and licence in
  `web/assets/icons/CREDITS.md`. WHO was going to be two busts in silhouette,
  which vanished on a dark tile, so it waves instead.
- 49.7: Set apart from the scripts, on every start (`dress_tools`), so a tool
  whose owner rewrote it still gets one. Only an `ICON` that is empty or one of
  ours is touched, and a tool with an uploaded `PICTURE` shows that instead.
  The approval queue's test, which said it wore no icon at all, now says it
  wears its own rather than a video's.
- 50.1: The numbers that drove it: the VM does ~13M statements a second, and a
  player's script was allowed 60 per 100 ms tick — one slice per tick flat,
  with 99% of the tick's 20,000-statement budget unspent. An Othello move was
  1.75 s of waiting around 5 ms of work. Now slices go round in passes until
  the budget is gone: shares stay priority-proportional under load, and a lone
  script may use the whole budget. `top_speed` is granularity now, not speed.
- 50.1: A wall-clock guard (`MOST_HELD`, 10 ms) backs the statement budget,
  because statements are not a fixed cost and the world is locked while a tick
  runs. And a consequence named out loud: a hot loop now reaches the limits
  that used to be unreachable — it says its 500 allowed lines in its first
  tick, or runs out its million-instruction lifetime in seconds — which is the
  runaway being caught, not a regression.
- 50.2: `MAX_SENT` was checked against the host's whole list, and the host is
  shared by every script in a tick: sixteen sends server-wide, charged to
  whoever spoke seventeenth. Each `Sent` now carries who asked.
- 50.3: `send` used to cost a full tick per hop — click, move, draw was three
  boundaries. One run now ticks, fires what was sent, and ticks again under
  one budget and one deadline. A pair of scripts sending to each other forever
  is cut off by the budget like any runaway, stays visible to @ps, and dies to
  @kill. A script that wants real time between steps must `wait`; `send` was
  never promised as a delay and nothing shipped used it as one.
- 50.4: A `Notify` wakes the ticker when a person's click or typed word starts
  a handler — never for work scripts make for themselves, so a runaway still
  proceeds at the interval's pace. Nudges are floored at a tenth of the
  interval.
- 50.5: Every call of a user function deep-copied the function's compiled
  chunk, constants and all; handlers now share them. Handler lookup and the
  compile-cache check stopped allocating per call — the cache check ran once
  per object in earshot of every unrecognised typed word.
- 50: Measured end to end with the Othello object over telnet: a full board
  redraw went from ~1.1 s to 2 ms, a move from ~1.75 s to under the test
  harness's 100 ms polling grain, and a 60-move game replayed against a
  reference Othello move for move, unchanged. `what_a_tick_costs` now spends
  the whole 20k budget in ~1.5-1.6 ms whatever the script count.
- 51: The address is always the socket peer, never `X-Forwarded-For`: that
  header is attacker-writable, and a ban keyed on it could be dodged or aimed.
  Patterns match the decoded path everywhere, and the query only on a request
  nothing answered — a matched route's query can carry honest typed text.
- 51: Learning is deliberately narrow: only dotfile segments and extensions
  outside a benign set are candidates, because the web root will serve any
  extension an operator drops in it — three users on one dead `.pdf` link must
  not teach a ban. `learn_after` distinct addresses promote a candidate via
  the ordinary settings path, and the teachers are banned retroactively.
- 51: The world's `ToGate::Bans` push *replaces* the gate's table rather than
  merging, which is what makes a pardon stick; a provisional gate ban lost in
  a `@reload` handoff is re-made by the scanner's next probe. Bans live in
  `#0/_BANS`, so they survive full restarts.
- 51: Banned telnet reads as a reset, not a close, when the client has already
  written — the integration test reads raw sockets for that reason.
- 51: Learning promotion needs three distinct source addresses, which a
  loopback integration test cannot fake; it is proven at the Hub level.
- 51.8: The window follows Server Settings exactly — God-only icon in Admin,
  one WS message type, the hub answers the asker — and reuses its styles. A
  pardon answers with the fresh table, and the window re-asks every ten
  seconds while open, so bans running out show themselves. Checked in
  headless Chrome: probing from curl banned the loopback while the logged-in
  page stayed up (its *new* image fetches were refused — the ban working),
  the row appeared, ticking it enabled Pardon, and pardoning emptied the
  table and let curl back in.
- 52: The server relays, it does not point the page at the station. Three
  reasons, each a real constraint: an `http://` station is mixed content on
  the `https://` desktop and would be blocked; a direct `<audio>` leaks every
  listener's address to the station (the same leak class view.rs already
  guards for thumbnails); and one relay is one upstream connection per room
  however big the room. The relay is the gate's first outbound HTTP, so it
  carries its own SSRF vetting — nothing existing to reuse.
- 52: Vetting is a pure fn over resolved IpAddrs (loopback, RFC1918,
  link-local, ULA, multicast, CGNAT, v4-mapped-v6), the address is pinned via
  reqwest resolve so DNS cannot rebind between check and fetch, and the ≤3
  redirects are followed by hand and re-vetted. `radio.allow_private` lifts
  the range check for a LAN Icecast and is the integration-test seam.
- 52: The room-state push is the Doom table's shape exactly — whole state,
  memoized, recomputed in push_views — so authorization rides the one to_gate
  channel ahead of the sound event that tells a page to fetch. `keep_radio`
  is also the first line of tell_sound_here, because the walk path reaches
  there before push_views; paused rooms are omitted so a paused radio drops
  its upstream.
- 52: broadcast, not the Doom watch channel: watch keeps only the latest value
  and would drop audio chunks; broadcast lets a lagging listener skip to the
  live edge, which for radio is exactly right.
- 53: `reply_to` is a parameter from `Cmd` through `run_command_maybe_quietly`
  into `deliver_said` (its one caller), not hub state: nothing to clear when
  the command turns out not to speak, nothing to leak into the next one.
- 53: Privacy is per route, not per line. `Said.heard` is sessions, so the
  quote is attached to a session's copy only if that session heard the
  original (or belongs to the replier); a `say` answering a whisper carries no
  quote to the room, and a stranger naming the id gets nothing.
- 53: The gate numbers every frame it sends and `resume` counts from that, so
  `recent_lines` could only be taught new line-class types — `said_edited`,
  `reacted` — not to skip frames. Order is safe because a modifier is only
  ever sent to a session after that session got the text.
- 53: The picker was hard-wired to the caret; `pickWith` is the one seam
  (`openPicker(onPick, at)`), cleared by the same `menuClosed` that gives the
  caret back. The quick row wears `.menu` so Escape, the press outside and
  `detach` all already close it — and needs `.menu.quick-react` to beat the
  column layout written after it.
- 53: Checked in two headless Chromes and a telnet bystander: hover shows the
  tools, the quick row gives 👍 1 to both pages (mine only on the giver's),
  the terminal hears gives and not take-backs, Reply from the menu arms the
  chip and only the first pasted line answers, an edit keeps the marker and
  the terminal's quote, and a page reload brings chips and markers back.
- 54: The calendar is read and written whole on purpose: five hundred events
  of a hundred bytes is a write the journal can afford, and one attribute is
  one thing to snapshot, restore and `@reload`. Ids are per holder and reused
  after a sweep, so seen-state is `holder:id:at` — the time makes a moved
  event new again, as a re-used dbref does for News.
- 54: Rights are the command list, not a setting: the window asks
  `may_run("@calendar/add")` and friends, so a profile that loses the command
  loses the button, and the terminal and the window can never disagree.
  Posting for everybody is the tool's receive lock, as News.
- 54: A new event on everybody's calendar is announced by a sweep in
  `push_views` (known ids+times vs. current), so the window and
  `@calendar/post` are told the same way without either knowing how. The
  first look after a start announces nothing.
- 54: Reminders come from `run_scripts` housekeeping beside `expire_mail`,
  throttled to 15 s; `fired` is persisted so a reminder goes out once across
  `@reload`. An event put on inside its own window is born fired. The
  minutes said are rounded up, or a quarter-hour reminder read "14".
- 54: Checked in two headless Chromes and a telnet bystander: God posts from
  the window, Ada is toasted and Bob told at the terminal, Ada answers Going
  and God's window shows it, her own event shows her dot and nobody else's
  list, a real reminder fires on the clock to both pages and the terminal,
  the bell counts it until she opens the Calendar from the bell row, and the
  grid fits a phone. The form sends whole minutes, so when a reminder window
  opens within seconds of somebody opening the Calendar the event is already
  seen — by design, and the reason one run showed no badge.
- 55: The ring question came first. The gate numbers every frame and a
  page's `seen` counts every frame, so a frame the gate declines to keep
  must still take a number — exactly what an evicted frame already looks
  like to `since(seen)`. Numbered-not-kept is one early return in `keep`.
- 55: No window adds its own stroke to its copy until the server echoes it:
  every copy holds the strokes in the server's order, so `remove: index`
  means the same stroke everywhere. The in-progress stroke, and the finished
  one awaiting its echo, sit in a `live` overlay with a three-second life.
- 55: Written whole, ten seconds after the last change — a per-stroke write
  journals the whole value before and after, O(n²) over a drawing. The
  flush also runs first thing in `flush_journal`, so shutdown, the periodic
  flush and a snapshot never leave a drawing behind.
- 55: Checked in two headless Chromes driving the mouse: Ada's hand is seen
  on God's board before she lets go (four live frames, one kept), a tap is a
  dot (drawn as a circle — a zero-length line with a round cap is not
  something to rely on), undo reaches the other window, a reload gives the
  drawing back, walking out greys the window and refuses the stroke, saving
  puts the drawing on the board's icon, and a clear reaches everybody.
- 55: Saving a seeded board as its picture showed nothing until the next
  start, because `icon_for` let `ICON` win and `dress_tools` only clears a
  shipped icon at seeding time. A shipped icon now gives way to a picture at
  once; an icon somebody chose still wins.
- 56: The report was "no sound on a second machine, though it works if I
  press play after it is connected". Reproduced in headless Chrome: the
  server side was right all along (a decodable stream reaches a newcomer at
  once); the browser refused to autoplay on an untouched page, and the page
  only raised the media window when something *began*. A WAV station was a
  red herring — a late joiner never sees its header; MP3 frames re-sync.
- 56: One sweep in `push_views` (`last_rooms`) catches every move nobody
  announced; `tell_sound_here` records what it told so the walk path is not
  told twice. `playing` is written as JSON on the room from `keep_radio`,
  which every change already passes through, and restored in
  `with_settings`; a song an hour old is not taken up again, a station is.
- 57: The gate already took SIGHUP, for the certificate alone — a renewal
  hook's signal. Making HUP the deploy meant giving the renewal hook another
  signal (USR1) rather than restarting a world full of people at four in the
  morning. The binary check moved to `exe.rs` so a signal and a command share
  it; the world's own HUP handler matters because `pkill -HUP gom` reaches
  the child too, and the default action would have ended it between a change
  and its journal.
- 58: Entries are removed by their place in the list, never by address — the
  page is shown a relay address for a station, not the station. One parser
  (`line_track`) now serves both the list and the removal, so what counts as
  an entry cannot drift between them. The Delete key is built once with the
  tuner row because the list is redrawn four times a second while something
  plays; the ticks live in a map keyed by player and are forgotten when the
  list changes shape, so a tick can never land on the wrong row.
- 59: Pieces are numbers (1-6 white, 7-12 black, 99 border) because every
  GOMTalk comparison ignores case and nothing can cut a string; `at(b, i)`
  answers 99 off the board so a knight's jump from the edge lands on
  nothing rather than on Nothing. A move is one hundred-word rebuild;
  checkmate is every move of the side to move tried against `attacked`.
  Sixty milliseconds a move on a release build, 1.75 s worst in the debug
  tests (the 10 ms slice, not the statement budget).
- 59: Things learned the hard way: `highlight` wants the key as text;
  `add sq (expr)` is a call; a Nothing argument vanishes; `to`/`from` must
  not be variable names; the server adds Cancel to every panel; `shape`
  square is omitted from the panel JSON; a Unix socket path under the
  scratchpad is longer than SUN_LEN, so dev servers for drivers live under
  /tmp/gom-*.
- 59: The adoption rule is deliberately one-directional: a hand-installed
  copy with the marker and no stamp is rewritten once with the shipped
  script and stamped; from then on an edit makes it theirs, as with every
  other tool.
- 60: Reported: the Logout icon logged the person out of every window. Typed
  `quit` already closed just the one (`leave_one`, by origin); a script's
  `quit` went through the `booted` list to `log_out_completely` — every
  session — because a script, run later off the scheduler, had no connection
  to name. Fix: the `Process` carries `origin: Option<u64>` (set at the
  double-click / button / typed-word edge, inherited across `send` chains),
  the host records it when `quit` runs, and `deliver_parts` routes a
  script-booted person through `leave_one` when there is one. Only a script
  nobody set off from a window — a timer — still turns somebody out
  everywhere. The desktop integration test that asserted the old all-windows
  behaviour was flipped to the new one.
- 59.6: The chess board needed scrollbars — cells are square and sized to the
  window width, and the window was wide only because the 1.6rem status line
  ("White … · Black … · … to move") did not wrap. Fix is page-side: the grid
  now wears its columns-to-rows ratio (set by `openPanel`) and
  `.panel-thumbnails.panel-grid` fills the height it is given
  (`height: 46vh; align-self: center`), so the board is as large as fits and
  the cells stay square; `minmax(0, 1fr)` tracks let the aspect-ratio settle
  the width to the pixel. Glyphs sized to the cell (`clamp(1rem, 4.4vh,
  2.2rem)`) so a thin outline king is legible at 43px. Connect Four and the
  Calculator are tidier for the same change. The status line is names only
  now (turn and check are in the title). Being page code, it reaches the live
  server with the next binary; the uploaded script already carries the
  shorter line, and the seeder adopts #52 on deploy.
- 59.7: Two reports. (a) Opening Chess showed the last game with only a Cancel
  button — adoption ran `write_chess`, which reset STATE but left the board
  and names behind; `write_chess` now clears every game attribute, and `draw`
  refuses to render a board when no game is on. (b) Trying to move the king
  into a pawn-controlled square did nothing with no reason given. The
  highlights were right all along (legalfrom is validated against an
  independent generator over hundreds of plies, and a test confirms every
  highlighted king square moves and no other), so the square was correctly
  never offered — what was missing was feedback. Clicking or typing a move
  the piece could reach but for leaving its own king in check now says so
  ("The king cannot move to d4: it would be in check there" / "the knight is
  pinned"), and the piece stays in hand. Both fixes are live on #52.

- 66: Reported as "some skipping on some of the streaming". Three causes, one
  per kind of stream. (a) The page hard-seeked any player more than half a
  second off the room's clock, on every report and every four seconds; the
  clock runs on while a player buffers, so a stall became a gap, the seek
  asked for data and stalled again. In headless Chrome on a connection 10 %
  short of a WAV's rate, the old page seeked every four seconds (10 seeks, 20
  stalls in 40 s); the new one seeked twice with 9 stalls. On one 10 % over
  the rate, the old page started 1.6 s late and jumped; the new one plays on
  at 3 % fast. (b) Browsers ask `bytes=N-` first and on every seek, and the
  world answered with the rest of the file as one IPC message — 5.3 MB in
  one 206 before, 4 MiB then the remainder after, played through the seam to
  `ended`. Downloads are left whole: a resumed download also asks `bytes=N-`
  and a download manager handed less is not worth finding out about. (c) A
  radio listener subscribed at the live edge, so the browser's buffer never
  grew past what it waited for at the start. Measured as bytes received less
  seconds played at 128 kbps: about 2 s and three stalls in 30 s before,
  about 16 s and none after. Chrome's own `buffered` reads about 2 s either
  way — it reports the demuxer's read-ahead, not the cache — so it is not
  the measure to use. The seam test was checked against both ways of
  breaking the shared lock; a first version that let the station finish
  before the join passed against both, which is why it now plays flat out.

- 67: Asked for: opening the whiteboard opens it for everyone, anyone may
  close their own, and the opener closing it closes it for all. "Everyone"
  is whoever the board reaches — its room, or everybody connected for one in
  the master room — because a board in another room is not something people
  there can draw on. Arrivals get it too, by the rule that a room's shared
  state reaches every new connection. The opener is a player, not a window:
  closing it in any of their windows ends it, or a second tab left open
  would keep it up after they had plainly closed it. Leaving the world is
  closing it, but a page reload resumes its session rather than closing it,
  so a reload does not; the 30 s sweep grace is for a restart, when the
  connections come back one by one and the opener may simply not be back
  yet. The page used to say `open` for every way of getting a drawing, so
  the re-asks after a hello and on walking back in now say `ask` — otherwise
  the first page to reconnect after a restart would have put every open
  board up for everybody.
- 68: A shared Browser was built here — God and admins showing a web page to
  the room in a sealed frame, opening and closing like the Whiteboard — and
  backed out at the owner's request: most large sites (Google, GitHub, BBC,
  Reddit, MDN) forbid being framed, so in practice nearly every page
  "refused to connect", and neither a Chromium run on the server nor a
  reader view was wanted. What stayed is the headers it brought: before
  them nothing stopped another site framing the desktop to clickjack it, and
  now every page refuses.

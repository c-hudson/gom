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
For a real one, drop `cert.pem` and `key.pem` beside the server — the full
chain and the private key — and they are used without anything to configure.
`[tls] cert` and `key` name a path instead, which turns that search off. Either
way, `kill -USR1` after a renewal re-reads them without stopping anything; a
reload that fails changes nothing and the certificate already serving keeps
serving. `kill -HUP` is more: it re-reads the certificate *and* replaces the
world with the binary on disk, exactly as `@reload` does — the whole deploy,
from outside, without dropping a connection.

Either way there are three ways in, and no account is needed for two of them:
connect as an existing character, make one, or take a guest. Guests are named
after the periodic table — `Hydrogen_Guest` and so on — and five may be looking
around at once; one nobody is using is emptied out and handed to the next
visitor rather than left lying about. A guest may talk and move and nothing
else, which is the `guest` profile's command list rather than a rule about
guests written anywhere in particular.

### Putting it on another machine

Copy `target/release/gom` there and start it. That is the whole of it: the
page — every script, stylesheet and picture the browser is sent — is **built
into the binary**, so there is no `web` folder to bring along and none to go
stale. On its first start it makes its data folder (`data/` beside where it is
started, or `[db] dir`), a certificate, and God.

- `gom-doom` goes beside `gom` if that machine is to have Doom. It is a
  separate program on purpose (see [Doom](#doom)); without it, everything but
  Doom works, and Doom says what is missing.
- Doom's game data is fetched the first time somebody starts a game.
- `gom.toml` is optional, as above.

An old `gom.toml` that still says `[web] root = "web"` is fine: the setting is
ignored, with a line in the log saying so, because obeying it is how a new
binary once came to serve an old page. While working on the page itself,
`[web] dev_root = "web"` serves the folder instead of the built-in copy, so an
edit shows up on the next reload without rebuilding.

Behind the login page is the master room's own background. `#0` is a container
for global objects rather than a place anyone stands in, which makes it exactly
the right thing to hang the world's front picture on:

```
@set #0/BACKGROUND=/assets/backgrounds/tavern.jpg
```

or drop a photograph on it from the desktop. Only an **approved** picture is
served there — the login page is seen by people who have not connected, and a
picture still waiting to be looked at is not something to greet them with.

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

A MUD client connecting over TLS (Mudlet's secure connection, TinTin++'s
`#ssl`, `openssl s_client`) is silent once the handshake is done, waiting for
the banner. It is told apart from a browser by the handshake itself: the server
offers `http/1.1` by ALPN, every browser asks for it, and a MUD client asks for
nothing. A TLS connection that asked for nothing is greeted after
`protocol_detect_ms`, whatever `greet_silent_telnet` says. Such clients check
the certificate, so point `[tls] cert` and `key` at a real one (Let's Encrypt,
say) rather than the self-signed pair, or players will be warned or refused.

## What greets a stranger

The master room says it. Its `BACKGROUND` is the picture behind the web login
page, and its `TEXT` is the screen a telnet connection is greeted with:

```
@set #0/TEXT=Welcome to somewhere.
gom set 0 TEXT --file banner.txt --user God     # or from a file
```

Used exactly as written — no name substituted into it, no line added — because
a banner somebody sets and a banner they see should be the same thing. Leave it
empty and the built-in one is shown, which names the server from
`server.name`. It takes effect on the next connection; nothing needs
restarting.

It is cut at 8 KB, at the last line break that fits. Only God and admins can
write `#0`, so an enormous one is self-inflicted rather than an attack — but it
goes to every connection before anybody has proved who they are, and a
megabyte down every socket is worth not doing by accident.

## A split screen for telnet

Somebody on plain `telnet`, with no MUD client, can have the server draw the
part of one they need most — the look of clay's visual mode:

```
&VISUAL me=on        # or off; it is also in the settings window
```

The window splits into what is said, a bar, and three rows to type in. Lines
wrap at a word. When a page has gone by since you last pressed Enter, output
stops and the bar says `More` and how many rows are waiting; **Tab** lets the
next page through. Enter does not: a page is counted from the last thing you
did, so typing a command while something long is waiting does not throw it
past you. The bar shows the game's name and the time.

Typing is edited on the server: ←/→, Home/End (^A/^E), Backspace, Delete,
^U, ^K, ^W, ↑/↓ (^P/^N) for the last fifty lines, and ^L to draw everything
again. The server asks the client for its window size and redraws when it
changes.

That is all it does. There are no `/commands`, no macros, no triggers, no
scrollback, no other worlds, and nothing it runs: a line typed into it reaches
the world exactly as one typed into any client. A real client is better at all
of it, and anybody with one should leave this off — it takes the echo and the
line editing away from the client while it is on. It has no effect on the
desktop. It lives in the gate, so it survives `@reload`; the server needed a
full restart to get it.

## Keeping a page up to date

`@reload` replaces the world and keeps every socket, which is the point — but
it has a consequence: because the socket never closes, nothing in an open tab
ever fetches anything again, and a browser can go on running last week's
JavaScript against today's world for as long as it is left open.

`GET /version` is the gate's answer to "what are you made of":

```json
{"world":"0.1.0 built …","gate":"0.1.0 built …","stale":false,
 "page":"…","shell":"…","app":"…","css":"…"}
```

The file versions are hashes of the files built into the world — the same tag
the files are served with, so a `@reload` that brings a new page is noticed and
one that does not is not. They are worked out from the bytes when the server
starts, not written down at build time, so a tag can never stay behind its
file and answer a browser's "I have this one" with a 304 for a file it has
never seen. While the world is being replaced it answers 503 and
nothing else: the only files to hand then are the gate's own copies, which can
be older than the page, and a page told about those would swap itself to an old
desktop and back again. It asks again on the hello the new world sends.

Both halves report their build, and `stale` says whether the binary on disk has
moved on from the one the gate is running. That matters because `@reload`
cannot replace the gate: when it is true, the desktop writes one line in the
log saying so, and some of what is below still needs the server restarted.

The desktop asks at every hello — one when the page boots, one from every world
that takes the connections over — and again when a tab is brought back to the
front or its window clicked into, held to one look every thirty seconds. The
hello covers a restart; the other two cover a page being worked on from a
`dev_root`, which changes without a restart and so produces no hello. What happens next depends on
what changed:

| changed | what happens | the socket |
|---|---|---|
| `desktop.css` | the `<link>` is swapped | untouched |
| `app.js` | the new desktop is imported and attached | untouched |
| `shell.js`, `index.html` | the page reloads by itself, and puts back what was open | the same connection, resumed |

**A page knows what it is running.** Every one of the four files says which
version it is, written into it by the server as it is sent — the page in a
`<meta>`, the shell in a constant, the desktop in what it exports, the
stylesheet in a custom property — and the shell compares *that* with
`/version`, not the server's first answer. It used to take the first answer on
trust, and that was the hole: Chrome, going back through its history or putting
a tab back, uses the page, shell and desktop it kept **without asking**, whatever
`no-cache` says (measured in a headless Chrome), and a page that had done that
believed it was current and ran the old desktop against the new world until
somebody pressed Ctrl+Shift+R.

So the page is never kept (`no-store`), and it asks for the shell, the
stylesheet and the desktop **by version** — `/shell.js?v=…`, `/app.js?v=…`,
`/desktop.css?v=…` — so a new server is a new address for each, and nothing a
browser or anything in between kept from before can stand in for it. The login
page asks for its stylesheet the same way.

**Reloading for a new shell or page** happens on its own: straight away if the
tab is in the background, otherwise once nobody has typed or clicked for three
seconds. What was on screen is written to the tab's `sessionStorage` first —
the open windows, what was typed into them, and the line in the input box —
and the reloaded page puts it back through the same `restore` a swap uses, and
says *GOM was updated.* The connection is the same one, resumed by the tab's
token. It is done once per version: if the reloaded page is still behind, or
what was on screen could not be kept, a bar across the top says *GOM has been
updated* with a **Reload** button (and, the second time, names Ctrl+Shift+R).
Music may need a click afterwards; the media window says so when it does.

The page is in two halves for exactly this reason. `shell.js` holds the
WebSocket and imports `app.js`; when the server reports a new desktop it
imports the new one, asks the old one to `detach`, and hands what comes back to
the new one's `attach`. The socket is never touched, so the world sees no close
and nobody in the room sees anybody leave — the same bargain the gate and the
world already have, one level up. The scrollback survives too, which a reload
does not manage.

What survives a swap: the socket, the scrollback, the room and the map, the
windows that were open, where each one sat, what had been typed into it and how
far it was scrolled, and which one was on top. Windows are put back by replaying
the messages that opened them, because the world has no reason to send them a
second time. A password field is deliberately not carried, and a file input
cannot be. A panel is removed rather than closed, since closing one answers
"cancel" to the script waiting on it and a swap has not cancelled anything.

The shell is the part that cannot be swapped, because it is what is holding the
connection, so it stays small and changes rarely. Two rules keep the desktop
swappable, and both are enforced by tests: anything listened to on `document`,
`window` or an element from `index.html` goes through `bind`, and any timer
through `every` or `after`, so `detach` can take them all away again; and the
socket is not reachable from `app.js` at all.

## Reacting and replying

Every line somebody says — a say, a pose, a whisper, a page — carries an id
to the pages that hear it, which is what lets the speaker change the words for
ten minutes afterwards. Two more things hang off the same id.

**A reaction** is an emoji given to a line. Hover a line on the desktop and
two small controls appear at its end; the first opens a quick row (👍 ❤️ 😂
😮 😢 🎉) with a way into the full emoji picker, and the right-click menu
offers the same under *React…*. What was given is shown as chips under the
line — the emoji and how many — on every page that heard the line; hovering a
chip names who, and pressing a chip gives the same emoji or takes your own
back. Only somebody who heard the line, or said it, may react to it. A
terminal that heard the line is told `Bob reacts 👍 to "hello"` when one is
given, and nothing when one is taken back, since a line printed cannot be
unprinted.

**A reply** is a line said in answer to another. The second hover control,
or *Reply* on the menu, chooses a line; what is being answered shows above
the box until the next line is sent, and that line goes out as the reply (a
paste of several lines makes only the first one the reply). On the pages the
reply reaches, a marker above it quotes who is being answered and the start
of what they said; pressing the marker scrolls to the original and lights it
for a moment, when it is still on the screen. A terminal gets the quote on
the end of the line instead: `Bob says, "yes" (replying to Ada: "hello…")`,
and an edited reply keeps it.

Who sees the quote is decided line by line: the replier, and whoever heard the
original. An answer said aloud to a whisper does not repeat the whisper to the
room, and somebody who never heard a line cannot quote it by naming its id.

Lines are remembered for a day for this, and never more than two thousand of
them, though the words may still only be changed within the edit window. Ids
are taken from the clock rather than counted from one, so a page that keeps
its scrollback across `@reload` never sees a new line wearing an old id. On a
page reload, the gate gives back edits and reactions with the lines they
belong to, in the order they happened.

## The live board

A board is a canvas everybody in the room draws on together and sees drawn
on as it happens. One is seeded in Limbo beside the games, and any thing
becomes one with `@set thing/VIEW=board`. Open it and you get a 1000×700
sheet of paper, eight colours and an eraser, a pen and a line, three
widths, *Undo*, which takes back your own last stroke, and *Erase*, which
wipes the whole board for everybody once you say yes. The pen follows the
hand; the line runs from where you press to where you let go, and moves
with the hand until then, for you and for everybody watching. Whoever may
change the board may also erase it from another room, and gets *Save as
picture*, which makes the drawing the board's own picture through the same
upload and approval a dropped file goes through, so its icon wears the
drawing.

Who may draw is who is standing in the room — the board is in the room, and
`@lock/use board=…` narrows it, the way a jukebox's controls work. Who may
draw may erase: anybody who can draw could paint the board out with the
eraser anyway, so *Erase* gives nobody a power they did not have. Walk out
with the window open and it says so and takes nothing more; walk back and it
asks for the drawing again, since whatever was drawn meanwhile never reached
you.

Two kinds of thing cross the wire. A finished stroke — colour, width, and a
run of points — goes to everybody in the room and is kept. While the hand is
still moving, the stroke so far goes the same way a few times a second,
marked `live`, so the others see it move; nothing keeps those. Not the
world, and not the gate either: every frame a page is sent is normally held
for a reconnect, and a hand drawing at thirty frames a second would push a
page's whole scrollback out of that buffer in half a minute, so a live frame
is counted and let go. A window that opens asks for the whole drawing, and
nothing is added to any window's copy until the server sends it back, which
is what lets *Undo* name a stroke by its number and mean the same stroke
everywhere.

The drawing lives in memory while the world runs and is written to the
board's `_BOARD` attribute ten seconds after it last changed, when it is
cleared, and always before the journal is flushed — never per stroke, since
an attribute write journals the whole value before and after. A board holds
two thousand strokes of up to five hundred points, and sixty thousand points
in all; past that it says it is full until something is taken back or it is
cleared.

## The Calendar

Two calendars: everybody's, and your own. The Calendar is on the shortcut
bar beside News and opens as a month, Monday first, with a dot on each day
that has something — one colour for everybody's events, another for yours —
the day picked below it, a form to add an event, and the week ahead. Times
are shown in your browser's own zone; the server keeps seconds since the
epoch and a terminal is told UTC.

An event is a title at a time, for so many minutes, with a reminder so many
minutes before (an hour, and a quarter of an hour, unless you say). Anyone
may keep their own calendar; who may put an event on everybody's is the
Calendar's receive lock, `profile^admin` as made, which `@lock/receive
Calendar=…` changes. A guest may read both and keep neither, since a guest's
character goes to the next visitor.

What happens around an event:

- **Posted** on everybody's calendar, from the window or `@calendar/post`,
  it is announced once to everyone but the poster — a notice on a page, a
  line on a terminal — and nothing to anybody who is HAVEN.
- **Reminded of**: when the reminder time comes, everybody is told *Coming
  up in 15 minutes: Standup, the hall* (your own events are told to you
  alone, HAVEN or not). Reminders are looked for every fifteen seconds and
  each goes out once; an event put on inside its own reminder window is not
  reminded of, and one whose owner is away waits until they are back, or is
  dropped if it is over by then.
- **On the bell** from the reminder time until the event ends, counted until
  you open the Calendar, and listed after that so it can be opened again.
- **Answered**: on everybody's events, *Going* or *Not going*, and who is
  going is shown to all. Your own calendar has nobody to tell.
- **Taken off** by whoever posted it, or God; anything on your own calendar
  by you.

From a terminal: `@calendar` is the week ahead, `@calendar all` everything
to come, numbered; `@calendar/add 2026-10-07 18:00 Dinner` puts one on yours
(UTC), `@calendar/post …` on everybody's, `@calendar/rsvp 3=yes` answers one
and `@calendar/remove 3` takes one off.

A calendar is one attribute of JSON on its holder — `_CALENDAR` on the
master room for everybody's, on each character for their own — read and
written whole: five hundred events at most, and anything that ended more
than a month ago goes with the next write. What you have been reminded of
is `_CAL_SEEN` on you, kept by event and time so an event moved to another
day is new again.

## Staying connected

A socket that dies is not, on its own, somebody leaving. A phone is locked, a
laptop sleeps, Wi-Fi blinks, a router or a mobile carrier forgets a connection
that has been quiet — and the page is back a moment later. So:

- **The server keeps the connection, not the socket.** When a page's socket is
  lost, the connection it was on is kept for a while — two minutes by default,
  counted from when the page was last heard from — with everything the world
  says to it kept as well. When the page comes back, it brings a token and says
  how much it had already received: it is given its own connection back, and
  everything it missed, in order. The world never hears that anything happened,
  so the room is told nothing — no "has disconnected", no "has reconnected" —
  and nothing anybody said is lost. Only a page that does not come back in time
  is taken to have gone, and then the room is told as before.
- **Reloading is the same.** The token is kept per tab, so a reloaded page picks
  its connection back up, is drawn again, and is given back the last lines of its
  text window. A tab that is closed is waited for only fifteen seconds.
- **Quiet connections stay alive.** The server pings every page's socket every
  20 seconds — which the browser answers by itself, even in a background tab —
  so no router sees the connection go quiet, and a socket that has gone silent
  for 45 seconds is taken to be dead rather than trusted. The page asks too,
  while it is being looked at, and the moment somebody comes back to it or the
  network returns; a socket that does not answer is replaced at once, rather
  than left to swallow whatever is typed into it.
- **Nothing is in the way meanwhile.** The page gets its connection back
  straight away, and only if that takes more than a few seconds does a small
  strip at the top say *Reconnecting…*. Nothing is blocked: what is typed is
  kept, in order, and sent once the connection is back.
- **A login lasts while it is used.** It used to run out a day after logging in,
  however active its owner was, so the first lost socket after a day meant
  logging in again. Now it lasts a day *without being used*, and a page that
  stays open keeps it going.

The server's log says which of these happened: `browser away; keeping its
connection` with the reason (`silent`, `closed 1001`, `lost: …`), `browser
resumed` with how long it was away and how much it was sent again, and `browser
gone: it did not come back`.

These arrive with a change to the gate, the half that holds the sockets, which
`@reload` cannot replace — so the server has to be stopped and started once.

## On a phone

On a narrow screen, or a phone held on its side, the desktop becomes four
sections with a row of tabs across the top. Each section uses the whole screen
below the tabs:

| tab | what it shows |
|---|---|
| **Text** | the scrollback, and one line to type into |
| **Desktop** | the room's things, as a grid over the room's picture |
| **Applications** | the things on every desktop, over the room's picture, and a Dark / Light switch |
| **Modules** | the map, the same size as on a computer, with room below it for more |

Tap a tab, or swipe sideways anywhere but the map and the box you type into.
Double-tap a thing to open it, as you would double-click it. A window fills its
section: one opened from Applications stays there, and anything else,
including a window opened by a command or a script, opens in Desktop and the
phone moves there. Text that arrives while another section is showing brings
up a "New text" note for a few seconds and puts a dot on the Text tab. The
Applications tab carries the bell's count.

The Text tab is built to show as much of the log as a phone can hold. The
text starts small, at 10px, and two fingers change it: spread them to make it
bigger, pinch them to make it smaller, anywhere from 7 to 22px. Only the log
changes size, not the page, and the size is remembered. What you type goes on
one line that scrolls sideways, with the keyboard's Enter to send it, and that
line stays on top of the keyboard: it is placed from the part of the screen the
browser says is visible, so a toolbar sliding in or out does not move it. The ☰ at
the end of the tab row folds the row away, leaving only the ☰ in the corner and
giving its height to whatever section is showing; tap it again for the tabs.
That choice is remembered. The keyboard folds the row too, for as long as it
is up: a tap on the ☰ then opens the tabs over it without putting the keyboard
away, and choosing another section folds them again. Swiping sideways changes
section whether the row is folded or not. The
room's name and the faces of who is here are hidden on a phone for now; one
rule in `desktop.css` (`html.phone #textwindow-bar`) brings them back.

Dark is the desktop's default theme and light is paper. Until you choose, the
phone's own setting decides. The choice and the section you were on are kept
in that browser only, not on your character, so a phone never changes how the
desktop looks on a computer. A phone doesn't tell the server its screen size,
so it never makes the server lay a room's icons out small for everybody else.

## The object explorer

One window, opened on one of two questions. `WHO` in the master room opens it on
**Players** and **Connected**, with the answer already in it. The Object
Explorer beside it opens it on **My Objects**, which is the other question
people come here with — "where did I put it" — and the one the window is named
after. Two windows would have been two lists of people to keep agreeing with
each other.

The search box takes part of a name, or a pattern: `*` for any run and `?` for
exactly one. Wildcards only bite when you type one — `bra` finds the brass lamp,
`br*ss` does not, because three letters typed into a search box mean "containing
these".

Three checkmarks: **Players**, **My Objects** and **Connected**. They are
filters, and they are **and**ed — each one is a question about a single thing,
so ticking two asks for what is both:

| ticked | found |
|---|---|
| My Objects | everything you own, yourself included |
| Players | every character |
| Players + My Objects | the characters you own, which is you |
| Players + Connected | who is here — this is `WHO` |
| Connected | the same, since nothing but a character can be on a socket |
| nothing | everything there is |

Two of them used to choose *lists* rather than narrow one: Players fetched the
characters, Objects fetched your things, and the two answers were added
together. Ticking both therefore asked for "every character, and also my
things", which is not what two ticks look like they mean.

Unticking everything is the one question that is a walk of the whole store, so
it is the one somebody needs permission for: **whoever already looks after other
people's things**, which is God, an admin and a wizard. Not whoever *reads*
everything — every built-in profile down to `player` does, so that would hand
the walk to all of them. Without the permission, the tick that would come off
last is held down rather than hidden: a person who cannot widen the search
should still be able to see that it is narrow, which a missing control cannot
tell them.

### Why it does not stop the server

Every connection, the scheduler and the journal go through one lock. A search
holding it is a search that stops the world, and a full name scan measures at
122 ms per million objects in a debug build. So the questions are separated by
what they can be answered *from*:

| ticked | answered from | cost |
|---|---|---|
| Connected | `Presence` | who is here |
| Players | `World.players` | how many characters exist |
| My Objects | `World.owned_by` | what you own |
| nothing | a walk | the world |

The candidates come off the **smallest** list any ticked filter can supply, and
the filters that list does not already prove are asked of each one as it goes.
So `Players + Connected` walks the four people who are here rather than every
character who ever existed, and only an empty question reaches the store. `World.owned` — owner to their things — is **derived at load and
never written down**. A chain threaded through the objects would be snapshotted,
so it could come back wrong, so it would need a pass to find and repair it. This
cannot come back wrong because it does not come back at all; within a run it is
kept by the same methods that keep `players`, and `World` has no public
`get_mut` so nothing can change an owner behind them.

The walk itself comes back unfinished on purpose. `explore::ask` does about two
milliseconds of work and says where it got to; `run_searches` drops the lock,
yields, and comes back. A million objects is sixty slices — the same tenth of a
second it would have taken anyway, in pieces nobody waits behind. It stops early
at 200 results, so only a search matching *nothing* ever reaches the end.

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

## How it looks

Five themes ship, and every character picks one for themselves:

| | |
|---|---|
| **aqua** | glass over the room, traffic lights, the default |
| **paper** | light, hairline borders, quiet |
| **xfce** | Greybird — compact grey, tight padding, fits more on screen |
| **adwaita** | GNOME — a headerbar, twelve-pixel corners, one round close button |
| **fluent** | Windows 11 — mica, a deeper title bar, controls filling the corner |

```
@theme            # what is on offer, and what you are wearing
@theme fluent     # wear one
```

There is a picker in the world window's bar too, and it sends that same
command — one path for the change however it was asked for. The choice is kept
on the character rather than the browser, so it follows you to another machine.

Windows have a title bar, a close, resize from any corner, and a front-window
state so you can see which one you are typing at. There is no minimise: with
nowhere to find a window again, putting one away and closing it were the same
act wearing two buttons. They drag by
their whole surface rather than only the bar: the panel, its bar and the
padding of its body will move a window, while a paragraph, a list item or a
button will not. The world window and the map move too, by their bars.

Double-clicking a title bar fills the desktop and doubling again puts the
window back; dragging one to the left or right edge takes half the screen, and
to the top, all of it. An outline shows where it would land before it lands.
Filling stops at the taskbar, which is the floor and the one thing that can
always be reached.

**A pinned world window is one size for everybody.** It runs from the column
of icons on the left to the edge of the screen, and from seven pixels under
the map down to the input, and nothing about that is anybody's to change: the
grip is not shown while it is pinned, and a size saved on the character is
read past. Unpinning is how you get a window you can size — it lets go where
it stood, at the size it had, and from then on the grip at its top-left and
the three other corners are all live. Pinning it again puts it back to the one
size, and the size you dragged waits for the next time you unpin it. It was
not always so: a pinned window used to take the height somebody had dragged,
and a height dragged on one screen and carried to another on the character is
how one came to be found lying over half the map.

Windows come back where they were left, at the size they were made. Icons have
been remembered since the beginning and windows never were, so a desktop
somebody had arranged came back arranged except for the part they had spent the
most effort on. A window that has never been placed still cascades, and one
remembered on a wider screen is pulled back onto a narrower one rather than
opening where it cannot be reached.

Icons can be dragged anywhere on the desktop, and they always sit on a grid:
while one is carried it moves from slot to slot rather than following the
pointer exactly, and it is put down in the slot it is showing. It never lands on
another icon — dropped on one, it goes to the nearest free slot beside it, and
the space an icon takes is its own square on the grid. Its name is not part of
it: a placed icon is one slot wide whatever it is called, with a long name
wrapping to two lines inside its slot and the whole of it in the tooltip. The
shortcut bar and the map count as taken. The grid's first row is the top of the desktop, level with
the icon column. The world keeps to the
same rule for every placement it is sent, so two people letting go in the same
place at once still end up side by side.

The grid's first row used to be 90 pixels down, so nothing could go in the top
row, and the first icon placed in a room moved the whole column down a row.
When a world made before the change starts, every icon that had been placed is
moved up by the same 75 pixels, once, so arrangements keep their shape. The
master room's `_GRID_TOP` records that it has been done. Right-clicking the desktop offers four
ways to tidy them — alphabetically, by arrival, snapped to a grid, or back to
the default order.

Right-clicking a thing you may destroy also offers **Delete**: on the desktop,
on the shortcut bar, or inside an open folder. It asks first, since there is no
getting it back, and then runs `@destroy` on it by number, so the rules are the
command's — your profile has to allow `@destroy` and you have to control the
thing — and the result is said in the log. Anything inside it is put down where
it was. Characters are never offered; destroying one is typed out at the
command line or not at all.

**Where things sit is the room's, not yours.** A position lives on the object,
so two people standing in one room see the same desktop and tidying it tidies
it for both. Anybody present may move things: where a lamp sits on a screen is
not the same kind of claim as what the lamp *is*, which is still guarded
everywhere it was — and a room that could only be tidied by whoever owns each
thing in it could not really be tidied at all.

Which *order* you like to read a room in stays yours, as do your windows: a
window is something you opened, and two people looking at one lamp are looking
at two windows. The order is a choice from a list the server keeps — the same
bargain as a theme — so the room arrives already in it rather than being sorted
again in every browser looking at it.

Where something *newly arrived* goes is worked out the same side of the socket
as the arrangement it has to fit into: the first free slot, measured against
what each icon actually covers rather than which slot it is nearest. It used to
be worked out in the page, drawn there, and told to the room afterwards, which
meant an icon appeared in the column and moved a moment later. The one thing a
browser knows that the world cannot is how big its window is, so it says, once
and again when it changes.

Positions are shared and screens are not, so one is pulled onto the screen it
is being drawn on — a thing at the edge of a wide window would be off the side
of a narrow one, and an icon nobody can see is an icon nobody can drag back.
That half stays in the page and has to: it is about this window, this moment,
and it deliberately tells nobody, so the narrowest screen in the room cannot
rewrite the arrangement for everyone. A sweep every two minutes brings back
anything that has ended up outside anyway, which a window made smaller can
still manage.

There is a little motion — a window arriving and leaving, and one travelling to
the half of the screen it was thrown at — and all of it is inside
`@media (prefers-reduced-motion: no-preference)`. The default is stillness, and
movement is added for anyone who has not asked for less, rather than the other
way round: somebody who has asked gets the page exactly as it was.

A theme is a copy of the token block at the top of `web/desktop.css` and
nothing else, so adding a sixth is a block of colours rather than a change to
any rule. A test reads the stylesheet and fails if any theme has left a token
out, because a half-defined theme does not look broken in an obvious way — it
looks wrong in one corner.

## What a window shows

Every object carries a `VIEW`, and it decides what opening the object does:

| | |
|---|---|
| `auto` | work it out — a picture if it has one, a folder if it holds things, else properties |
| `properties` | its settings, editable if it is yours |
| `folder` | what is inside it, as icons |
| `list` | what is inside it, as names |
| `picture` | the picture and nothing else |
| `note` | its `TEXT` as a readable page — a sign, a book, a letter, a list |
| `gallery` | what is inside it, as large thumbnails |
| `script` | whatever its own `on double_click` opens |

A window showing anything other than properties has a control in its title bar
that opens them, which is the only way to reach the settings of an object that
answers its own clicks.

Your own window also offers to change your password.

### Writing on a note

A note is written in the window that shows it, and the window holds nothing
but the writing — no buttons, no fields. Whoever controls the note clicks
anywhere in it and types, as in any editor:

- **Enter** starts a new line, splitting the line it is pressed in.
- **Backspace** at the start of a line joins it to the line above, and on an
  empty line takes the line away. **Delete** at the end of a line brings the
  next one up.
- The **arrow keys** move from line to line, and **Escape** puts a line back as
  it was. Moving away from a line keeps what was typed in it.
- **Right-clicking** a line offers **Delete line**.
- The **☑** in the window's title bar turns the checkmarks on and off.

The window is the size of what is written on it, up to three quarters of the
screen either way; past that, it scrolls.

Two settings, both off until you turn them on — the checkmarks from the title
bar, or either from the note's settings (right-click it, **Properties**) or
with `@set <note>/CHECKMARKS=yes`:

- **`CHECKMARKS`** puts a box beside each line. Ticking one does nothing but
  stay ticked: it is a list, and the tick is saved, kept in the text as `[x]`
  at the start of its line, so it moves with its line and reads the same at a
  terminal. Only somebody who controls the note may tick it.
- **`GUEST_ADD`** leaves a blank line at the foot of the note. Anybody, guests
  included, clicks there — or anywhere under the writing — types, and presses
  Enter to add what they typed as a line, with a fresh blank line under it.
  They cannot change, tick or remove anything above it, and what they have
  typed but not yet entered stays in the blank line rather than being added on
  its own when they click elsewhere. A line they add is one line of at most 500
  characters, and a note stops taking their additions at 64 KB; whoever
  controls the note is held to neither.

Everybody with the note open sees a change as it is made, and whatever
somebody is in the middle of typing stays where it is while other people's
changes arrive around it. Every change is to one line, or to two being joined,
and names them by where they are and what they said: a change aimed at a line
somebody else has changed or moved meanwhile is refused, with the note shown
as it now is, rather than landing on whatever is there instead. Adding at the
foot never gets in the way of a change further up.

A new note starts empty. Until anything is written on it, a note shows its
description instead, unless that is the *You see nothing special* every new
thing is given.

## Naming a thing at the prompt

Three degrees, tried in order, and the first that finds anything is the answer:

| typed | reaches |
|---|---|
| `shadow` | a thing called **Shadow** |
| `shadow` | a **shadowbox**, when nothing is called `shadow` |
| `shadow` | a **theshadow**, when nothing is called that either |

The whole of a name or an alias, then the start of any word in one, then
anywhere inside one. The third degree was not there and a thing called
`theshadow` was the result: one word, starting with `the`, so no part of its
own name would reach it and `drop shadow` did nothing.

Order matters more than the third degree does. Something called exactly what
you typed beats something that merely begins with it, which beats something
that merely contains it — so adding "anywhere inside" at the end takes nothing
away from the two stricter questions asked before it. The degrees do not
overlap, either: a name is placed at the nearest degree it reaches and at no
other, which is what stops a `shadowbox` in the room being chosen over two
things called `shadow` in your hands. Two of those are a tie, and a tie is
something you settle by saying more — or by saying `#17`, which is never a tie
and is the way out of one.

Nearness of name is asked before nearness of place. A thing actually called
`lamp` on the floor beats a `Brass Lamp` in your hands, or a name typed in full
would lose to one that merely happened to be closer to hand.

## Renaming

The properties window opens with the object's name in a field, for anyone who
may change the object — the same permission that decides whether any other
setting is editable. It sends `@name`, so a rename from the window and a rename
typed at the prompt are the same act, refused in the same places: a player name
already taken is still refused, and an exit on the compass still keeps the
aliases it must answer to.

Aliases ride along with it. `@name` takes a name and its other names together
and omitting them clears them, so the window sends back the ones the object
already had — otherwise correcting a typo would silently cost a lamp every word
it answered to but one.

## Moving things by dragging them

Open a folder — anything with `VIEW` set to `folder` — and drag an icon onto
its window, and the thing goes inside it. The window outlines itself while the
pointer is over it, so where it would land is visible before it lands.

Both ends are checked, and they are different questions. Moving a thing away
from where it is is a change to *that thing*, so its owner's permission is
needed; putting it somewhere is a change to *that place*, so its owner's is
too. Somebody who may do one and not the other may not do this, which is what
makes a folder somebody's own rather than a hole anybody can post things into.

A person is not luggage and a room does not go in a box, whatever the
permissions say. Nothing can be put inside itself or inside something it
already contains.

## Going inside things

```
enter <thing>     # anything you control, or anything set ENTER_OK
leave
```

You stay where you were when you disconnect, and the desktop comes with you:
the container is drawn as the place you are standing, its picture becomes the
backdrop, and the map keeps showing the room the container is in.

## Pictures

Drag an image from your desktop onto an icon in the browser and it becomes that
object's picture. Double-click a room on the map and drop one on the window that
opens, and it becomes that room's background. Nothing is stored as it arrived: every upload is decoded to
pixels and written out again, which strips EXIF — including where a photograph
was taken — and makes anything hidden in the file inert.

A picture somebody uploads is **blurred until an administrator approves it**,
and the blur is a different, smaller file with the detail genuinely thrown away
rather than a filter the page applies. Anyone can undo a filter with the
developer tools; nobody can sharpen back detail that was never sent.

**To upload: drag an image file from your desktop onto the thing in the
browser** — onto its icon, or onto a window you already have open for it. There
is no command; a picture is a file, and dragging it is how a file gets to a
server.

What you may drop it on is what you *control*: yourself, and anything you made.
An ordinary character can dress their own icon and anything they `@create`d. A
room's background needs the room to be yours, so ordinary players cannot
redecorate somebody else's hall.

(`@picture <object>=<path>` is a different thing: it points an object at an
image the server already has, such as one under `/assets`. It uploads nothing.)

Everyone except guests may upload. A person may have **two pictures waiting for
approval at a time**; getting one approved, or having one removed, frees a
place. Administrators have no limit.

```
@pending              # what is waiting
@approve <object>     # let everyone see it
@reject <object>      # destroy it — the object stays, the picture goes
```

### Showing a picture to the room

**Drop an image on the text window** and it is shown to everybody in the room
rather than hung on anything. It goes on each of their bells, where a
double-click opens it in the same picture window as any other. The room also
gets a line with an address, for anybody at a terminal:

```
Ada shares a picture (http://mud.example.org:4201/shared/57/3f9c…).
```

The host in that address is the master room's `Hostname` attribute
(`@set #0/Hostname=mud.example.org`), and the port is this server's. Without a
`Hostname` the line has no address. The address needs no login, because
somebody at a terminal has none; the long token in it is what stands in for
one.

It is blurred until it is approved, like any upload, and counts towards the same
two-at-a-time limit. It lasts for as long as the **connections** it was shown
to: it goes when the last one that was in the room at the time has closed.
Logging in a second time does not keep it, because that second connection was
never shown it. Opening it from the bell stops it counting as new, but leaves it
on the list until it goes. `@reject` on one removes it everywhere at once.

The bytes live in the database, keyed by their own SHA-256, with objects holding
only the hash. That is not a detail: the change log records the whole before and
after value of every attribute write, so a photograph pasted into an attribute
would be copied into the log twice on every edit, into every snapshot, and down
the standby feed. A hash costs 64 bytes. Uploads are kept at 1024px (1440 for a
room's background), with a 200px thumbnail. The server accepts 2 MB and 24
megapixels; a picture larger than that is **scaled down by the browser before
it is sent** rather than refused, which costs nothing in the stored result
since the server was going to scale it anyway. The page is told the limits when
it connects, so it can never disagree with the server about them.

**Animated GIFs stay animated**, in the picture's window and on its icon. A
room's background is kept still whatever it came as, because something moving
behind everything all the time is tiring. An animation is rebuilt like any
other picture: every frame is decoded and written into a new GIF with the
timing it had, so comments and anything hidden in the file are gone. Only the
part of each frame that changed is stored, so the result is usually no larger
than what was uploaded. Frames are shrunk to fit 480 pixels, by nearest
neighbour rather than smoothed. Smoothing turns a frame's 256 colours into
thousands, which then have to be crushed back down slowly and lossily; in a
measured 300-frame upload, nearest neighbour took 3.4 s against 8 s and made a
file less than half the size.

Limits: 8 MB and 300 frames, each frame within the pixel limit, and not too
much of both at once (roughly 300 frames of 700 × 700). The browser never
shrinks a GIF itself, since a canvas keeps only one frame; one over 8 MB is
refused before it is sent. The blur shown until approval is still, since a
blur that moved would give away some of what it hides. An icon whose animation
would pass 1 MB stays still. An animation is described (`@caption`) from its
first frame.

## Connect Four

A game for two in room 2, written in GOMTalk like anything anybody else would
build. Double-click it, pick somebody who is in the room, and they get a window
asking whether they want to play. Then **press the square you mean** — or the
number under its column — and a disc falls down it. Under the board the window
says who is red and who is blue, and whose turn it is — "Your turn." to the one
who has to move. The title is the game's name and nothing else. The winning
four are ringed.

It looks like the game: round red and blue pieces on a yellow board, with the
empty squares showing through as holes. Every part of that is the script's
doing rather than the page's — `shape "round"`, `ground "yellow"` and
`colour "red"` are panel verbs anybody can use.

**Restart** asks who to play next without ending what is going on: the offer is
kept apart from the game, so a challenge that is declined costs nobody their
board, and accepting one is the moment the old game ends.

A challenge that is never answered is nobody's dead end. Closing the window is
not an answer, so the person who was asked can double-click the game to be
asked again; the person who asked can challenge again, which withdraws the
first and says so; and a challenge to or from somebody who has gone is in
nobody's way. A window left open on a challenge that has since been withdrawn
says so rather than starting a game between nobody.

From a terminal it plays the same, with four words:

```
challenge Ada      # ask somebody in the room, or withdraw and ask again
accept             # answer one
decline            # refuse one — or withdraw your own
play 4             # drop a disc down column four
```

Those work because an object may answer words nobody built in answers to: a
script with an `on command_play` handler is offered `play` typed by anyone who
can reach it.

Which is three places: the room you are standing in, what you are carrying, and
the master room — because that is what "global" means here. `@global` is
implemented by moving a thing there, and the page draws the master room's
contents on everybody's shortcut bar from every room, so a thing on the bar is
on your screen wherever you stand and answers you wherever you stand. It also
descends into containers, three steps deep, because a game put away in a folder
is still a game: the scan used to be one level, so a game standing in the open
was heard and the same game tidied away was not. Only what the builtins did not take, so nothing can take `say` or
`look` away from anybody, and only under that prefix, so a handler for
something the world *does* to an object — `arrive`, `double_click` — does not
quietly become a word people can type.

The board is drawn two ways, and which one reaches you is what you said by the
way you answered: typing `accept` is an answer from a prompt, so the board comes
back in words; pressing **Accept** is an answer from the desktop, so it comes
back in a window. It is settled per player rather than per game and it holds for
the rest of the game, so a telnet client and a browser can play each other, each
shown the same board the way they asked for it. Anybody else standing in the
room is told it as well, because being told is how you follow a game you are not
in.

The challenge is the one thing that goes out both ways at once. Which way
somebody wants to be shown the game is only knowable from the way they answer
it, so the question arrives as a window *and* as the two words that answer it
without one.

In words it is the same board:

```
    ---------------    -----------------------------------
   | | | | | | | | |  |           Connect Four            |
   | | | | | | | | |  |                                   |
   | | | | | | | | |  |  O: Ada                           |
   | | | | |X| | | |  |  X: Bob                           |
   | |O| |O|O| | | |  |                                   |
   | |O|X|X|O| | | |  |  *** Bob won the game! ***        |
   | |X|X|O|X| | | |  |                                   |
   |X|O|X|X|O| |O|X|  |                                   |
    ---------------    -----------------------------------
    1 2 3 4 5 6 7 8
```

The four that won it are marked in the words as well as ringed in the window
— `%xi` around each piece, which the server turns into inverse video on the
way out. Inverse rather than a colour, because the pieces are already red and
blue; and a code rather than a bracket or a star, because a code takes no room
on the screen and the board has to go on lining up under its numbers.

It is not special, and that is the point of it. The board is sixty-four cells
in one of its own attributes, it draws itself with the same `panel` verbs the
Approval Gallery uses, it announces itself to the room with `emit`, and it tells
each person the board with `tell`. `@program "Connect Four"` prints the whole
thing; somebody who wants a different game can read this one and write theirs.

What was added to make it possible is general, and none of it is about this
game:

* `columns 8` lays a panel's items out a fixed number to a row, rather than as
  many as fit. A gallery of pictures wants as many as fit; a board is eight
  columns however wide the window is, or it is not a board.
* `highlight` marks an item as standing out — by key, or by the number of the
  thing added. What "important" means is the script's business — the winning
  four, the row that just changed, the one that failed — and the page only
  knows to make it obvious.
* `shape "round"` draws a panel's items as circles rather than boxes: a
  counter, a token, a piece — a thing you would pick up. It is said once for
  the panel, because it is a statement about the kind of window.
* `colour "red"` paints the thing just added, and `colour 12 "red"` the
  twelfth — the same two ways of naming one that `highlight` takes, and for
  the same reason: a board's keys are shared on purpose, so counting is the
  only way to say "that one".
* `ground "yellow"` paints behind the items, which is the part of the window
  above the rule the buttons sit under. The buttons keep the window's own
  ground, being the window's furniture rather than the script's picture.
* A panel shown again keeps the window it was already in. A script that wants
  to change one thing about its panel has to describe the whole panel and show
  it, because that is the only way GOMTalk has of saying anything about a
  window — so the page keeps the frame and replaces what is inside it. Without
  that, every move of a game and every key of a sum removed the window and made
  another, which replays the fade every window opens with: the calculator
  appeared to vanish and come back sixteen times a sum. A redraw does not raise
  the window either, because a redraw is not an opening.
* A panel with nothing to choose from answers a **single click on an item**.
  With no selection to make, a click has only one thing it could mean, and a
  board is a panel you press.

Colours are **named**, and the names are the whole list: red, orange, yellow,
green, blue, purple, pink, brown, grey, black and white. A script says `red`
and the page decides what red is, which is what lets it be a red that reads on
the dark theme as well as the light one — and it means nothing a script writes
ever reaches a stylesheet. A coloured piece wears its label as its *name*
rather than across its face, so a counter is a counter and a player who cannot
tell red from yellow is still told which is which.

## Chess

A game of chess for two, written in GOMTalk like Connect Four and seeded
beside it (`src/db/scripts/chess.gom`). Double-click it, pick somebody who is
here, and they get to accept or decline; whoever challenges plays white. The
board comes back in a window for anyone who answered with a button and in
words for anyone who answered by typing, and black sees it from black's side
either way.

In the window one click picks up a piece — the square goes orange and every
square it may legally go to is ringed — and a second click puts it down. The
last move is shown in yellow, a king in check is ringed, and the lines under
the board say who is white and who is black, whose turn it is, check, a draw on
offer and how the game ended. A pawn reaching the far rank asks what to become
with four buttons. *Resign* asks a second time before it is taken; *Offer draw* stands
until the other side answers or moves. Anybody else in the room may
double-click the board while a game is on and get a board of their own that
follows the game, with *Stop watching* to let it go. Typed, every word starts
with `chess`, so nothing here answers a word meant for the games beside it:

```
chess <name>          challenge somebody here      chess accept / decline
chess move e2e4       move (e7e8q to promote)      chess legal e2   where a piece may go
chess board           the board again              chess moves      the game so far
chess resign          give up (then "chess resign yes")
chess draw            offer a draw, or accept one  chess watch / unwatch / help
```

The rules are the whole of the rules: castling (with every condition),
capture in passing, promotion, check, checkmate, stalemate, fifty moves
without a capture or a pawn move, and bare kings or a lone bishop or knight.
Threefold repetition is not counted. Pieces are numbers in a hundred-word
`BOARD` with a border, because every GOMTalk comparison ignores case and
there is no way to cut a string; every rule is a function over that board,
and a move is one rebuild of it. Finding checkmate — every move of the side
to move tried against the attack on its king — takes about sixty
milliseconds on a release build.

It was checked three ways: the hub tests play the rules from set positions
through the real script; the Opera Game (Morphy, 1858) was typed in full
against a running server; and a few hundred random plies were compared
square by square with an independent move generator.

The seeder knows a copy somebody uploaded by hand — the script's first line
says `-- gom:chess` — and adopts it rather than seeding a twin.

## Calculator

It sits wherever Connect Four sits — the same room in a new world, and whatever
somebody made to keep such things in once they have tidied. A calculator that
turned up in the lobby on its own would be a thing they had to put away again.

Double-click it and a keypad opens: sixteen keys four to a row on a black
ground, the digits blue, the four operators orange, equals green, and **Clear**
below them as the one key drawn as something to be careful with. Above them is
the read-out, which says `12 +` while it waits for the other number, `12 + 3`
once you give it one, and `15` when you press equals.

Operators chain. Pressing `+` while another sum is pending works that one out
first, so 2 + 3 + 4 comes to 9 rather than to 7. Dividing by nothing says so and
keeps going. A third comes out as 0.3333333333 rather than as sixteen digits.

From a terminal, where there is no window to press, it takes three words:

```
calc 12 * 8        # 12 * 8 = 96
calc 1 / 3         # 1 / 3 = 0.3333333333
```

Like Connect Four it is a script anybody could have written, and `@program
Calculator` prints the whole of it. What the language gained for it was one
builtin: `round(n)` and `round(n, places)`. Nothing else could shorten a number
— there is no floor, no modulo, no way to cut a string — and a keypad that
answers a third with 0.3333333333333333 is being honest and unreadable at the
same time.

The colours are the script's doing rather than the page's, and they are the
reason the keys are panel *items* and not buttons: a button is either ordinary
or dangerous, while an item can be any of the eleven named colours. Clear is
the exception and stays a button, because `danger` is exactly what it is.

Two things were added to panels for it, and neither is about calculators:

* `display "12 + 3"` is a **read-out** above the items: what the panel says
  now, as against the title, which says what it is. A score, a clock, a tally
  and a total all want the same line — and a title is the one part of a window
  nobody reads for a number, and the one part that is not there at all when the
  window is behind another.
* `status "Your turn."` adds a line **under** the items, above the buttons —
  up to four, one per `status`, and an empty one is nothing. It is where a game
  says who is playing and whose turn it is. Not the title: a title is one line,
  cut short to fit the bar, and "Ada (black) to play" lost its end there. The
  lines wrap to the width of what is above them and never widen the window, so
  a long name goes onto a second line rather than off the edge.
* `across "a b c d e f g h"` and `down "8 7 6 5 4 3 2 1"` are a board's
  **coordinates**: labels along the bottom edge, one to a column, and down the
  left edge, one to a row. They sit in a narrow strip of their own, so the
  squares keep their size and the labels stay small enough not to be taken for
  pieces. The script says what they read, because only it knows which way
  round the board is: black's chess board runs h to a, Othello's row 1 is at
  the top, and Connect Four's columns are numbers with no rows at all. A label
  is a letter or a number — three characters at most.
* `tally "black" 12 "Ada"` puts a **piece** in a row under the items: the
  colour of the ones on the board, the count written on it and the name beside
  it, in the order it is read. `tally "red" "Ada"` is a bare piece, for a game
  with nothing to count. Up to eight. Othello's "Black: Ada 2 · White: Bob 2"
  was a sentence where a player wanted a glance, and this is the glance.
* A coloured **square** now wears its label on its face. It used to be that
  anything coloured hid its label and kept it as a name, which is right for a
  counter — a disc with a letter printed across it is not a disc — and wrong
  for every square: a keypad came out as sixteen blank tiles, each knowing
  perfectly well that it was a 7. `shape` decides it now, so Connect Four's
  pieces are unchanged and anything square says what it is.

## Two small applications

Two objects sit in the master room and are on everybody's shortcut bar:

| | |
|---|---|
| **Picture Editor** | choose one of your pictures, then drag to move and wheel or slide to zoom |

Zoom is a percentage of the size that just fills the frame, and it goes both
ways: 100 fills it, 200 shows half the picture at twice the size, and 50 draws
the picture at half size so all of it shows with room around it. Nothing is cut
from or added to the picture itself — the framing is `background-size` and
`background-position`, so any of it can be undone.

Framing applies where a picture *stands in* for something: an icon, a
thumbnail, the shortcut bar, a room's background. **Opening the picture itself
ignores it** and shows the whole thing, because that is the one place somebody
has asked to see the picture rather than a crop of it.
| **Script Editor** | GOMTalk with colour, line numbers, and the compiler's errors on the line they happened |

Each is an ordinary object with a two-line script, and that is worth saying
plainly:

```
on double_click
  edit "picture" of the actor
end double_click
```

That is the whole application. The **widget** is part of the page and has to
be — a script gets ten statements per tick and a drag fires sixty events a
second — so what a script does is name an editor and say what to open it on.
A new editor later is a name in `EDITORS` and a case in one switch.

Both are reachable without the applications too: the picture at the top of a
properties window opens the first when the object is yours, and a button beside
any `SCRIPT` box opens the second.

The script editor's colours come from the server's own lexer, so they cannot
drift from what actually compiles — and because the lexer needs no world, the
**gate** answers for it and colour keeps working while `@reload` is replacing
the world underneath you.

## The media window

An object is a jukebox because its `VIEW` says `media`, and nothing else — set
the same attribute on a shoebox and you have a jukebox in a shoebox. Its `TEXT`
is the playlist, one web address to a line, and things dropped into it are
entries too. A link pasted out of a terminal, with a backslash before each `?`
and `&`, is read as the link that was meant; the text itself is left as it was
written. A room plays one thing at a time, so starting something replaces
whatever the room had, and everybody standing there hears it at the same
moment.

Anything with a picture plays in a box that lives **outside** the desktop and is
positioned over a hole in the media window. Not inside it: re-parenting an
iframe reloads it, so a picture that moved house when a window opened would
start the track again, and every window is torn down on a desktop swap. The
cost is that the two are kept in step by hand, and that is where a reported bug
lived — the box is one screen shared by every media window, and pausing their
player leaves the frame of whatever it last showed. Asked only whether the
player *existed*, a second jukebox opened while the first was playing got the
first one's video in its window, and its own poster was suppressed to make room
for it. The question is now what the screen is actually holding.

With nothing started, a window shows a **still** of what would play first.
YouTube publishes one for every video at a plain address, which is a great deal
less than their player — a script, a frame, and an ongoing conversation with
their servers for somebody who has done nothing but open a window.

**And a media object wears that still as its icon**, after `ICON` and
`PICTURE`, so something you dropped a video into looks like the video rather
than like a letter in a box. Worth knowing what it costs: that still is fetched
from Google, and where the window's poster told them which video somebody was
looking at, an icon tells them which videos are in a room anybody is standing
in. An owner who would rather not can set an `ICON`, which wins. The approval
queue is left out of this on purpose — it is a player whose playlist is
everything waiting to be judged, so it would wear whichever video happened to
be at the front of a queue.

### Radio

The media window can play internet radio to everyone in the room. Anyone who
may change what a player plays — the same Write that lets them edit its
playlist — finds a **Music search** in the player's properties (the gear on
its title bar), just above the `TEXT` it writes into: type a name or a kind of
music, and it lists real stations with their codec and bitrate; **Add** puts
one in the playlist, the properties redraw to show the new line, and pressing
play fills the room.

Because radio is *live*, everyone in the room hears the same moment with no
effort to keep them in step — tuning in is joining at the live edge. There is
no seeking, and the window says **LIVE** with the station's name rather than a
clock.

Stations come from [Radio Browser](https://www.radio-browser.info), a free
community directory that asks for no account or key. The **server itself**
fetches each station and relays it to the room at an address of its own, which
buys three things: an `http://` station plays on the `https://` desktop
(no mixed-content block), the station sees one listener — the server — however
many are in the room, and nobody's address but the server's reaches the
station. The gate holds one connection per room and fans it out; walking out
of the room ends the music, even on a page already playing.

What the relay will fetch is guarded, because the addresses come from players:
only `http`/`https`, never a private or loopback address (unless
`radio.allow_private` is on, for an Icecast of your own on the LAN), the
resolved address is pinned so a name cannot answer one thing to the check and
another to the fetch, and redirects are followed by hand and re-checked. A
station that speaks the old Shoutcast `ICY 200 OK` instead of HTTP cannot be
relayed; the search favours ones that can. It is all in **Admin → Server
Settings → Radio**: whether radio works at all, the directory, how many rooms
may be on the air at once, and the private-address switch.

### The list

With more than one entry, the window shows the playlist in a box of its own,
which scrolls once there are more entries than it has room for; a player with
one entry shows no list. A station or a stored file is listed by its name and
a link by its address (never by the end of it — that is "watch" for every
YouTube link).

**One entry is highlighted, and the controls work that one.** Click an entry
to highlight it. While the room is playing the player, that plays it; while
paused, it waits at its own beginning for play, so the handle is about it;
while stopped, it is what play will start, and *Previous* and *Next* walk the
highlight without starting anything. Whatever the room plays is the highlighted
entry, whoever started it. Stopping leaves the highlight where it was, and the
window opens on the last entry highlighted — remembered by the browser, so a
reload keeps it too. Double-click or Enter plays an entry straight away, and
the arrow keys move along the list.

Taking something out is the same window: whoever may change the player sees a
small **×** box on every entry written in its text — stations and links; a
stored copy is a thing of its own — when there is more than one. It asks
*Are you sure you want to delete …?* first. The comment lines and blank lines in
the text stay where they were, whatever was playing goes on playing unless it
was the one taken out, and an open properties window redraws to show the text
without it. This works with the radio switched off: it is editing the list.

### Arriving where something is playing

Whatever a room is playing is played to everyone who arrives in it, however
they arrive: logging in, a page that reconnected or reloaded, walking in,
being teleported in by somebody else, being moved by a script, or being sent
to a refuge when the room they stood in was destroyed. Walking tells on the
way; everything else is caught by a sweep after every command that compares
where each connected person is with where they were, so every way of
arriving ends in the same place — told what is playing, and admitted to the
room's radio relay. Leaving is the mirror: a hush, and the relay cut off.

A terminal cannot play it but is told: *Playing here on Jukebox: Test FM
(radio)*, on logging in and on arriving.

A browser will not start sound on a page nobody has touched yet. When it
refuses, the media window is raised with *Press play, or click anywhere, to
listen*, and the next press or key anywhere on the page — the gesture the
browser was waiting for — starts what the room is playing.

What each room is playing is written on the room, as `_PLAYING`, whenever it
changes — play, pause, seek, skip, stop — and read back when a world starts,
so `@reload` (which keeps everybody connected) carries on where it was: the
pages hear a moment's gap while the relay is re-made, and somebody who logs
in afterwards hears the room. After a full restart a station comes back on
too, since it is live whenever it is heard; a song that was playing more
than an hour ago is left ended rather than started again.

### A copy of what YouTube will not play

Some videos play only on YouTube's own site. Their owners have told YouTube
to refuse every embedded player, and the media window is one, so all it can
do is say so: *YouTube will not let that one play outside its own site.*

With `[download] command` naming [yt-dlp](https://github.com/yt-dlp/yt-dlp),
the window also offers **Get a copy** beside that line. The server fetches the
video and adds it to the player as a track of its own, and the copy then plays
from this server like a file somebody dropped in. Over telnet the same thing is
`@download <media player>=<YouTube link>`. Off as it ships: with no command
named, the button never appears and the command says why.

**Downloading from YouTube is against YouTube's terms of service.** Whether to
switch this on is the operator's decision.

**Sound, or the video with its sound.** `[download] keep` is the server's
choice, `audio` unless you change it. A player can choose for itself with its
`DOWNLOAD` attribute: `default` (follow the server), `audio` or `video`. So a
television in the lounge can keep pictures while the jukebox in the bar keeps
only sound: `@set tv/DOWNLOAD=video`. Sound is AAC in an M4A file and video is
H.264 and AAC in an MP4, no taller than `max_height`, because those play in
every browser, Safari included, without converting anything.

**The copy is a track like any other.** It belongs to whoever asked. It waits
for approval in Media Approval unless a moderator asked, and it counts against
the same `pending_sounds_per_player` limit as an upload, as do copies still on
their way. It is held to the same size limits as an upload
(`web.max_upload_audio_bytes`, `web.max_upload_video_bytes`) and to
`max_minutes`. It is named after the video's title, and tracks that were
dropped in or fetched now show their names in the list. The YouTube link stays
in the playlist beside the copy, and from then on it plays as the copy: pressing
play on it, picking it in the list, or reaching it in the playlist all play the
copy instead. The copy is listed straight after its link, so when it finishes
the playlist carries on with whatever followed the link. If YouTube's refusal
is still on screen when the copy arrives, the button becomes **Play the copy**,
and a copy still waiting for approval is said to be. A player never holds two
copies of one video, and asking again is refused.

**Who is offered it:** somebody who controls the player and may upload (`@upload`
and `@download`, which every built-in profile but guest has). It is not offered
for a video YouTube says is private or gone, since there is no copy of that
either. Whether you may add to a player is told to your window alone when it
opens, because the list everybody in the room sees is the same for all of them.
How the copy is going (started, in, or the reason it failed) is shown in the
window and said in the text, since on a phone the text is another tab.

**What reaches yt-dlp.** Only the video's id, made back into
`https://www.youtube.com/watch?v=<id>` and placed after `--`. Nothing anybody
types can become a flag, a playlist or another site. The arguments are passed
directly and never through a shell, and `--ignore-config` keeps a config file
in the server's home directory from changing what comes out. One copy is made
at a time, from a queue of four, and a full queue refuses rather than joining
the end. Each copy is made in a folder of its own under `data/scratch/` that is
removed afterwards. yt-dlp starts ffmpeg, so it runs as the first process of a
group of its own, and the whole group is killed when `timeout_secs` runs out or
when the world is replaced by `@reload`. Nothing is left running for nobody.

**Setting it up.** Install yt-dlp. Its standalone build updates itself with
`yt-dlp -U`, and keeping it current matters: YouTube changes often, and an old
copy stops working. Install ffmpeg as well: video needs it to join the picture
to the sound, and without it a video copy is the small ready-made kind, about
360 lines tall. Recent yt-dlp also needs a JavaScript runtime such as
[Deno](https://deno.com) to read YouTube. At start the log says which version of
yt-dlp it found and whether ffmpeg is there. If YouTube starts asking the server
to sign in ("confirm you're not a bot"), `extra_args = ["--cookies",
"/path/cookies.txt"]` passes a browser's cookies along.

## Sending a file to somebody
## Sending a file to somebody

Drop a file from your own machine on somebody's face in the title bar, and it
goes to them — but not straight away, and not at all unless it passes a virus
checker first. Off as it ships: with no `[transfer] command` set, faces do not
take files and the server refuses any that are sent anyway.

What happens, in order:

1. The file is kept under `data/transfers/`, and **only the sender** is told
   it is being checked. The person it is for hears nothing yet.
2. The checker reads it. Clean means exit status 0 *and* no line reporting a
   detection; anything else — found something, could not connect to `clamd`,
   ran out of time, would not start — is a refusal. The file is deleted and
   the sender is told why, with the name of what was found if something was.
   **The recipient never learns a refused file existed.**
3. A clean file is offered: a window with the name, the size, and Accept and
   Decline. A picture, a sound or a video also gets View. A picture is shown
   as a copy made again from its pixels, the same way every uploaded picture
   is, so nothing hidden in the file reaches the screen. A sound or a video is
   played as it arrived, under the type its first bytes say it is.
4. Accept downloads it. The download is **always** an attachment, typed
   `application/octet-stream`, with `nosniff` and a sandboxing CSP, so a
   browser cannot be talked into opening an HTML file as a page from this
   server. Only the recipient can fetch it; anybody else, including the sender,
   gets a 404 identical to one for an id that was never issued.
5. It stays to be downloaded again until it expires — a day by default — and
   is then deleted. Declining, or the sender taking it back, deletes it at once.

**Somebody on a terminal** has no window and no Accept button. They can be
sent a file only if the server knows its own web address — `web.public_url`,
say `https://gom.example.org:4201` — because what they are sent instead is a
line of text with a link in it. Opening the link in a browser downloads the
file and counts as accepting it. The link carries a random key of its own
(not the transfer's id), works for nobody else's transfer, lasts only as long
as the offer, and is said again if they log in again before taking it. With
no `public_url`, a file for somebody who is only on a terminal is refused
before it is sent, with the reason. Somebody on a page as well as a terminal is
offered it on the page, and the terminal gets a line saying so.

Rules: the recipient must be connected and **in the same room** when it is
sent (the faces are the people in your room, so that is what you can see).
Guests cannot send. One person may have three files checking or waiting at
once. The name the sender's machine gave the file is shown and used for the
download, with the path, control characters, quotes and the characters that
reverse text on screen (`invoice‮gpj.exe`) taken out.

Files are kept apart from the world's own blob store on purpose. That store is
swept of anything the world does not name, it keeps one copy of identical bytes
for everybody, and what it holds goes into the journal and the nightly
snapshot. Transfers are named by a random id, kept as one small JSON record
each beside their bytes, and survive `@reload` and restarts; one that was being
checked when the world went down is checked again when it comes back.

### Setting up ClamAV

```
sudo apt install clamav-daemon clamdscan
sudo systemctl enable --now clamav-freshclam clamav-daemon
```

Then, in `/etc/clamav/clamd.conf`, make its limits at least `max_bytes`, and
turn on the setting that makes a file it will not read count as a detection:

```
MaxFileSize 64M
MaxScanSize 256M
StreamMaxLength 64M
AlertExceedsMax yes
```

**`AlertExceedsMax` is the one that matters.** Without it, clamd skips a file
larger than its limits and reports it `OK`, and that is a clean bill for a file
nobody read. With it, the same file is reported as
`Heuristics.Limits.Exceeded… FOUND` and refused. `MaxScanSize` is larger than
the others because an archive is scanned as what it expands to.

Check it with the EICAR test file, which every scanner recognises and which is
harmless. It is not written out here, so that nothing on the machine this is
checked out on flags the README: copy the 68-character string from eicar.org
into `/tmp/eicar`, then

```
clamdscan --fdpass --no-summary /tmp/eicar; echo $?    # … FOUND, then 1
```

Adding this feature added routes to the gate and a new kind of message between
the gate and the world, so the build it arrived in needs a full restart, not
`@reload`.

## Messages

Letters for people who are not here. **Messages** is on everybody's shortcut
bar, and a red count on it says how many are unread. Write to anybody with a
character, connected or not: they are told the moment it arrives if they are
here, and told how many are waiting when they next log in. Right-click
somebody's icon for "Send a message".

A letter has a subject, a body and up to five files, 25 MB each and 50 MB in
all. Files are checked for viruses by the same checker as files sent between
people (`[transfer] command`), and a letter waits until its files have passed.
If one fails, the letter is not sent and the sender is told which file. With
no checker configured, letters still go; files do not. **Files are kept for two
weeks**, then removed; the letter stays, with a note at the end saying what
was removed and when.

To everybody holding a profile, write `@builder` (or any profile's name) in the
To line. Only somebody allowed `@wall` may. Guests have no mailbox. One person
may send 20 letters in ten minutes. A mailbox holds 500 letters; past that the
oldest letters already read go, never unread ones.

From a terminal:

```
@mail                          # your inbox; * marks unread
@mail 3                        # read one
@mail Ada, Bob=Tea/Four o'clock?   # send: names=subject/text
@mail/reply 3=Yes.             # answer one
@mail/delete 3
@mail/sent                     # what you have sent
```

A terminal sees a letter's files by name and is told to open the desktop to
download them.

Letters are kept as files under `data/mail/`, not in the world: the journal
records the whole of an attribute on every change, so a mailbox in one would
be copied into it twice for every letter. This build added two kinds of
message between the gate and the world, so it needs a full restart, not
`@reload`.

## Doom

There is a Doom in Limbo, beside the Media Player. Double-click it and start a
game, co-operative or deathmatch. Anybody else in the room who has the desktop
open gets the game's window straight away, watching whoever is playing. Up to
four people can press **Join** and play, and the rest watch whichever player
they pick. Walking out of the room takes you out of the game, and when the last
player leaves the game is over. Somebody at a terminal is told in words, since
a terminal cannot show a picture.

The game runs on the server, not in the browser. Each player has their own
copy of the game, `gom-doom`, and every copy is handed every player's moves
for every tic, which is how Doom's own network game kept four PCs in step.
Each copy draws what its own player sees, and each browser is sent that
picture 35 times a second.

**Sound.** The server sends no audio. Each copy reports the sounds its
player would hear: which of Doom's samples to play, how loud, and how far to
one side, all worked out by the engine from where that player is standing. The
browser plays those samples itself, fetching each from `/doom/sfx/<name>` the
first time it is needed, so a watcher hears the game from the eyes they are
watching through. A browser will not make a sound until the page has been
clicked, so click the picture first. **Sound on / Sound off** in the window
turns it off, and the setting is remembered. There is no music yet.

It needs the game data, which is not committed. The first time somebody starts
a game on a server without it, Freedoom (28 MB) is fetched into
`data/doom/freedoom2.wad`, checked against the hash it should have, and
everybody who tried is told when it is ready. To fetch it ahead of time:

```sh
cargo run --release --bin fetch-art -- --doom    # Freedoom, into data/doom/
```

Freedoom is BSD-licensed, and any Doom II IWAD works in its place (set
`doom.wad`). One named there is never fetched over; it is yours to put there. `cargo build --release` builds `gom-doom` next to `gom`, which is
where the server looks for it.

`gom-doom` is doomgeneric (GPL-2), vendored in `doom/c` with every change made
to it marked `[GOM]`. It is a separate program in its own package, and the
server talks to it over a pipe. None of it is linked into `gom`.

**Bandwidth.** A picture is about 25 KB once deflated, so a player or watcher
receives roughly 0.9 MB/s at the full 35 pictures a second. On a home network
that is nothing. Over the internet, what runs out is the server's upload: four
players and two watchers need about 5 MB/s. `doom.fps` lowers the rate (20
still plays well). A browser that cannot keep up is sent only the newest
picture, so it sees fewer pictures, not older ones, and nothing piles up on
the server.

This build changed the messages between the gate and the world, so it needs a
full restart, not `@reload`.

## Windows a script can open

When all a script has to do is *say* one thing, `alert` says it in a window
with an OK, rather than into the log where the next line of chat scrolls it
away:

```
on double_click
  alert the actor "The bell is cracked." "The Bell"
end double_click
```

The title is optional, and usually left out — most of these are refusals. A
terminal has nowhere to put a window, so it is told in words instead: one
script, written once, works in both places.

The same window is what the desktop uses for everything it refuses. A line
*typed* into the input box is answered in the log, where the answer belongs
beside the question; anything done with the mouse is answered in a window,
because nobody who has just dragged something is watching the log for the
result.

When there is a question to ask rather than something to say, a panel holds a
list and some buttons:

```
on double_click
  new panel "Approval Gallery"
  arrange "thumbnails"
  choose "many"
  put pending() into waiting
  repeat with i = 1 to words(waiting)
    add word(i, waiting)
  end repeat
  button "approve" "Approve"
  danger "reject" "Delete"
  show panel to the actor
end double_click

on panel_action pressed picked
  repeat with i = 1 to words(picked)
    approve word(i, picked)
  end repeat
end panel_action
```

The server says what is in a window; the page decides what that looks like.
The line between them is worth stating exactly, because it is not "data on one
side, drawing on the other": a *decision* belongs to the server even when its
answer is a word the page will print, and a *measurement* belongs to the page
even when the thing being measured came from the server. So the world decides
which tabs a window has, what order a room reads in, where a newly arrived icon
goes, what colour a piece is and how a timestamp reads; the page decides how
many faces fit across a bar, where a shared position lands on this particular
screen, and everything that has to answer a pointer before the next frame.

Neither knows anything about the other's business — which is why the Approval
Gallery is a script rather than a feature. It and the `Admin` shortcut that
holds it are two ordinary objects a fresh world is born with, and God can read,
change or throw them away like anything else.

Every panel gets a Cancel whether or not the script asked for one, because a
window somebody cannot back out of is a trap. A script may open a window on
whoever set it off, or on its own owner — otherwise any object in the world
could throw windows at strangers.

The `Admin` shortcut carries `VISIBLE_TO = @approve`, so it appears only on the
bars of people who can act on it. That is a general rule rather than a special
case: the same attribute would hide a builders' toolbox from players.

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

Scripts can also open windows (above), reach the network on a leash, and ask
another object to do something with `send "double_click" to the gallery`.

`@program Lamp = on arrive` adds a line; `@program Lamp` shows the script;
`@check Lamp` says whether it makes sense. There are no `/switches` anywhere,
and no reserved words — `put 1 into end` is a perfectly ordinary thing to
write, and a variable may be called `count`, `name`, or `repeat` without
anything being swallowed.

Scripts are **preemptively multitasked**. A profile carries a priority from 1 to
10: priority 1 is allowed a hundred statements per 100 ms tick, priority 10 a
tenth of that.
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

Somebody holds as many as you give them, one at a time or several at once:

```
@assign Ada = builder           give her one, keeping what she holds
@assign Ada = builder wizard    or several
@deassign Ada = guest           take one away, leaving the rest alone
```

`@assign` **adds**. It used to state the whole list, which read like a grant and
was a grant and a silent revocation: `@assign Ada=admin` followed by `@assign
Ada=wizard` left her holding wizard alone. Rights are a union everywhere else
here, so the command that adds to the union is the one that matches what a
profile is — and `@deassign` is how the other direction is said out loud.

Neither minds being told something twice. A profile named twice in one line, one
somebody already holds, or one they were never given is a person making sure
rather than a person making a mistake: nothing changes, and the answer is the
list either way. Both always say back what is held when they are done.

They are also the only way to sweep up a name left behind by `@delprofile`,
which does not go looking for the people holding it. Such a name grants nothing
— a profile that is not there cannot allow anything — and `@deassign` removes
it.

On the desktop the same two moves are a drag: a profile dragged from the
Profiles folder onto somebody's window is `@assign`, and dragged off their
window again is `@deassign`.

## Two processes, and restarting without dropping anybody

`gom` is a **gate**: it binds the port, terminates TLS, keeps the login cookies
and holds every connection. It starts a **world** — `gom world --gate
<socket>` — which holds the database, the journal and the scheduler. They talk
over a Unix socket in the data directory. You still type `gom`; the second
process is its business, not yours.

The split exists for one reason. A thread cannot be replaced with new machine
code and a process can, so the sockets live in the half that is never replaced:

```
@reload
```

God only, and one command rather than the two it used to be — `@reload` took
the certificate and `@restart` took the world, but replacing the world already
re-read the certificate on its way past, so one was a strict subset of the
other.

It says what is running and what it is about to load, asks for the TLS
certificate to be re-read, runs the binary now on disk with `--check` first,
and refuses the world half if that fails — a broken deploy is turned down while
there is still a world to turn it down, rather than discovered as a world that
does not come back. The certificate is still re-read when that happens, because
somebody with a broken build and an expired certificate needs the half that
works. Then the world saves, exits, and the gate starts the new one and
reintroduces everybody who was connected.

What it cannot replace is the gate, and it says so when the binary on disk has
moved on from the one the gate is running.

The same thing from outside is `SIGHUP`: `kill -HUP <pid>` of the gate
re-reads the certificate and asks the world to replace itself, which makes the
same checks `@reload` makes (the binary on disk must at least start) and goes
down the same way. The world listens for `SIGHUP` too, so `pkill -HUP gom`,
which reaches both processes, is one orderly replacement and not a world ended
mid-journal: both copies land on the world being replaced, and asking twice
sets one flag. Certificates *alone*,
stopping nothing, is `SIGUSR1` — what a renewal hook should send, and what you
want at four in the morning when nobody has built anything.

| Survives a restart | Does not |
|---|---|
| every TCP and TLS connection | scripts that were running, including mid-`wait` |
| login cookies | panels half built, windows that were open |
| who is connected, and as whom | |
| the world, via journal and snapshot | |

When the new world is up, whoever asked is told — with the build that is now
running and the one that was, or that they are the same and nothing new was
loaded, which usually means the binary was never rebuilt.

Desktops redraw, which hides most of the second column. Telnet users see a line
saying the world is being replaced and then their next command working.

While the world is away the gate keeps serving: the login page answers, and
anything needing the world says so with a 503 and `Retry-After` rather than
hanging. Only six things cross the wire — checking a password, making a
character, taking a guest, the login backdrop, a picture, an upload — and
everything else the gate does alone, which is what keeps the front door up.

After a restart the gate is still running the binary it started with — you can
see it, `/proc/<pid>/exe` reading `(deleted)` — while the world runs the new
one. That is the arrangement working, and it is also the limitation:

**The limitation worth knowing:** the *gate* cannot be replaced this way. It is
the process holding the sockets, so changing gate code needs a real restart that
drops everyone. It is kept deliberately small for that reason — and it is why a
renewed certificate is a `SIGUSR1` rather than a restart.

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

## Server Settings

Everything that controls how the server works is kept in the database and
changed from inside the game — by God, and nobody else. Open **Admin → Server
Settings** on the desktop, or use `@config` from a terminal:

```
@config                          the sections
@config login                    one section, with what each setting is now
@config login.max_guests=3       change one, and be told exactly what changed
```

The window holds what you change until you press **Save**. **Review** shows
every change first — the old value, the new one, and when it takes effect — and
the server answers a save with the same summary of what it actually did. A value
outside its limits, or a combination the server would refuse at startup (a
keepalive longer than the timeout it is meant to beat), is refused whole, with
the reason, and nothing changes.

When a change takes effect is shown beside every setting:

| Says | Means |
|---|---|
| now | read every time it is needed, so the next login, letter or tick uses it |
| now (on the gate) | sent at once to the half that holds the sockets; the next connection uses it |
| at the next @reload | read when the world starts. **Save and @reload** replaces the world straight away; nobody is disconnected |

Only God can see the Server Settings icon — not even an admin, who may run every
command there is — and only God is answered if the window is asked for anyway.
Every change is written to the history log as an admin action, with the old and
new value. **This includes the programs the server runs** (the picture describer,
the file checker, the YouTube downloader, Doom): God's password is a key to
running programs on the host machine, and should be kept like one.

### What stays in `gom.toml`, and why

Only what has to be known before there is a database to read: `server.bind`,
`server.port`, `server.telnet_port` and `db.dir`. The window shows these too,
greyed out.

The first time a world starts without any settings of its own, it takes them
from `gom.toml`, so a server that had been configured by file goes on behaving
exactly as it did. From then on the database is what counts: a value in the
file that disagrees is logged once, by name, as ignored. Settings travel with
the database — a snapshot restored elsewhere brings them with it.

### Settings that used to be fixed

These were constants in the code and are settings now:

| Setting | Default | |
|---|---|---|
| `login.max_attempts` | 5 | wrong passwords before a connection is closed |
| `login.min_password` | 6 | shortest password for a new character, `@password`, or the web form |
| `login.max_name` | 32 | longest name for a new character (64 at most) |
| `login.max_guests` | 5 | guests at once; 0 turns guests off |
| `login.history_lines` | 20 | logins listed on a character's own sheet |
| `login.new_profile` | player | the profile new characters are given; must exist |
| `login.remember_name_days` | 365 | how long the login page remembers the last name |
| `speech.edit_window_secs` | 600 | how long something said may still be changed |
| `mail.max_subject` / `max_body` / `max_recipients` | 200 / 20,000 / 100 | letter limits |
| `history.keep_days` | 7 | days of speech, connections and admin actions kept |
| `news.bell_items` | 50 | the most the bell's list shows |
| `notes.max_line` / `max_note` | 500 / 64 KB | what other people may add to a note |
| `script.top_speed` | 100 | statements a tick for a script of the best priority |
| `script.max_output_lines` | 500 | lines an object's scripts may say before being stopped |
| `script.max_size` | 256 KB | the largest script, or attribute saved from the web editor |
| `media.quality` | 82 | JPEG quality uploaded pictures are stored at |
| `server.max_banner` | 8 KB | the most of the master room's text used as the telnet login screen |
| `terminal.history` / `max_waiting` | 50 / 10,000 | the split telnet screen's command recall and paused rows |
| `db.keep_snapshots` | 0 | daily snapshots kept; 0 keeps them all |

`db.keep_snapshots` is new. Winding the world back to a moment older than every
snapshot kept still works — from the earliest one left, by undoing changes,
since every change carries what it replaced — it just takes longer.

Five script limits had been in `gom.toml` for a long time without anything
reading them (`script.max_ops_per_tick`, `max_ops_per_process`,
`max_recursion_depth`, `max_ops_per_statement`, `max_queue_per_object`); the
scheduler used the same numbers written into its own code. They are obeyed now,
and so are `world.icons_before_crowd`, `crowd_individual` and
`crowd_thumbnails`, which the desktop had also been ignoring.
`world.master_room` and `world.start_room` never did anything and are retired:
still accepted in the file, and said to be ignored.

## Keeping scanners out

Anything listening on the open internet is probed for other people's holes:
`/wp-login.php`, `/cgi-bin/luci`, `/.env`, command injections carrying
`wget`. GOM serves none of that — its routes are a fixed list and its page is
built in — so such a request is an attack by definition, and the address that
sends one is banned on sight: a plain 404, the connection closed, and every
connection after that refused before it costs anything, telnet included.

It is all settings, in **Admin → Server Settings → Bans** (or `@config
security`):

| Setting | Default | |
|---|---|---|
| `security.bans` | on | the whole mechanism |
| `security.ban_hours` | 24 | how long a ban lasts |
| `security.ban_patterns` | `.php .asp .aspx .jsp .cgi cgi-bin wp-login wp-admin phpmyadmin .env .git wget boaform hnap1` | URL text that bans on sight |
| `security.never_ban` | `127.0.0.1 ::1` | never banned, with `*` wildcards — `192.168.2.*` is a neighbourhood |
| `security.learn` | on | store new probe shapes by itself |
| `security.learn_after` | 3 | distinct addresses probing one new shape before it is stored |

**The server also learns.** A URL nobody answered whose shape is probe-like —
an extension GOM has no use for, a dotfile like `/.aws/credentials` — is
tallied, and once `learn_after` different addresses have asked for the same
shape, it joins `ban_patterns` by itself and the addresses that taught it are
banned by it. Everyday shapes (`.pdf`, a typoed path) are never suspects, so
three people following one dead link cannot teach the server anything.

**Admin → Bans** (God only) is the window onto it: every banned address with
how long it has left and the request that earned it, a checkmark on each row,
and a **Pardon** button for the ones ticked in error — plus the shapes the
learner is watching and a shortcut to the whitelist. It refreshes itself
while open. `@bans` is the same thing at a terminal; `@bans pardon
<address>` lifts one. Bans are kept in the
database, so they survive restarts; every one is in the History window as an
admin action, with the address readable only by those who may see addresses.

Two deliberate choices worth knowing:
- **The address is the socket's own**, never `X-Forwarded-For` — that header
  is whatever the client typed, and believing it would let a scanner borrow
  the whitelist's address or spend somebody else's. (It also means that
  behind a reverse proxy every request looks like the proxy's address — keep
  the proxy in `never_ban`, which the loopback default already does for a
  proxy on the same machine.)
- **Keep the loopback whitelisted.** It is the way back in if an admin ever
  manages to ban their own address.

Existing connections from a newly banned address are not cut — only new ones
are refused. `@boot` handles whoever is already inside.

## Configuration

`gom.toml`, all optional — and, apart from `server.bind`, `server.port`,
`server.telnet_port` and `db.dir`, only read once, to fill a new database's
Server Settings (see above). The values most worth knowing:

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
| `world.pending_pictures_per_player` | 2 | pictures one person may have waiting |
| `web.max_upload_bytes` | 2 MB | the most an upload may weigh |
| `web.max_upload_pixels` | 24,000,000 | the limit that actually protects the server |
| `web.public_url` | empty | this server's address from outside, for links sent as text |
| `web.max_animation_bytes` | 8 MB | the most an animated GIF may weigh |
| `web.animation_edge` | 480 | longest edge an animation is kept at |
| `web.max_animation_frames` | 300 | the most frames an animation may have |
| `download.command` | empty | yt-dlp, for copies of what YouTube will not play here; empty means off |
| `download.keep` | audio | what a copy keeps, `audio` or `video`, unless a player says otherwise |
| `download.max_height` | 720 | the tallest picture a video copy keeps |
| `download.max_minutes` | 20 | the longest video worth copying |
| `download.timeout_secs` | 600 | how long one copy may take before it is given up |
| `web.session_ttl_secs` | 86,400 | how long a login lasts without being used |
| `web.reconnect_grace_secs` | 120 | how long a page whose socket was lost is waited for |
| `web.closed_grace_secs` | 15 | the same, for a page that closed its own socket (a tab closed, a reload) |
| `web.keepalive_secs` | 20 | how often a page's socket is pinged |
| `web.dead_after_secs` | 45 | silence after which a page's socket is taken to be dead |
| `transfer.command` | empty | the virus checker; empty means files cannot be sent |
| `transfer.max_bytes` | 64 MB | the most a file sent to somebody may weigh |
| `transfer.expire_secs` | 86,400 | how long an offer, or an accepted file, is kept |
| `transfer.outstanding_per_sender` | 3 | files one person may have checking or waiting |
| `mail.mailbox_cap` | 500 | letters one person may hold |
| `mail.attachment_days` | 14 | days a letter's files are kept |
| `mail.max_attachment_bytes` | 25 MB | the most one file may weigh |
| `mail.max_attachments` | 5 | files per letter |
| `mail.max_letter_bytes` | 50 MB | all of one letter's files together |
| `mail.per_ten_minutes` | 20 | letters one person may send in ten minutes |
| `doom.wad` | `data/doom/freedoom2.wad` | Doom's game data; `fetch-art --doom` puts Freedoom here |
| `doom.fps` | 35 | pictures a second sent to each player and watcher |
| `doom.skill` | 3 | 1 to 5, as Doom's own menu counts them |
| `doom.program` | beside `gom` | the `gom-doom` program |

## Tests

```sh
cargo test
```

1281 of them. Most reach into a module directly, which is the right way to test a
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
| `restart` | `@reload` loads a new binary and nobody is disconnected |
| `login` | the front door: the backdrop, a guest, and a character made from the page |
| `settings` | `@config` through the real binary: a change, a refusal, `@reload`, and an admin turned away |
| `radio` | a room hears its relayed station, and a leaver does not |
| `visual` | the split telnet screen: negotiation, a resize, keys one at a time, More and Tab, and turning it off |
| `bans` | a probe is banned over real sockets, pardoned over telnet, and the whitelist holds |

`desktop` also covers the whole picture story end to end: a real upload over
HTTP, a stranger being served the blur while an administrator is served the
photograph, and a moderator working through the Approval Gallery until the
uploader can finally see their own picture.

Set `GOM_KEEP_TEST_DIRS=1` to keep the scratch directories and read the server's
own log after a failure.

## Getting on screen

A cold load used to be a second or two of nothing, which reads as a page that
has hung rather than one that is loading. Four things, in the order they
matter:

* **The pictures were twice the size they needed to be.** The shipped art was
  encoded at 2560 pixels while the server has always scaled *uploads* to 1440.
  `cargo run --bin fetch-art -- --reshape` re-encodes what is already there:
  3.75 MB became 1.42 MB, and the worst room went from 1149 KB to 351 KB.
* **The text is compressed.** `app.js` and `desktop.css` are 140 KB between
  them and gzip to a fraction of it. Pictures are not — a JPEG re-compresses to
  nothing and costs time at both ends.
* **Nothing is fetched twice.** Static files carry an `ETag` from their length
  and modification time and `Cache-Control: no-cache`, which is not "do not
  cache": it means keep it, and ask. A reload after a restart is a handful of
  304s.
* **The desktop does not wait for its backdrop.** The room is drawn on the
  theme's own solid ground and the picture — still the largest thing on the
  page — is fetched into a detached `Image` and painted when it arrives. A
  backdrop for a room you have since left is dropped rather than painted over
  the one you are standing in.

Until the world answers, the page shows a small box that says so, with a
progress bar that moves at connect, at the greeting and at the first room. It
is styled *in the document* rather than in the stylesheet, because a box that
waited for a 48 KB stylesheet would be missing for exactly the part of the wait
it exists to cover. The desktop underneath is hidden by a class the script
removes — a class rather than an inline style, so a page whose script never
runs shows the desktop rather than a permanent blank, and a connection that
fails takes the box away so the reason can be read.

## Transparent pictures

A picture with a see-through background keeps it. The page checks the actual
pixels before re-encoding an oversized upload — a PNG is not the same thing as
a transparent picture, and most PNGs are perfectly opaque — and encodes as PNG
only when there is alpha to preserve. The server asks the same question again
of what arrives, and writes PNG for the full size and the thumbnail alike;
everything else becomes JPEG, which is several times smaller.

The blurred stand-in shown for a picture awaiting approval is always opaque, on
purpose: leaking the shape of a cut-out through its transparency would defeat
the point of blurring it.

A picture waiting for approval is blurred for **everybody**, moderators
included. That is deliberate: an administrator who saw every pending picture
clear had no way to tell, looking at a room, that anything was waiting — the
queue was the only place it was visible. Blurred, the desktop says what needs
attention. The one exception is the approval gallery, where seeing the picture
is the whole job; it asks for the picture itself, and the world grants that only
to somebody who could approve it anyway.

One consequence worth knowing: PNG is lossless, so a transparent picture has no
quality to give up on its way under the size limit — only size. A *photograph*
with an alpha channel may therefore end up smaller on screen than an opaque one
would. A cut-out, which is what transparency is usually for, compresses well
enough that this rarely comes up.

## Two windows onto one character

A character may be connected from a terminal and a browser at once, and the two
are not one screen shown twice:

```
telnet   > say hello
telnet   < You say "hello"
browser  < Alice says "hello"
```

Arriving works the same way. Reloading a page is a connection arriving, so the
room is described to *that* window and the others are told "Ada has
reconnected." — they used to be read the whole room description instead, every
time the page was reloaded.

What you typed is answered where you typed it — `look`, `who`, `Set.`, a
refusal. What the *room* heard reaches every other window in the room's own
words, because that is what those windows would have seen had somebody else
said it. A bystander is a bystander everywhere: they typed nothing, so all
their connections see everything. And output with no connection behind it — a
script, a scheduled event — goes to every window, since there is no "the one
you asked from".

## A browser is not a telnet client that is being slow

One port serving both means guessing, and **the server does not speak first.**

That is the important rule and it was learned the hard way. Silence used to be
taken for telnet after a short wait, and a browser is silent too: it opens
several connections when it loads a page and uses only some of them, leaving
the rest idle in its pool. Those were sent a MUD banner. Later — when somebody
had finished typing their name and password — the login form went out on one of
them and arrived after the banner. The browser read the banner as the start of
its response, threw the connection away, and did not try again, because a POST
is not safe to repeat. **Logging in did nothing at all and said nothing
anywhere**, because the request never reached the server.

No length of wait fixes that: it would have to outlast a person typing a
password, and a raw telnet client sends nothing however long it is given —
`telnet` itself sends not one byte, which was measured rather than assumed.

So a connection that says nothing is left alone, and the first byte it sends
decides what it is. An HTTP request is served; anything else — including the
newline from pressing Enter — is a person, and they are greeted at once. The
cost is that somebody at a raw telnet prompt sees nothing until they press a
key. `server.greet_silent_telnet = true` puts the old behaviour back for a
server that serves no browsers, where there is no HTTP to be incompatible
with.

For a player whose client cannot press a key first, there is a second port
that greets at once:

```toml
[server]
telnet_port = 4202
```

Nothing arrives there but straight telnet — no TLS, no HTTP, nothing to tell
apart — so every connection is a person and is sent the login screen the moment
it opens. It is off unless set, and it is the exception rather than the way in:
the main port still takes telnet exactly as before, Enter and all. A MUD client
connecting with TLS needs neither, since its handshake already says it is not a
browser and it is greeted on the main port without a keypress. Opening or
closing the second port takes a full restart; `@reload` keeps whatever is open.

Before this was added, waiting longer before greeting was measured, in headless
Chrome 154 and Firefox 156 (October 2026). Neither failed a login, with a two
second wait or with 250 ms — but neither reproduced the original failure either,
so the measurement could not say the wait was safe, and the main port still does
not speak first. A banner sent ahead of a reply was measured too, and is not
survivable whatever it says: Chrome refuses a reply with more than four stray
bytes in front of it (`ERR_INVALID_HTTP_RESPONSE`), and Firefox shows the whole
reply as text from even three — an HTML comment around the banner included,
because the bytes are in front of the HTTP status line and no HTML parser ever
sees them.

## Sessions, and the two schemes

The same port answers `http://` and `https://`, and a session cookie has to
belong to one of them. A cookie set over HTTPS carries `Secure`, and two rules
then apply together: a `Secure` cookie is never sent over plain HTTP, **and** a
plain HTTP origin is not allowed to overwrite one. With one name for both, a
browser that had ever visited over HTTPS could never log in over HTTP again —
it would not send the cookie it had, and the server's attempt to give it a new
one was refused by the browser itself. Logging in did nothing and said nothing,
and no amount of restarting the server changed it, because none of it was on
the server. A private window worked, having no `Secure` cookie to be blocked by.

So the two schemes keep separate names — `gom_session` over TLS and
`gom_session_http` without it — and neither can lock the other out. A token
issued under either is honoured under both: the token is what proves a session,
and only the gate can have issued one. Logging out gives up every session the
browser is carrying, under both names.

Sessions live in the gate, so restarting the server forgets them all. A browser
still holding one is shown the login page every time with no way to know why,
so the login page throws it away: a request offering a session that names
nobody gets it cleared along with the page. Only when one was offered, and
never one that works.

## Maintenance on a running server

A script long enough to keep in a file is one nobody wants to retype a line at
a time at a prompt, and taking the server down to edit the database is no
answer when people are connected to it. Two subcommands work over the server's
own port, as a character that would be allowed to do it by hand:

```
export GOM_PASSWORD=…                        # never an argument; ps is public
gom show 18 --user God                       # who is #18, and what does it carry?
gom show 18 DESC --user God > desc.txt       # one attribute, and nothing else
gom set 18 DESC --file desc.txt --user God   # put it back
gom program 18 --file game.gom --user God    # replace its script
```

`show` only looks. It says the object's name, kind, owner, script size and the
attributes it carries, and whether you would be allowed to change it — so you
find that out before writing rather than by trying. Given an attribute it
prints that value and nothing else, so it can be piped to a file, edited, and
put back.

`set` writes any attribute and applies the same rules `@set` does, because it
is the same call: a number outside its range or a setting that does not belong
on this kind of thing is refused with the same words, an empty value puts a
registered attribute back to its default, and the server's own `_` attributes
are not reachable at all — not for writing and not for reading. `SCRIPT` is not
settable this way either; it goes through `gom program`, which compiles it
first.

`program` prints the same and then asks before writing, because a dbref is four
characters and the difference between the right object and somebody else's is
one of them. For scripts there is `--expect "Connect Four"`, which refuses
unless the name matches, and `--yes`, which needs `--expect` to be there — a
`--yes` on its own would write to whatever number it was handed, which is the
mistake all of this exists to prevent.

Nothing here invents a permission. Looking asks exactly what looking at an
object asks and writing asks exactly what `@program` asks, in the process that
holds the world — so a rule cannot come out differently depending on which door
was used. A script that does not compile is refused rather than written: a
server people are connected to is the worst place to leave a broken script,
because it fails later, on somebody else's click, as a line in a log nobody is
reading.

## Seeded objects keep up

The Admin folder, Logout, the two editors, the Approval Gallery and Connect
Four are written into a new world at its first start. They are also brought
**up to date** at every start after that, which they were not: each remembers a
fingerprint of the script it was handed, so one whose script still matches is
one nobody has touched and is rewritten with the current version, and one that
does not match has been made somebody's own and is left alone.

That is worth stating because it went wrong: Connect Four shipped, was improved
four times over, and every world that already had one went on playing the first
version. A tool with no fingerprint at all predates this and is brought up to
date once, on the reasoning that nothing could have edited it and also stopped
the server writing a stamp — which costs an edit made before this existed, and
from the next start is exact.

## Colour in the text window

A line from the world may carry the escape codes MUDs have used for colour since
before any of this was a web page, and the page draws them rather than printing
them. What is understood: bold, faint, italic, underline, blink and the four
codes that turn them off again; reverse video; the eight standard and eight
bright colours, foreground and background; 256-colour (`38;5;N`); and true
colour (`38;2;R;G;B`). Anything else — cursor moves, screen clears — is dropped,
because there is no cursor here to move.

It is drawn out of DOM nodes, never by handing markup to `innerHTML`. What is
being rendered is what one player typed at another, which is the least
trustworthy text on the server, so there is nothing to sanitise rather than a
sanitiser to trust.

**Each theme says what the colours mean.** A span is given `var(--ansi-9)`
rather than a fixed red, and the sixteen are defined once per theme. They have
to be: ANSI was drawn up for a black screen and four of the five themes here are
light. On paper, "white" is a mid grey and "bright white" is nearly black —
because what a world means by those is "ordinary text" and "make this stand
out", and on a pale page that is the other end of the scale from where the names
point.

Emoji and the rest of Unicode work: the output font stack names the three
platform emoji fonts after the monospace ones, so ordinary letters still come
from the font chosen for them and a character the mono font lacks gets a picture
instead of a box.

**There is an emoji picker.** A small drawn smiley sits in the corner of the
command line; press it and a panel opens above it, in the arrangement a phone
keyboard has — a row of category tabs, a search box, a grid of glyphs, and the
ones you reached for last. Picking one puts it where the cursor was and leaves
the panel up, so you can pick three in a row, and the cursor never leaves the
box you are typing in.

It closes four ways: the cross beside the search box, Escape, a press anywhere
outside it, and the button that opened it. The first of those is there because
the other three, though they worked from the start, cannot be seen.

Search looks at what Unicode calls each emoji, plus a short list of the words
people actually type: `lol` finds the crying-laughing face, `thumbsup` the
thumb, `fire` the flame. The table itself is 1,400 glyphs in `web/emoji.json`,
fetched once the first time the picker is opened and about 15 KB over the wire.

It is generated by `tools/emoji.py` from things already on the machine. Which
characters are emoji comes out of the installed colour emoji font's own
character map — a font's coverage *is* the list, so nothing can be offered that
would draw as a box — and what each one is called comes from Python's
`unicodedata`. Nothing is vendored and nothing is downloaded.

**Flags are the exception, and are worth a paragraph.** A flag is not a
character: it is two regional indicators, the letters of the country's code,
which a font that knows the pair draws as one picture. Walking the character
map finds the twenty-six letters and none of the flags, so the tab was a grid
of letter tiles. The pairs the font can actually draw are written down in its
own ligature table, which is where the 262 flags come from — the same authority
as the rest, asked a second way — and their names come from the ISO 3166
country list in `/usr/share/iso-codes`. So the tab shows flags, and `france`
finds the French one.

Animated GIFs were asked for at the same time and are not here. Every service
that searches them — Giphy, Tenor — wants an API key, there is no keyless one
worth building on, and showing a picture in the text window is a larger change
than it sounds: the log is text and only text, so it would need a new field on
the wire, a new way to draw a line, and an answer for what a telnet client sees.
The picker's tabs are a list, so that tab is an entry in it when somebody wants
to make those decisions.

**Web addresses are clickable.** An `http://` or `https://` in a line becomes a
link that opens in a new tab. Two schemes and no others: this text is whatever
somebody in the room typed, and a pattern that took any scheme would take
`javascript:`, which is not a link but code running in the reader's page. A
bare `www.` is not linked either — turning somebody's sentence into a link they
did not write is its own kind of wrong.

The address is built from the characters shown, so the two can never disagree
and a line cannot display one place and lead to another. Trailing punctuation
belongs to the sentence: `https://example.com/page.` links without the full
stop. A closing bracket is the exception, counted rather than trimmed, because
`https://en.wikipedia.org/wiki/Foo_(bar)` ends in one that is part of the
address.

A link keeps whatever colour the world gave the line and underlines instead of
recolouring, since the world decides how the world's own text looks. It opens
in a new tab with `noopener`: losing the room you are standing in to a link
somebody else typed would be the worst possible answer to a click.

**Writing it.** Nobody can type an escape character, so colour is written `%x`
and a letter — PennMUSH's scheme, which anybody who has built on a MUSH will
know — and turned into escapes on the way out:

```
@describe here = A %xrred%xn door, and a %xh%xybrass%xn lamp.
```

`%xn` is back to normal, `%xh` is highlight, `%xu` `%xi` `%xf` are underline,
inverse and flashing, and the eight colours are `%xr` `%xg` `%xy` `%xb` `%xm`
`%xc` `%xw` `%xx` — in capitals for a background. There is no separate set for
the bright eight because there never was one: `%xh%xr` is bright red, the way
`ESC[1;31m` has always been. `%%` is a literal per cent, and anything else after
a `%` is left alone, so "a 50% chance" is prose rather than markup.

Every line that carries a colour ends with a reset. Without that, one person
forgetting `%xn` would paint every line everyone saw afterwards — including
lines that person did not write.

The desktop's own panels show a description with the markup **stripped** rather
than rendered, since there a `%xr` would be somebody's markup showing through
the window furniture. The copy you edit keeps every character.

## A description written from the picture

Right-click a picture and choose **Generate description**, and a program looks
at it and writes a paragraph or two. Over telnet the same thing is `@caption
<object>`.

**Every picture, wherever it is shown.** The portrait at the top of a
properties window, the settings row holding a room's background, and the window
that shows a picture full size all answer the same right-click, because they
are all the same picture and it would be strange for one of them to know
something the others did not.

**Including the ones the server ships.** Every room dug without a picture is
given one of the five built-in scenes, and those are files on this disk like
any other. The question is not whether a picture was uploaded but whether this
server can open it, so a room nobody has ever dropped a photograph on can still
be described. What it cannot do is describe a picture on somebody else's
machine: an attribute holding an `https://` address names bytes this server
does not have, and offering would be an offer that failed a minute later.

What comes back is a **draft**, not the description. It appears in the window
you asked from, under the picture, with two answers — **Use this**, which copies it into `DESC` as though you had
typed it, and **Discard**. A right-click should not be able to overwrite prose
somebody wrote, so it doesn't.

```
@caption lamp              have its picture looked at, or show the draft
@caption lamp=accept       keep it, as the description
@caption lamp=discard      throw it away
```

Only somebody who controls the object may ask, since looking at a picture is
real seconds of one machine's attention.

**The server has no model in it.** It writes the picture somewhere and runs
whatever program `[caption] command` names, and whatever that program prints is
the draft. That keeps several gigabytes of weights and a large dependency tree
out of the build, and leaves the choice of model where it belongs — llama.cpp
with a small vision model, `ollama run`, or a script of your own. `gom.toml`
carries a worked example of each — including the `--nowordwrap` that ollama
needs, without which it re-wraps its own output by moving the cursor backwards
and words come out half-repeated.

**The opening is rewritten.** A model answers "The scene depicts a futuristic
control room", which is a sentence about a picture rather than a description of
a place. Twenty stock openings are recognised and traded for one of seven in the
second person — "You see", "Before you is", "Laid out before you is" — chosen at
random, so a house full of described rooms does not read like a form letter.
Anything that does not begin with a stock phrase is left alone.

**Which model matters more than anything else.** `llava` is the one most guides
reach for and it is old: asked about a photograph of a television set, it
answered with wood-framed portraits, a model Dalek and a white rug, none of
which were in the picture. It is not a prompt problem — at a low temperature it
gave the same wrong answer every time. `qwen2.5vl:3b` described the same picture
correctly, is smaller (3.2 GB against 4.7) and fits a 6 GB card comfortably,
at about twice the time: twenty seconds rather than ten. With no command configured the feature is off
and says so rather than going quiet.

One picture is looked at at a time — a machine has one model, and two at once
finishes neither sooner — and a queue that is already full refuses rather than
joining, because being told now is kinder than being told in ten minutes.
Whatever is running is killed if it takes longer than `timeout_secs`, and again
if the world is replaced under it, so a `@reload` cannot leave a model running
for nobody.

If the picture changes while the model is thinking, the description is thrown
away rather than written onto the new one.

**A sound can be described too**, by a second program named separately in
`[caption] sound_command`. Its own command rather than the same one told what
it was handed: `--image` means nothing to something reading audio, and an
operator who has a vision model and no listener says so by leaving it empty,
which is what it ships as. `{sound}` is where the file goes. Whisper.cpp is the
obvious thing to point it at, though it transcribes rather than describes.

An object wearing both a picture and a sound is described by its picture: a
thing you can see is usually described by what it looks like. The staged copy
is named with a real extension either way, which matters more for audio — a
decoder that cannot tell an mp3 from a flac by its name refuses rather than
guessing, where an image library sniffs the bytes.

**A description is a picture's alt text.** Where a window shows a picture as
the point of it — the portrait in a properties window, and the picture window
itself — a screen reader is told the name *and* the description, in that order.
The name alone says whose picture it is and nothing about what is in it, which
is the whole of what somebody who cannot see it wants to know. Icons keep just
the name: an icon is a small stand-in for something you are about to open, and
reading a paragraph for each one as somebody tabs along a row would be worse
than saying what it is.

## Walking there by pointing at it

Double-click a room on the map and you walk to it, room by room. It is a real
walk: every room on the way records the visit, and anybody standing in one sees
you cross it. What you are shown is the room you asked for, not the four you
went through to reach it — and you *are* shown it, in the text window, exactly
as though you had walked there by typing. Arriving somewhere tells you where
you are, however you asked to go.

The way is worked out before you move, so a walk never gets halfway and stops.
If there is no way — no door, a door you have not found, or a route that only
runs through somewhere you have never been — a small window says **Something
blocks the way** and takes itself away again after five seconds. You do not move.
One sentence covers all three reasons on purpose: standing in a room, they do
not look any different from each other.

It will not take you through a room you have never visited. The map only draws
where you have walked, and routing you through anywhere else would be the map
answering with knowledge it does not admit to having.

Opening a room — to give it a background picture, say — is still there on the
right-click menu, the same one every object has. Over telnet the same thing is
`goto <room>`.

## Not being dragged along

A terminal's "more" holds output back until you have read what is already
there. That is right for a screen with no memory and wrong here: the browser
keeps every line, and a room where people are talking is one where holding
their words for a keypress means answering a minute after you were asked.

So nothing is ever withheld. What stops is the *following* — the window's habit
of staying stuck to the newest line. Once a screenful has gone past faster than
anyone could read it, the view stays where it is and a bar appears saying how
many lines are waiting below. Press it, or scroll back to the bottom yourself,
and it follows again. A screenful is measured from the window's own height,
because the window is resizable.

## Keys

`@bind` lists what the world window answers to, and `@bind <action>=<key>`
moves one:

| | |
|---|---|
| `history-back` | `ArrowUp` — the command before this one |
| `history-forward` | `ArrowDown` — the command after it |
| `catch-up` | `End` — jump to the newest line |
| `focus-input` | `Escape` — put the cursor back in the typing box |

A key is named the way a browser names it. Enter is deliberately not on the
list: bound to something unreachable, it would take away the means of typing
the command that put it back. A key already spoken for is refused rather than
shared, so swapping two means clearing one first.

The keys that edit text keep first claim on themselves. `End` means the end of
the line you are typing, and only means the end of the log once there is no
line left to go to the end of — the same bargain the arrow keys already make
with the command history.

The typing box also answers to a shell's control keys. These are fixed rather
than bound:

| | |
|---|---|
| `Ctrl+P` | the command before this one, from anywhere in the box |
| `Ctrl+N` | the command after it |
| `Ctrl+U` | take away everything before the cursor (`Ctrl+Z` puts it back) |

Walking back keeps the line you were writing, and walking forward past the
newest command brings it back. In the typing box these keys no longer print
the page or show its source. Chrome keeps `Ctrl+N` for itself in an ordinary
tab, where it opens a new window and the page never sees it. It does reach the
page in an app window: started with `google-chrome --app=<address>`, or a
shortcut made from Chrome's menu with *Open as window* ticked. In a tab,
`ArrowDown` goes forward instead.

## Tidying up after a destroyed room

Destroying a room is quick. Finding everything that still names it is not: a
dbref can be written down anywhere — in a player's map, in an object's home —
and the only way to find every one is to walk the whole store. That walk holds
the single world lock, so on a large world it would be a fraction of a second
in which nobody can type.

So it is written down instead of done. A **chore** records what is owed and
about which dbref, and a background task gives it a slice of a few thousand
objects at a time, letting go of the world in between. There are two so far:
take the room off every player's map, and send anything that called it home to
the default home. The list lives on the master room, so it survives a restart
— a server that stops halfway through simply starts that chore again, which is
safe because doing one twice changes nothing.

Until the chores about a dbref are finished, that number is **withheld** — but
only from the kinds of object it would be unsafe for. A dead room's number is
dangerous as a room, because somebody's map still holds it and a new room would
silently appear as somewhere they had been; it is harmless as a rock, and a
rock may have it at once. Each chore says which types it is unsafe for, so the
next one — about a destroyed character, whose belongings still name them as
their owner — will withhold the number from characters and say nothing about
rooms.

## Room art

Five public-domain and CC0 paintings and photographs ship in
`web/assets/backgrounds/`, and a room without a picture is randomly assigned one.
`cargo run --bin fetch-art` re-fetches them. Provenance for each is recorded in
`web/assets/backgrounds/CREDITS.md`; none of them carries an attribution
obligation, but knowing where a thing came from is worth more than the licence
requires.

## Known rough edges

**A booted player may not see why.** Someone who is `@boot`ed does not reliably
see "You have been disconnected." before their socket closes. They are
disconnected, and everyone else in the room is told correctly; it is the
departing notice itself that can lose the race with the close. A flush-ordering
problem, written down rather than papered over.

**The page has no parser to check it.** There is no working headless browser
and no JavaScript engine on the machine this was built on, so `app.js` is
checked by reading it: a hand-written scanner strips its comments, strings and
regular expressions and asserts that nothing names something declared nowhere
in the file. That catches a deleted block leaving a reference behind, which has
happened twice and stopped every window in the page from opening both times.
It does *not* catch a name declared in another function's scope; the tests that
slice a single function body cover that half.

**Drag and drop has never been tried in a browser.** There is no working
headless browser on the machine this was built on, so the page is checked by
structural assertions from the test suite and everything below the page is
checked end to end over real sockets. Dropping a file on an icon needs a person
with a mouse.

**Nothing tidies up unreferenced pictures.** Replacing an object's picture
leaves the old one on disk. Rejecting a picture deletes it properly, and
identical pictures are stored once however many objects wear them, so this
grows slowly — but there is no `vacuum` yet.

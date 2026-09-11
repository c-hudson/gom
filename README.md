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
way, `kill -HUP` after a renewal re-reads them without stopping; a reload that
fails changes nothing and the certificate already serving keeps serving.

Either way there are three ways in, and no account is needed for two of them:
connect as an existing character, make one, or take a guest. Guests are named
after the periodic table — `Hydrogen_Guest` and so on — and five may be looking
around at once; one nobody is using is emptied out and handed to the next
visitor rather than left lying about. A guest may talk and move and nothing
else, which is the `guest` profile's command list rather than a rule about
guests written anywhere in particular.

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

The file versions are length and modification time — the same tag the files are
served with. The gate answers it **alone**, so it still works during the one
moment a page most wants to ask: while the world is being replaced.

Both halves report their build, and `stale` says whether the binary on disk has
moved on from the one the gate is running. That matters because `@reload`
cannot replace the gate: when it is true, the desktop writes one line in the
log saying so, and some of what is below still needs the server restarted.

The desktop asks at every hello — one when the page boots, one from every world
that takes the connections over — and again when a tab is brought back to the
front or its window clicked into, held to one look every thirty seconds. The
hello covers a restart; the other two cover a deploy of nothing but page files,
which needs no restart and so produces no hello. What happens next depends on
what changed:

| changed | what happens | the socket |
|---|---|---|
| `desktop.css` | the `<link>` is swapped | untouched |
| `app.js` | the new desktop is imported and attached | untouched |
| `shell.js`, `index.html` | a Reload button is offered | lost on reload |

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

## The object explorer

One window. `WHO` in the master room opens it with People and Connected already
ticked and the answer already in it; the Object Explorer beside it opens it with
nothing decided. Two windows would have been two lists of people to keep
agreeing with each other.

The search box takes part of a name, or a pattern: `*` for any run and `?` for
exactly one. Wildcards only bite when you type one — `bra` finds the brass lamp,
`br*ss` does not, because three letters typed into a search box mean "containing
these".

Four checkmarks: **People**, **Objects**, **Connected only** (which narrows
people and greys out when there are none in the question), and **All**, which is
shown only to somebody who may control other people's things. A hidden checkmark
is not a permission, so `all` is checked again where it is answered.

### Why it does not stop the server

Every connection, the scheduler and the journal go through one lock. A search
holding it is a search that stops the world, and a full name scan measures at
122 ms per million objects in a debug build. So the questions are separated by
what they can be answered *from*:

| question | answered from | cost |
|---|---|---|
| connected people | `Presence` | who is here |
| all people | `World.players` | how many characters exist |
| your things | `World.owned_by` | what you own |
| everything | a walk | the world |

Only the last is a walk, and only somebody who may control other people's things
can ask for one. `World.owned` — owner to their things — is **derived at load and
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

Windows come back where they were left, at the size they were made. Icons have
been remembered since the beginning and windows never were, so a desktop
somebody had arranged came back arranged except for the part they had spent the
most effort on. A window that has never been placed still cascades, and one
remembered on a wider screen is pulled back onto a narrower one rather than
opening where it cannot be reached.

Icons can be dragged anywhere on the desktop, and right-clicking the desktop
offers four ways to tidy them — alphabetically, by arrival, snapped to a grid,
or back to the default order.

**Where things sit is the room's, not yours.** A position lives on the object,
so two people standing in one room see the same desktop and tidying it tidies
it for both. Anybody present may move things: where a lamp sits on a screen is
not the same kind of claim as what the lamp *is*, which is still guarded
everywhere it was — and a room that could only be tidied by whoever owns each
thing in it could not really be tidied at all.

Which *order* you like to read a room in stays yours, as do your windows: a
window is something you opened, and two people looking at one lamp are looking
at two windows.

Positions are shared and screens are not, so one is pulled onto the screen it
is being drawn on — a thing at the edge of a wide window would be off the side
of a narrow one, and an icon nobody can see is an icon nobody can drag back. A
sweep every two minutes brings back anything that has ended up outside anyway,
which a window made smaller can still manage.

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
| `note` | its `TEXT` as a readable page — a sign, a book, a letter |
| `gallery` | what is inside it, as large thumbnails |
| `script` | whatever its own `on double_click` opens |

A window showing anything other than properties has a control in its title bar
that opens them, which is the only way to reach the settings of an object that
answers its own clicks.

Your own window also offers to change your password.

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

## Connect Four

A game for two in room 2, written in GOMTalk like anything anybody else would
build. Double-click it, pick somebody who is in the room, and they get a window
asking whether they want to play. Then **press the square you mean** — or the
number under its column — and a disc falls down it. The window's title says
whose turn it is, and says "your turn" to the one who has to move. The winning
four are highlighted.

**Restart** asks who to play next without ending what is going on: the offer is
kept apart from the game, so a challenge that is declined costs nobody their
board, and accepting one is the moment the old game ends.

From a terminal it plays the same, with three words:

```
challenge Ada      # ask somebody in the room
accept             # answer one
play 4             # drop a disc down column four
```

Those work because an object may answer words nobody built in answers to: a
script with an `on command_play` handler is offered `play` typed by anyone in
the room. Only what the builtins did not take, so nothing can take `say` or
`look` away from anybody, and only under that prefix, so a handler for
something the world *does* to an object — `arrive`, `double_click` — does not
quietly become a word people can type.

The board shows in a window for both players and in the room as text for
everyone watching, so a browser and a telnet client can play each other:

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

It is not special, and that is the point of it. The board is sixty-four cells
in one of its own attributes, it draws itself with the same `panel` verbs the
Approval Gallery uses, and it talks to the room with `emit`. `@program
"Connect Four"` prints the whole thing; somebody who wants a different game can
read this one and write theirs.

Two things were added to make it possible, both general:

* `columns 8` lays a panel's items out a fixed number to a row, rather than as
  many as fit. A gallery of pictures wants as many as fit; a board is eight
  columns however wide the window is, or it is not a board.
* `highlight` marks an item as standing out — by key, or by the number of the
  thing added. What "important" means is the script's business — the winning
  four, the row that just changed, the one that failed — and the page only
  knows to make it obvious.
* A panel with nothing to choose from answers a **single click on an item**.
  With no selection to make, a click has only one thing it could mean, and a
  board is a panel you press.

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
moved on from the one the gate is running. Certificates *alone*, stopping
nothing, is `SIGHUP` — which is what a renewal hook sends anyway, and what you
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
renewed certificate is a `SIGHUP` rather than a restart.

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
| `world.pending_pictures_per_player` | 2 | pictures one person may have waiting |
| `web.max_upload_bytes` | 2 MB | the most an upload may weigh |
| `web.max_upload_pixels` | 24,000,000 | the limit that actually protects the server |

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

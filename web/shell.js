// The half of the desktop that never reloads.
//
// GOM's gate holds the sockets while the world is replaced behind it, so
// `@reload` disconnects nobody. This file is that same idea one level up: it
// holds the WebSocket, and the desktop is replaced behind *it*, so a new front
// end disconnects nobody either. A reload cannot do that — it destroys the
// page's heap, and the socket goes with it — but importing a module does not,
// and that is the whole trick.
//
// So this file is short, and the reason it must stay short is worth stating
// plainly: everything here is code that cannot be swapped without dropping the
// connection it exists to protect. A change to this file, or to the page
// around it, is the one kind of change somebody has to reload for. Anything
// that can live in app.js belongs in app.js.
//
// What it owns, and why each thing is here rather than there:
//
//   * the socket, its backoff and its reconnection — the thing being protected;
//   * the loading box, which is what is on screen when there is no desktop yet,
//     both at boot and during a swap;
//   * `/version`, and the decision about what to do with the answer, because
//     "replace the desktop" is not a decision a desktop can make about itself.
//
// Everything else — every window, every icon, every line of output — is over
// there, and can be replaced where it stands.

/** Where the desktop is fetched from. */
const APP = "/app.js";

/** Which version of this file is running, filled in by the server as it sent
    it. A page that kept this file from before is running the old one, whatever
    the server says it has now. */
const SHELL_TAG = "__GOM_TAG__";

/** Waits between attempts to get a socket back, in milliseconds, once the
    first attempt — straight away — has not worked. */
const BACKOFF = [500, 1000, 2000, 4000, 8000];

let socket = null;
/** The desktop module currently attached, or null before the first one. */
let app = null;
/** Set when the server says we are leaving, so the close that follows is
    understood as a logout rather than a connection to be retried. */
let goodbye = false;
/** What the server was made of when this page started. */
let booted = null;
/** Set while a swap is in flight, so two answers cannot start two of them. */
let swapping = false;
/** Frames that arrived before there was a desktop to give them to. */
const waiting = [];

const loading = document.getElementById("loading");
const reconnecting = document.getElementById("reconnecting");
const loadingBar = document.getElementById("loading-bar");
const loadingStep = document.getElementById("loading-step");
const desktop = document.getElementById("desktop");

// ---- The loading box ----
//
// Here rather than in the desktop because it is what stands in for the desktop:
// it is on screen before the first one is imported, and again while one is
// being replaced. A box owned by the thing it is waiting for would have nobody
// to draw it.

let started = false;

function progress(step, portion) {
  if (loadingStep && step) loadingStep.textContent = step;
  if (loadingBar) loadingBar.style.width = Math.round(portion * 100) + "%";
}

/**
 * Show the desktop and take the box away.
 *
 * Called once the first room has arrived — not once everything has, because
 * the background is the largest thing on the page by a wide margin and waiting
 * for it would put the seconds back. It loads behind the desktop and fades in
 * when it is ready.
 */
function ready() {
  if (started) return;
  started = true;
  progress("Ready", 1);
  desktop.classList.remove("loading");
  if (loading) {
    loading.style.opacity = "0";
    loading.style.transition = "opacity 0.2s ease";
    setTimeout(function () {
      loading.remove();
    }, 220);
  }
}

// ---- What a desktop is given ----
//
// Deliberately small. Everything a desktop needs from the half that outlives
// it, and nothing that would let it reach the socket itself: a desktop that
// could close the connection could undo the only thing this arrangement is
// for.

const ctx = {
  send: send,
  sendBytes: sendBytes,
  progress: progress,
  ready: ready,
  /** The world said goodbye: the close that follows is a logout. */
  leaving: function () {
    goodbye = true;
  },
  /** Ask what the server is made of now. Called when a world says hello. */
  checkVersion: checkVersion,
  /** Reload for an update, bringing the open windows back afterwards. */
  reloadNow: function () {
    reloadCarrying(null);
  },
};

/** The most one message may be. The gate refuses more, and closes the socket
    doing it, so it is never sent. */
const MOST_SENT = 700 * 1024;

/** What was said while there was no socket to say it on, kept in order and
    sent the moment there is one. Bounded: a page that has been away for a very
    long time has said all it is going to. */
const outbox = [];
const OUTBOX_MOST = 100;

function send(message) {
  const text = JSON.stringify(message);
  if (text.length > MOST_SENT) return false;
  // Behind anything already waiting, never ahead of it.
  if (socket && socket.readyState === WebSocket.OPEN && !outbox.length) {
    socket.send(text);
    return true;
  }
  if (outbox.length >= OUTBOX_MOST) return false;
  outbox.push(text);
  return true;
}

/** Send whatever was kept, now there is a socket to send it on. */
function flush() {
  while (outbox.length && socket && socket.readyState === WebSocket.OPEN) {
    socket.send(outbox.shift());
  }
}

/** Bytes rather than words: keys for a game of Doom, and nothing else. */
function sendBytes(bytes) {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(bytes);
    return true;
  }
  return false;
}

// ---- The socket ----
//
// A socket that dies is not, on its own, somebody leaving: a phone is locked, a
// laptop sleeps, a router forgets a quiet connection. The gate keeps the
// connection a page was on for a while after its socket is lost, and gives it
// back — with everything said to it meanwhile — to the next socket that brings
// this page's token. So this page keeps the token, counts what it has been
// sent, and comes straight back. Nobody else sees a thing.

/** Where this tab's token is kept. Per tab, so that reloading this tab picks
    its connection back up, and another tab has a connection of its own. */
const RESUME_KEY = "gom.resume";

/** Frames about the socket itself, from the gate, rather than from the world.
    Not counted: the gate does not number them. */
const OF_THE_SOCKET = { session: true, resumed: true, pong: true, doom_sound: true };

/** The token that gets this page its connection back. */
let resumeToken = readToken();
/** How many frames from the world this connection has had. */
let seen = 0;
/** A page that has nothing on it yet — a reload — asks for its connection
    back as one that needs drawing again. */
let fresh = Boolean(resumeToken);
/** Sockets in a row that would not open since the connection was lost. */
let failures = 0;
let retryTimer = null;

function readToken() {
  try {
    return sessionStorage.getItem(RESUME_KEY) || "";
  } catch (e) {
    return "";
  }
}

function keepToken(token) {
  resumeToken = token || "";
  try {
    if (resumeToken) sessionStorage.setItem(RESUME_KEY, resumeToken);
    else sessionStorage.removeItem(RESUME_KEY);
  } catch (e) {
    // Storage blocked: a reload starts afresh, and nothing else changes.
  }
}

function connect() {
  clearTimeout(retryTimer);
  retryTimer = null;
  if (socket && socket.readyState <= WebSocket.OPEN) return;
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  let address = scheme + "//" + location.host + "/ws";
  if (resumeToken) {
    address +=
      "?resume=" + encodeURIComponent(resumeToken) + "&seen=" + seen + (fresh ? "&fresh=1" : "");
  }
  if (!started) progress("Connecting…", 0.2);
  const mine = new WebSocket(address);
  socket = mine;
  // Pictures of a game arrive as bytes, and are wanted as bytes.
  mine.binaryType = "arraybuffer";
  let opened = false;

  mine.addEventListener("open", function () {
    if (socket !== mine) return;
    opened = true;
    failures = 0;
    heartbeat();
  });

  mine.addEventListener("message", function (event) {
    if (socket !== mine) return;
    // Anything at all is the far end answering.
    answered();
    // A picture. Nothing is kept for a desktop still loading: pictures come
    // thirty-five a second and only the newest was ever worth anything.
    if (typeof event.data !== "string") {
      if (app && app.picture) app.picture(event.data);
      return;
    }
    let message;
    try {
      message = JSON.parse(event.data);
    } catch (e) {
      return;
    }
    if (message.type === "session" || message.type === "resumed") {
      back(message);
      return;
    }
    if (message.type === "pong") return;
    if (!OF_THE_SOCKET[message.type]) seen += 1;
    // Kept rather than dropped when the desktop is still being imported. The
    // socket is opened first on purpose — a round trip and a fetch are better
    // spent at the same time than one after the other — and the frames that
    // arrive in that gap are the hello and the first room, which are the two
    // this page most needs. And, for a reloaded page, the last of its text
    // window, which can be a good many lines.
    if (!app) {
      if (waiting.length < 1000) waiting.push(message);
      return;
    }
    app.receive(message);
  });

  mine.addEventListener("close", function () {
    if (socket !== mine) return;
    socket = null;
    lost(opened);
  });

  // An error is always followed by a close, which is where reconnection is
  // handled; nothing to do here but stay quiet.
  mine.addEventListener("error", function () {});
}

/** The gate has said which connection this socket is on. */
function back(message) {
  if (message.type === "session") {
    // A connection of its own: a new page, or one away longer than it was
    // kept for. Counted from the beginning.
    keepToken(message.resume);
    seen = 0;
  } else {
    // Its own connection back. What it missed follows, and is counted.
    seen = message.seen || 0;
  }
  fresh = false;
  stillHere();
  flush();
  if (app) app.opened({ resumed: message.type === "resumed" });
}

/** The socket has gone. Get it back — straight away the first time. */
function lost(opened) {
  stopHeartbeat();
  // Logged out rather than cut off. The cookie is already gone, so there is
  // nothing to reconnect to: the login page is where this ends.
  if (goodbye) {
    keepToken("");
    location.href = "/";
    return;
  }
  // Whatever went wrong, it is not going to be explained from behind a box
  // saying "connecting". Show the desktop so anything the server managed to
  // say on the way out can be read.
  ready();
  if (app) app.closed();
  goneQuiet();
  if (opened) {
    connectIn(0);
    return;
  }
  failures += 1;
  askWhetherToBother();
}

function connectIn(wait) {
  clearTimeout(retryTimer);
  retryTimer = setTimeout(connect, wait);
}

/**
 * Find out which kind of silence this is, and act on it.
 *
 * A socket that will not open tells you nothing about why. The WebSocket API
 * does not expose the handshake's status code — deliberately, and it is not
 * going to start — so "the server is down" and "the server is up and does not
 * know you" arrive here as exactly the same event. So it asks. `/whoami` is
 * answered by the gate, which is the half holding the logins:
 *
 *   nothing at all  the server is down. Keep trying.
 *   401             the server is up and will not have us. Nothing here can
 *                   mend that; the login page can, and it says why.
 *   200             the server is up and we are still known. Keep trying.
 *
 * With a time limit, because a request that never answers — a connection the
 * browser is holding open to a network that has gone — would otherwise mean
 * never trying again at all.
 */
function askWhetherToBother() {
  const later = BACKOFF[Math.min(failures - 1, BACKOFF.length - 1)];
  const asking = new AbortController();
  const limit = setTimeout(function () {
    asking.abort();
  }, 5000);
  fetch("/whoami", { cache: "no-store", signal: asking.signal })
    .then(function (answer) {
      clearTimeout(limit);
      if (answer.status === 401) {
        // Told, rather than dropped at a login form with no explanation. The
        // flag is a flag: the page picks the sentence, so a link cannot put
        // words in its mouth.
        keepToken("");
        location.href = "/?lost=1";
        return;
      }
      connectIn(later);
    })
    .catch(function () {
      clearTimeout(limit);
      connectIn(later);
    });
}

// ---- Knowing it is still there ----
//
// A socket can die without either end being told: a laptop sleeps, a phone
// changes network, a router forgets a connection that has been quiet. It goes
// on reporting itself open, and whatever is sent into it vanishes. So the page
// asks, every so often while somebody is looking, and the moment somebody comes
// back to look — and a socket that does not answer is given up on and replaced.

const PING_EVERY = 25000;
const ANSWER_WITHIN = 10000;
let pingTimer = null;
let answerTimer = null;

function heartbeat() {
  stopHeartbeat();
  pingTimer = setInterval(function () {
    if (!document.hidden) ping();
  }, PING_EVERY);
}

function stopHeartbeat() {
  clearInterval(pingTimer);
  pingTimer = null;
  clearTimeout(answerTimer);
  answerTimer = null;
}

function ping() {
  if (!socket || socket.readyState !== WebSocket.OPEN || answerTimer) return;
  socket.send('{"type":"ping"}');
  answerTimer = setTimeout(function () {
    answerTimer = null;
    // No answer: this socket is gone, whatever it says. Let go of it and get
    // another, rather than waiting for the browser to find out by itself,
    // which can take many minutes.
    const dead = socket;
    socket = null;
    try {
      dead.close();
    } catch (e) {
      // Already closing.
    }
    lost(true);
  }, ANSWER_WITHIN);
}

function answered() {
  clearTimeout(answerTimer);
  answerTimer = null;
}

/** Somebody has come back to the page, or the network has. Make sure. */
function attention() {
  if (goodbye) return;
  if (!socket || socket.readyState >= WebSocket.CLOSING) {
    // Not waiting out the rest of a backoff: somebody is here now.
    connectIn(0);
    return;
  }
  if (socket.readyState === WebSocket.OPEN) ping();
}

document.addEventListener("visibilitychange", function () {
  if (!document.hidden) attention();
});
window.addEventListener("focus", attention);
window.addEventListener("online", attention);
window.addEventListener("pageshow", attention);

// ---- Saying it is away ----
//
// Not at once. Most losses are over before anybody could read about them, and
// a screen that flashed "Reconnecting" every time a phone changed tower would
// be a page that looked broken when it was not. Said after a few seconds, in a
// strip that stays out of the way: nothing on the page is blocked, and what is
// typed meanwhile is sent once the connection is back.

let quietTimer = null;
let quietSince = 0;

function goneQuiet() {
  if (quietTimer || !reconnecting) return;
  quietSince = Date.now();
  quietTimer = setTimeout(function say() {
    reconnecting.classList.add("showing");
    const long = Date.now() - quietSince > 60000;
    reconnecting.classList.toggle("long", long);
    const words = document.getElementById("reconnecting-text");
    if (words) {
      words.textContent = long ? "Can't reach the server — still trying" : "Reconnecting…";
    }
    quietTimer = setTimeout(say, 5000);
  }, 3000);
}

function stillHere() {
  clearTimeout(quietTimer);
  quietTimer = null;
  if (reconnecting) reconnecting.classList.remove("showing", "long");
}

// ---- Keeping the login ----
//
// A login lasts as long as it goes on being used. Asking who this is keeps it
// going and gives the cookie a fresh lifetime, so a page left open does not
// find itself logged out a day after somebody logged in.

function stillMe() {
  fetch("/whoami", { cache: "no-store" }).catch(function () {});
}
setInterval(stillMe, 6 * 60 * 60 * 1000);

// ---- Bringing a desktop in ----

function bring(url, saved) {
  return import(url).then(function (module) {
    // Only now, with the new desktop actually in hand: see `swap`.
    const before = app;
    const carried = before ? before.detach() : null;
    try {
      module.attach(ctx, saved || carried);
    } catch (e) {
      // The new desktop would not start. The one that was running is put back
      // as it was, rather than leaving a page that is connected and answers
      // nothing — which looks exactly like a connection that has gone.
      if (before) {
        before.attach(ctx, carried);
        app = before;
      }
      throw e;
    }
    app = module;
    running.app = bareTag(module.TAG);
    while (waiting.length) module.receive(waiting.shift());
    // A page that was already connected when this desktop was brought in —
    // in place of another, which is not somebody arriving.
    if (socket && socket.readyState === WebSocket.OPEN && resumeToken) {
      module.opened({ resumed: true, swapped: Boolean(before) });
    }
    return module;
  });
}

/**
 * Replace the desktop where it stands, keeping the socket open.
 *
 * The order is the point. Importing first means a fetch that fails — a bad
 * deploy, a link that dropped — leaves the desktop that is running still
 * running and still connected, with a reload offered instead. Detaching first
 * would have thrown away a working page in order to find out that there was
 * nothing to replace it with.
 */
function swap(tag) {
  if (!app) return;
  // One at a time — and a newer one asked for meanwhile is not forgotten, but
  // brought in once this one is done.
  if (swapping) {
    nextTag = tag;
    return;
  }
  swapping = true;
  progress("Updating the desktop…", 0.6);
  bring(APP + "?v=" + encodeURIComponent(tag), null)
    .then(function (module) {
      // Only now: a swap that failed has not brought this version in. And
      // by what it says it is, which is what it is.
      booted.app = bareTag(module.TAG) || tag;
      module.note("The desktop was updated.");
    })
    .catch(function () {
      // Nothing was given up, so there is a desktop here to say so.
      if (app) app.offerReload();
    })
    .then(function () {
      swapping = false;
      const next = nextTag;
      nextTag = null;
      if (next && next !== booted.app) swap(next);
    });
}

/** A version asked for while another was being brought in. */
let nextTag = null;

// ---- Keeping up with the server ----
//
// `@reload` never closes the socket, which is the point of it — and the
// consequence is that nothing in an open tab would ever fetch anything again.
// A page could go on running last week's desktop against today's world for as
// long as it was left open.
//
// So the desktop asks at every hello: one arrives when the page boots and one
// from every world that takes the connections over. That covers a restart —
// but only a restart. The page's own files are read from disk on every
// request, so replacing them needs no restart at all, and a deploy of nothing
// but `app.js` produces no hello and would never be noticed.
//
// Which is why the two below are here as well. They are not polling: a tab
// being brought back to the front, or a window being clicked into from another
// application, is somebody arriving to look at this page — which is exactly
// when it is worth knowing whether the page is still the current one, and no
// use whatsoever knowing while nobody is there.

/** How long an answer stands before attention is worth another one.
    A hello is never held back: a restart is the case this exists for. */
const AGAIN_AFTER = 30000;
let lookedAt = 0;

function checkOnAttention() {
  const now = Date.now();
  if (now - lookedAt < AGAIN_AFTER) return;
  checkVersion();
}

document.addEventListener("visibilitychange", function () {
  if (!document.hidden) checkOnAttention();
});
window.addEventListener("focus", checkOnAttention);

function checkVersion() {
  lookedAt = Date.now();
  fetch("/version", { cache: "no-store" })
    .then(function (response) {
      return response.ok ? response.json() : null;
    })
    .then(function (now) {
      if (!now) return;
      sayIfBehind(now);
      const current = {
        page: bareTag(now.page),
        shell: bareTag(now.shell),
        app: bareTag(now.app),
        css: bareTag(now.css),
      };
      if (!booted) {
        // What this page is running, as its own files say — and only where
        // they say nothing, what the server has now. Taking the server's word
        // for all four is what let a page the browser had kept from before
        // run against a newer world for as long as it was left open.
        booted = {
          page: running.page || current.page,
          shell: running.shell || current.shell,
          app: running.app || current.app,
          css: cssTag() || current.css,
        };
      }
      // Taken, not offered: a stylesheet swap keeps every window where it is.
      if (moved(booted, current, "css")) {
        booted.css = current.css;
        restyle(current.css);
      }
      // This file and the page around it are what is holding the socket, so a
      // change to either can only be had by reloading. Checked first: when
      // both have changed there is no point swapping a desktop that is about
      // to be thrown away.
      if (moved(booted, current, "shell") || moved(booted, current, "page")) {
        reloadFor(current);
        return;
      }
      // Level with the page and the shell: whatever reload was made for them
      // has done its work.
      forgetTried();
      if (moved(booted, current, "app")) swap(current.app);
    })
    .catch(function () {
      // A failed check is not worth saying anything about. The page is still
      // working, which is more than a reload prompt would improve on.
    });
}

/** Whether the half holding this socket is behind the binary on disk.

    Everything else here is a file that can be swapped under a running page,
    which is why none of it needs saying: a new stylesheet is taken, a new
    desktop is imported, and a new shell is offered. The gate is not a file. It
    holds the listener and every open connection, so it can only be replaced by
    taking the server down, and until somebody does, the parts still compiled
    into it stay the old version — with nothing to show for it but something
    that does not work.

    Said once, and *once* has to mean once per stale gate rather than once per
    page. It was a variable in this file, which a reload resets — so after any
    rebuild followed by `@reload`, which leaves the gate behind by definition,
    this reappeared on every page load and would not go away for anything short
    of stopping the server. That is the shape of a warning people learn to
    scroll past, which is the one thing it cannot afford to be.

    Remembered against the gate's own build, so a gate that is later restarted
    and goes stale again says so again. A browser with storage blocked simply
    forgets, and says it once per page as before.

    A line rather than a dialogue: worth knowing, not worth interrupting
    somebody mid-sentence for. */
const TOLD = "gom.gate.behind";

function alreadySaid(build) {
  try {
    return localStorage.getItem(TOLD) === build;
  } catch (e) {
    // Storage blocked is not an error. It just forgets.
    return false;
  }
}

function rememberSaid(build) {
  try {
    if (build) localStorage.setItem(TOLD, build);
    else localStorage.removeItem(TOLD);
  } catch (e) {
    // As above: nothing to do, and nothing worth saying about it.
  }
}

function sayIfBehind(now) {
  if (!app) return;
  if (!now.stale) {
    // Caught up — by a restart, or by the binary on disk going back to the one
    // the gate is running. Forgotten, so that the next time it falls behind is
    // heard about.
    rememberSaid("");
    return;
  }
  const build = now.gate || "unknown";
  if (alreadySaid(build)) return;
  rememberSaid(build);
  // Named by the half it is about. "The server" was wrong after an `@reload`,
  // which leaves the world current and only the gate behind — and somebody
  // told the server was old would reasonably try `@reload` again.
  app.note(
    "The gate is still running an older build than the one on disk. " +
      "@reload cannot replace it — that needs the server stopped and started."
  );
}

/** Whether one part has a version, had one before, and they differ.
    An absent tag is a file that is not there, which is not a change. */
function moved(before, now, part) {
  return Boolean(now[part] && before[part] && now[part] !== before[part]);
}

// ---- What this page actually is ----
//
// Every file of the page says which version it is, written into it by the
// server as it was sent: the page in a meta, this file above, the desktop in
// what it exports, and the stylesheet in a custom property. That is what this
// page is running, which is not always what the server says it has: a browser
// going back through its history, or putting a tab back, may use the copies it
// kept without asking anybody — Chrome did, in a test, with `no-cache` on every
// one of them.

/** A version as a page compares it: without an ETag's quotes, and nothing at
    all for a marker the server never filled in. */
function bareTag(tag) {
  const bare = String(tag || "").replace(/^W\//, "").replace(/"/g, "").trim();
  return bare.indexOf("__GOM_TAG") === -1 ? bare : "";
}

function metaTag(name) {
  const found = document.querySelector('meta[name="' + name + '"]');
  return bareTag(found ? found.content : "");
}

/** The stylesheet in force, by what it says of itself. */
function cssTag() {
  try {
    return bareTag(getComputedStyle(document.documentElement).getPropertyValue("--gom-tag"));
  } catch (e) {
    return "";
  }
}

/** What is running now. The desktop's is learned when it is imported. */
const running = { page: metaTag("gom-page"), shell: bareTag(SHELL_TAG), app: "" };

// ---- Reloading for a new shell or page ----
//
// The one change a swap cannot bring in: this file and the page around it are
// what hold the socket. So the page reloads, by itself and so that it is
// barely noticed: straight away if nobody is looking at it, and otherwise once
// whoever is has stopped typing and clicking for a few seconds. What was on
// screen comes back afterwards — the open windows, what was typed in them, and
// the line being typed below — through the same `restore` a swapped desktop is
// given. The connection is the same one, resumed by this tab's token, as any
// reload of it already is.
//
// Once per version. A browser that hands back the old page after a reload
// would do the same again, so the second time it is put to the person instead,
// with the forceful reload named.

/** Where a page reloading for an update leaves what was on screen. */
const CARRY = "gom.carry";
/** The versions a reload was last made for. */
const TRIED = "gom.reloaded-for";
/** How long nobody must have touched the page before it reloads under them. */
const QUIET_FOR = 3000;
/** How long what was left is worth picking up: a tab reloaded by hand later on
    is not carrying on from anything. */
const CARRY_KEPT = 120000;

let lastTouched = Date.now();
let pressed = false;
let reloadWanted = null;
let reloadTimer = null;

function touched() {
  lastTouched = Date.now();
}
["keydown", "input", "wheel"].forEach(function (kind) {
  document.addEventListener(kind, touched, true);
});
// Held down is busy however long it is held: a drag is not a pause.
document.addEventListener("pointerdown", function () {
  pressed = true;
  touched();
}, true);
["pointerup", "pointercancel"].forEach(function (kind) {
  document.addEventListener(kind, function () {
    pressed = false;
    touched();
  }, true);
});

function tried() {
  try {
    return sessionStorage.getItem(TRIED) || "";
  } catch (e) {
    return "";
  }
}

function forgetTried() {
  try {
    sessionStorage.removeItem(TRIED);
  } catch (e) {
    // Nothing kept, so nothing to forget.
  }
}

/** The shell or the page has moved on: reload for it, when nobody minds. */
function reloadFor(current) {
  const target = current.page + "/" + current.shell;
  if (tried() === target) {
    if (app) app.offerReload(true);
    return;
  }
  reloadWanted = target;
  if (document.hidden) {
    reloadCarrying(target);
    return;
  }
  if (reloadTimer) return;
  reloadTimer = setInterval(function () {
    if (!pressed && Date.now() - lastTouched >= QUIET_FOR) reloadCarrying(reloadWanted);
  }, 500);
}

document.addEventListener("visibilitychange", function () {
  if (document.hidden && reloadWanted) reloadCarrying(reloadWanted);
});

/** Leave what is on screen where the next page will find it, and reload. */
function reloadCarrying(target) {
  clearInterval(reloadTimer);
  reloadTimer = null;
  const input = document.getElementById("input");
  try {
    sessionStorage.setItem(
      CARRY,
      JSON.stringify({
        made: Date.now(),
        state: app && app.snapshot ? app.snapshot() : null,
        input: input ? input.value : "",
      })
    );
    if (target) sessionStorage.setItem(TRIED, target);
  } catch (e) {
    // Nowhere to keep it: a reload now would throw away somebody's windows.
    reloadWanted = null;
    if (app) app.offerReload();
    return;
  }
  location.reload();
}

/** What a page reloaded for an update left for this one. Taken once. */
function takeCarried() {
  let kept = null;
  try {
    kept = sessionStorage.getItem(CARRY);
    sessionStorage.removeItem(CARRY);
  } catch (e) {
    return null;
  }
  if (!kept) return null;
  try {
    const carried = JSON.parse(kept);
    return carried && Date.now() - carried.made < CARRY_KEPT ? carried : null;
  } catch (e) {
    return null;
  }
}

/** Put the new stylesheet in front of the old one, then drop the old one. */
function restyle(tag) {
  const old = document.querySelector('link[rel="stylesheet"]');
  if (!old) return;
  const fresh = document.createElement("link");
  fresh.rel = "stylesheet";
  fresh.href = "/desktop.css?v=" + encodeURIComponent(bareTag(tag));
  // Removed only once the replacement has painted. Dropping it first would
  // leave the desktop unstyled for however long the fetch takes, which on a
  // slow link is a page that appears to have broken.
  fresh.addEventListener("load", function () {
    old.remove();
  });
  old.parentNode.insertBefore(fresh, old.nextSibling);
}

// ---- Starting ----
//
// The socket first and the desktop second, both at once. They do not depend on
// each other — frames that arrive before there is a desktop are kept — and
// doing them one after the other would spend a round trip waiting for a fetch
// that could have been happening anyway.

connect();
stillMe();
const carried = takeCarried();
if (carried && carried.input) {
  const input = document.getElementById("input");
  if (input && !input.value) input.value = carried.input;
}
// The desktop by the version the page names, so one kept from before cannot
// stand in for it.
const appTag = metaTag("gom-app");
bring(appTag ? APP + "?v=" + encodeURIComponent(appTag) : APP, carried ? carried.state : null)
  .then(function (module) {
    if (carried) module.note("GOM was updated.");
  })
  .catch(function () {
    progress("The desktop could not be loaded. Reload to try again.", 1);
  });

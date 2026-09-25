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

/** Backoff between reconnection attempts, in milliseconds. */
let retryIn = 500;
const RETRY_CEILING = 15000;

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
};

function send(message) {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(message));
    return true;
  }
  return false;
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

function connect() {
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  progress("Connecting…", 0.2);
  socket = new WebSocket(scheme + "//" + location.host + "/ws");
  // Pictures of a game arrive as bytes, and are wanted as bytes.
  socket.binaryType = "arraybuffer";

  socket.addEventListener("open", function () {
    retryIn = 500;
    // Whatever was wrong is over. Taken down here rather than in the desktop,
    // because the desktop can be replaced while this is up and the thing on
    // screen must not go with it.
    away(false);
    if (app) app.opened();
  });

  socket.addEventListener("message", function (event) {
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
    // Kept rather than dropped when the desktop is still being imported. The
    // socket is opened first on purpose — a round trip and a fetch are better
    // spent at the same time than one after the other — and the frames that
    // arrive in that gap are the hello and the first room, which are the two
    // this page most needs.
    if (!app) {
      if (waiting.length < 200) waiting.push(message);
      return;
    }
    app.receive(message);
  });

  socket.addEventListener("close", function () {
    // Whatever went wrong, it is not going to be explained from behind a box
    // saying "connecting". Show the desktop so the message — and anything the
    // server managed to say on the way out — can be read.
    ready();
    // Logged out rather than cut off. The cookie is already gone, so there is
    // nothing to reconnect to: the login page is where this ends.
    if (goodbye) {
      location.href = "/";
      return;
    }
    if (app) app.closed();
    // Said by dimming the page rather than by a line in the log: the text
    // window is where the *world* speaks, and a line there is pushed out of
    // sight by the next thing anybody says — leaving a desktop that looks
    // live and answers nothing.
    away(true);
    askWhetherToBother();
  });

  // An error is always followed by a close, which is where reconnection is
  // handled; nothing to do here but stay quiet.
  socket.addEventListener("error", function () {});
}

/**
 * Show or hide the "away from the server" screen.
 *
 * Kept in the shell for the same reason the socket is: a desktop can be
 * replaced while this is on screen, and what is telling somebody the server is
 * gone must not itself go with it. The element lives outside `#desktop` for
 * the same reason.
 */
function away(gone) {
  if (!reconnecting) return;
  reconnecting.classList.toggle("showing", gone);
}

/**
 * Find out which kind of silence this is, and act on it.
 *
 * A socket that will not open tells you nothing about why. The WebSocket API
 * does not expose the handshake's status code — deliberately, and it is not
 * going to start — so "the server is down" and "the server is up and does not
 * know you" arrive here as exactly the same event. This page used to retry
 * against both for ever, which meant that after a restart every tab anybody
 * had left open sat saying "Reconnecting…" until it was closed by hand.
 *
 * So it asks. `/whoami` is answered by the gate, which is the half holding the
 * sessions, and it says one of three things:
 *
 *   nothing at all  the server is down. Keep trying — this is the case where
 *                   reconnecting is exactly the right thing to promise.
 *   401             the server is up and will not have us. Nothing here can
 *                   mend that; the login page can, and it says why.
 *   200             the server is up and we are still known. Something
 *                   transient took the socket. Keep trying.
 *
 * A restart is the second of those, because the session table lives in memory
 * and a process that has died has forgotten every cookie it ever issued.
 */
function askWhetherToBother() {
  fetch("/whoami", { cache: "no-store" })
    .then(function (answer) {
      if (answer.status === 401) {
        // Told, rather than dropped at a login form with no explanation. The
        // flag is a flag: the page picks the sentence, so a link cannot put
        // words in its mouth.
        location.href = "/?lost=1";
        return;
      }
      soon();
    })
    // No answer, or none that arrived. The server is down, which is the one
    // case where waiting is the whole of the right answer.
    .catch(soon);
}

/** Try again, later each time. */
function soon() {
  // Backing off keeps a server that is down from being hammered by every tab
  // someone left open.
  setTimeout(connect, retryIn);
  retryIn = Math.min(retryIn * 2, RETRY_CEILING);
}

// ---- Bringing a desktop in ----

function bring(url, saved) {
  return import(url).then(function (module) {
    // Only now, with the new desktop actually in hand: see `swap`.
    if (app) {
      const carried = app.detach();
      saved = saved || carried;
    }
    app = module;
    module.attach(ctx, saved);
    while (waiting.length) module.receive(waiting.shift());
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
  if (swapping || !app) return;
  swapping = true;
  progress("Updating the desktop…", 0.6);
  bring(APP + "?v=" + encodeURIComponent(tag), null)
    .then(function (module) {
      module.note("The desktop was updated.");
    })
    .catch(function () {
      // Nothing was given up, so there is a desktop here to say so.
      if (app) app.offerReload();
    })
    .then(function () {
      swapping = false;
    });
}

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
      if (!booted) {
        booted = now;
        return;
      }
      // Taken, not offered: a stylesheet swap keeps every window where it is.
      if (moved(booted, now, "css")) {
        booted.css = now.css;
        restyle(now.css);
      }
      // This file and the page around it are what is holding the socket, so a
      // change to either can only be had by reloading. Checked first: when
      // both have changed there is no point swapping a desktop that is about
      // to be thrown away.
      if (moved(booted, now, "shell") || moved(booted, now, "page")) {
        if (app) app.offerReload();
        return;
      }
      if (moved(booted, now, "app")) {
        booted.app = now.app;
        swap(now.app);
      }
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

/** Put the new stylesheet in front of the old one, then drop the old one. */
function restyle(tag) {
  const old = document.querySelector('link[rel="stylesheet"]');
  if (!old) return;
  const fresh = document.createElement("link");
  fresh.rel = "stylesheet";
  fresh.href = "/desktop.css?v=" + encodeURIComponent(tag);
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
bring(APP, null).catch(function () {
  progress("The desktop could not be loaded. Reload to try again.", 1);
});

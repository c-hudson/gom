// The GOM desktop.
//
// Everything typed here goes to the same dispatcher a telnet client uses, so
// the world behaves identically whichever way you reach it. What the browser
// gets extra is structured state: the room, the map, the contents of a window.
// Those arrive as their own message types and are filled in by later steps.
//
// This half can be replaced while the page is running. shell.js holds the
// socket and imports this file; when the server reports a new one it imports
// the new one, asks this one to `detach`, and hands what comes back to the
// new one's `attach`. Nobody is disconnected by any of it — which is the same
// bargain the gate and the world already have, one level up.
//
// Two rules follow from that, and both are enforced by tests:
//
//   * anything bound to a lasting target — `document`, `window`, or one of the
//     elements the page itself provides — goes through `bind`, and any timer
//     through `every` or `after`, so that `detach` can take them all away
//     again. A listener left behind is a closure firing for ever against a
//     desktop that no longer exists;
//   * the socket is not reachable from here. Output goes through `ctx.send`,
//     and nothing in this file may close, open or reconnect it: being able to
//     would undo the one thing the arrangement is for.

function makeApp(ctx, saved) {
  "use strict";

  const output = document.getElementById("output");
  const form = document.getElementById("inputbar");
  const input = document.getElementById("input");
  const desktop = document.getElementById("desktop");
  const textwindow = document.getElementById("textwindow");
  const minimize = document.getElementById("textwindow-minimize");
  const pin = document.getElementById("textwindow-pin");
  const grip = document.getElementById("textwindow-grip");
  const bar = document.getElementById("textwindow-bar");
  const icons = document.getElementById("icons");
  const title = document.getElementById("textwindow-title");
  const faces = document.getElementById("textwindow-faces");

  // The title bar's faces keep their state up here, with the handles, and not
  // beside the code that uses it. `applyGeometry` runs during start-up — long
  // before the first room arrives — and it refits the strip, so anything the
  // strip reads must already exist by then. Declared next to its own functions
  // instead, a `let` is hoisted but not yet initialised, and start-up died on
  // `Cannot access 'faceFloorPx' before initialization`.

  /** Two pixels, as the stylesheet has it. */
  const FACE_GAP = 2;
  /** What the strip last drew, so it is not drawn again for nothing. */
  let facesDrawn = "";
  /** How small a face may get, measured once from the stylesheet. */
  let faceFloorPx = 0;
  /** The room the strip is showing, so a resize can redraw without one. */
  let facesRoom = null;
  const mapPanel = document.getElementById("map");
  const shortcutBar = document.getElementById("shortcuts");
  // Outside the desktop, so a swap cannot stop the music. See index.html.
  const jukebox = document.getElementById("jukebox");

  let me = null;

  // ---- Being able to leave ----
  //
  // Everything this desktop attaches to something that outlives it, so that
  // `detach` can put the page back the way it found it. The lists are per
  // desktop: a swap builds a new one of these and the old one goes with the
  // closure it belonged to.

  /** Listeners on targets that are not this desktop's to throw away. */
  const bindings = [];
  /** Timers still to fire, or still repeating. */
  const timers = [];

  /** Listen to something the page provides, remembering how to stop. */
  function bind(target, event, handler, options) {
    target.addEventListener(event, handler, options);
    bindings.push([target, event, handler, options]);
  }

  /** Repeat something until this desktop goes away. */
  function every(ms, handler) {
    const id = setInterval(handler, ms);
    timers.push(id);
    return id;
  }

  /** Do something later, unless this desktop has gone by then. */
  function after(ms, handler) {
    const id = setTimeout(function () {
      const at = timers.indexOf(id);
      if (at !== -1) timers.splice(at, 1);
      handler();
    }, ms);
    timers.push(id);
    return id;
  }

  /** Stop a timer started by `after` or `every`. */
  function stop(id) {
    clearTimeout(id);
    clearInterval(id);
    const at = timers.indexOf(id);
    if (at !== -1) timers.splice(at, 1);
  }

  /** Commands already typed, newest last, walked with the arrow keys. */
  const history = [];
  let historyAt = 0;

  // ---- The text window ----

  /** Add one line, keeping the view pinned to the newest unless scrolled up. */
  function write(text, kind) {
    // Someone reading back through the log should not be yanked to the bottom
    // every time somebody else speaks.
    const atBottom =
      output.scrollHeight - output.scrollTop - output.clientHeight < 40;

    const line = document.createElement("div");
    if (kind) line.className = "line-" + kind;
    line.textContent = text;
    output.appendChild(line);

    if (atBottom) output.scrollTop = output.scrollHeight;
  }

  // ---- Size and state of the text window ----
  //
  // The window may be made small but never closed: it is how the world speaks
  // to you, so there is no close control anywhere on it.
  //
  // Geometry is kept in two places. The character carries it, so it follows a
  // player to another machine; localStorage holds a copy so the window is the
  // right size the instant the page draws, rather than jumping when the socket
  // connects a moment later. The character's copy wins when it arrives.

  const STORE = "gom.textwindow";
  const MIN_HEIGHT = 90;
  const MIN_WIDTH = 220;

  /** Fraction of the viewport the window may not exceed. */
  const MAX_HEIGHT_FRACTION = 0.85;

  /**
   * How wide the pinned window starts.
   *
   * A percentage rather than pixels, so it is still nine tenths of the screen
   * on the next screen. Somebody who resizes it gets a number instead, kept in
   * `pinnedWidth`, and that is theirs until they change it.
   */
  const PINNED_WIDTH = "90%";

  /**
   * The most of the screen this window may take when it has to be made to fit.
   *
   * Not a limit on what somebody may drag it to. It is the size it is *put*
   * back to when it would otherwise hang off the edge — unpinning is the way
   * that happens, because a window ninety per cent of the screen wide becomes
   * a window ninety per cent of the screen wide sitting wherever it used to
   * be, and half of it is then past the edge.
   */
  const FIT_WIDTH = 0.9;
  const FIT_HEIGHT = 0.5;
  /** Room left around it, so "on screen" does not mean "touching the edge". */
  const FIT_MARGIN = 12;

  /**
   * Bring the world window back inside the screen, if it has left it.
   *
   * Two separate jobs, and the order matters: made small enough first, then
   * moved somewhere it fits — because where a thing fits depends on how big it
   * is, and doing it the other way round places a window by a size it is about
   * to stop having.
   *
   * Nothing is shrunk that already fits. A window somebody has made large and
   * can see all of is a window they chose, and correcting it would be the page
   * arguing with them about their own screen.
   */
  function fitOnScreen() {
    const room = {
      w: window.innerWidth - FIT_MARGIN * 2,
      h: window.innerHeight - FIT_MARGIN * 2,
    };
    const box = textwindow.getBoundingClientRect();
    const tall = box.height + form.offsetHeight;

    // Written back only when it really is too big. `null` means "whatever the
    // layout gives you", and turning that into a number would be a shrink
    // nobody asked for — the window would stop following its column the moment
    // anything measured it.
    const wide = geometry.width || Math.round(box.width);
    if (wide > room.w) {
      geometry.width = Math.max(MIN_WIDTH, Math.round(window.innerWidth * FIT_WIDTH));
    }
    // The input travels with the log, so what has to fit is the two together.
    if (tall > room.h) {
      geometry.height = Math.max(MIN_HEIGHT, Math.round(window.innerHeight * FIT_HEIGHT));
    }

    // Moved, not shrunk, and measured from what it will actually be: a window
    // that has just been made smaller fits somewhere the old size did not.
    if (geometry.textAt) {
      geometry.textAt = onScreenAt(
        geometry.textAt,
        geometry.width || box.width,
        (geometry.height || box.height) + form.offsetHeight
      );
    }
    if (geometry.mapAt) {
      const map = mapPanel.getBoundingClientRect();
      geometry.mapAt = onScreenAt(geometry.mapAt, map.width, map.height);
    }
  }

  /** The nearest place a thing that size is wholly on the screen. */
  function onScreenAt(at, width, height) {
    const most = {
      x: Math.max(0, window.innerWidth - width - FIT_MARGIN),
      y: Math.max(0, window.innerHeight - height - FIT_MARGIN),
    };
    return {
      x: Math.round(Math.min(Math.max(at.x, FIT_MARGIN), most.x)),
      y: Math.round(Math.min(Math.max(at.y, FIT_MARGIN), most.y)),
    };
  }

  /**
   * Tell the stylesheet how tall the input turned out to be.
   *
   * The pinned log sits directly on top of the input, and only the browser
   * knows how tall two lines of text plus its padding comes to — it depends on
   * the font it actually found. So it is measured once it is on screen and
   * handed back as a number the stylesheet can subtract.
   */
  function measureInput() {
    const tall = form.offsetHeight;
    if (tall > 0) desktop.style.setProperty("--input-height", tall + "px");
  }

  // How far a picture may be framed either side of "just fills the frame".
  // 100 is that neutral point, so below it is zooming *out*: the picture is
  // drawn smaller than its box and sits within it, showing all of itself and
  // some of the surface behind. These must agree with the ZOOM attribute's own
  // range, which is what actually refuses a bad value — a slider is a
  // convenience, not a rule.
  const ZOOM_LEAST = 25;
  const ZOOM_MOST = 400;

  const geometry = {
    height: null,
    width: null,
    minimized: false,
    theme: null,
    /// Pinned along the bottom of the screen, which is where this starts.
    ///
    /// A chat window belongs at the bottom — it is where every other one is,
    /// and it is the only place a growing log does not walk over the room. So
    /// that is the default, and unpinning gives back the window that can be
    /// carried about, which is what it used to be and always.
    pinned: true,
    /// How wide it is *while pinned*, or null for the nine tenths it starts at.
    ///
    /// Kept apart from `width` so that pinning does not take the size somebody
    /// chose for the floating window and unpinning gives it back. They are two
    /// shapes for two arrangements, and one number could only be right for one
    /// of them.
    pinnedWidth: null,
    // Where the world window and the map have been dragged to, if they have.
    // Null means "wherever the layout puts you", which is where they start.
    textAt: null,
    mapAt: null,
    /// How icons are laid out: "default", "name", "arrival" or "grid".
    ///
    /// Still yours: which *order* you like to read a room in is a preference,
    /// where each thing sits is the room's.
    arrange: "default",
    /// Where windows have been put and how big they were made, by key.
    ///
    /// Windows stay yours. A window is something you opened, and two people
    /// looking at the same lamp are looking at two windows — where icons are
    /// one desktop that everybody in the room shares.
    windows: {},
  };

  /** How many windows to remember. The layout is journalled onto the
      character and capped at 4 KB, so this cannot be unbounded. */
  const MAX_REMEMBERED_WINDOWS = 20;

  function isPoint(value) {
    return (
      !!value &&
      typeof value === "object" &&
      typeof value.x === "number" &&
      typeof value.y === "number"
    );
  }

  function loadGeometry() {
    let saved = null;
    try {
      saved = JSON.parse(localStorage.getItem(STORE) || "null");
    } catch (e) {
      // A browser with storage blocked is not an error; it just forgets.
      saved = null;
    }
    if (!saved) return;
    if (typeof saved.height === "number") geometry.height = saved.height;
    if (typeof saved.width === "number") geometry.width = saved.width;
    if (typeof saved.pinned === "boolean") geometry.pinned = saved.pinned;
    if (typeof saved.pinnedWidth === "number") geometry.pinnedWidth = saved.pinnedWidth;
    if (typeof saved.theme === "string") geometry.theme = saved.theme;
    if (isPoint(saved.textAt)) geometry.textAt = saved.textAt;
    if (isPoint(saved.mapAt)) geometry.mapAt = saved.mapAt;
    if (typeof saved.arrange === "string") geometry.arrange = saved.arrange;
    if (saved.windows && typeof saved.windows === "object") {
      geometry.windows = saved.windows;
    }
    geometry.minimized = !!saved.minimized;
    // An unpinned window with no position saved is a layout from before
    // unpinning started handing one over. There is no third arrangement now:
    // the grid puts the input in the row *below*, a `--gap` away, and that gap
    // is the two coming apart. So it goes back to being pinned, which is where
    // it started and is well defined.
    if (!geometry.pinned && !geometry.textAt) geometry.pinned = true;
  }

  function saveGeometry() {
    try {
      localStorage.setItem(STORE, JSON.stringify(geometry));
    } catch (e) {
      // Private windows and blocked storage both land here. Nothing to do.
    }
    rememberOnCharacter();
  }

  /** Waiting timer, so a drag sends one message rather than a hundred. */
  let rememberSoon = null;

  /** Save the layout on the character, but not on every pixel of a drag. */
  function rememberOnCharacter() {
    if (rememberSoon) stop(rememberSoon);
    rememberSoon = after(400, function () {
      rememberSoon = null;
      send({ type: "prefs", ui: geometry });
    });
  }

  /** Apply a layout the server remembered for this character. */
  function applyTheme(name) {
    if (typeof name !== "string" || themes.indexOf(name) === -1) return;
    geometry.theme = name;
    applyGeometry();
    try {
      localStorage.setItem(STORE, JSON.stringify(geometry));
    } catch (e) {
      // Nothing to do.
    }
  }

  function applySavedPrefs(ui) {
    if (!ui || typeof ui !== "object") return;
    if (typeof ui.height === "number") geometry.height = ui.height;
    if (typeof ui.width === "number") geometry.width = ui.width;
    if (typeof ui.pinned === "boolean") geometry.pinned = ui.pinned;
    if (typeof ui.pinnedWidth === "number") geometry.pinnedWidth = ui.pinnedWidth;
    if (typeof ui.minimized === "boolean") geometry.minimized = ui.minimized;
    if (isPoint(ui.textAt) || ui.textAt === null) geometry.textAt = ui.textAt;
    if (isPoint(ui.mapAt) || ui.mapAt === null) geometry.mapAt = ui.mapAt;
    // An unpinned window with no position saved is a layout from before
    // unpinning started handing one over. There is no third arrangement now:
    // the grid puts the input in the row *below*, a `--gap` away, and that gap
    // is the two coming apart. So it goes back to being pinned, which is where
    // it started and is well defined.
    if (!geometry.pinned && !geometry.textAt) geometry.pinned = true;
    if (typeof ui.arrange === "string") geometry.arrange = ui.arrange;
    // The column is already on screen by the time these arrive.
    if (lastContents) drawIcons(lastContents);
    applyGeometry();
    // Kept locally too, so the next visit from this browser starts right.
    try {
      localStorage.setItem(STORE, JSON.stringify(geometry));
    } catch (e) {
      // Nothing to do.
    }
  }

  function applyGeometry() {
    const style = desktop.style;
    // On the root rather than the desktop, so the splash screen and anything
    // else outside the grid is wearing it too.
    if (geometry.theme) {
      document.documentElement.dataset.theme = geometry.theme;
    } else {
      delete document.documentElement.dataset.theme;
    }
    if (geometry.height !== null) {
      style.setProperty("--text-height", geometry.height + "px");
    } else {
      style.removeProperty("--text-height");
    }
    // Cleared rather than left, and that is not tidiness. The pinned window
    // sets this to nine tenths of the screen; unpinning without taking it back
    // left a docked window nine tenths of the *screen* wide inside a column
    // that is narrower than that, which is a page with scrollbars on it to
    // reach a window it put there itself.
    if (geometry.width !== null) {
      style.setProperty("--text-width", geometry.width + "px");
    } else {
      style.removeProperty("--text-width");
    }
    // Three arrangements, and only one of them can be true at a time.
    //
    //   * **pinned** — along the bottom of the screen, the width of most of it,
    //     the input joined to the log as one block. Where it starts.
    //   * **floating** — dragged out of the layout and lying on the desktop.
    //   * **docked** — back in the grid cell it came from.
    //
    // Pinning gives up the position, so the two cannot disagree about where
    // this window is.
    const pinned = !!geometry.pinned;
    const floating = !pinned && !!geometry.textAt;
    desktop.classList.toggle("text-pinned", pinned);
    desktop.classList.toggle("text-floating", floating);

    place(textwindow, floating ? geometry.textAt : null);
    // The map's size is not carried here: `--map-width` in the stylesheet is
    // the one place that says how big it is, in the grid and out of it. It
    // used to be measured as the map was picked up, which meant a size taken
    // once while it happened to be collapsed was then kept for ever.
    place(mapPanel, geometry.mapAt);
    // Said on the desktop so the stylesheet can keep the shortcuts clear of a
    // pinned map — and stop reserving that room the moment it is carried off,
    // which is the whole reason somebody would carry it off.
    desktop.classList.toggle("map-pinned", !geometry.mapAt);

    if (pinned) {
      // Left to the stylesheet, which centres it and hangs it off the bottom
      // — so a browser being resized needs nothing from here. Only the two
      // measurements nobody else knows are set: how wide it is, and how tall
      // the input turned out to be, which decides where the log stops.
      textwindow.style.width = "";
      textwindow.style.height = "";
      place(form, null);
      form.style.width = "";
      style.setProperty(
        "--text-width",
        geometry.pinnedWidth ? geometry.pinnedWidth + "px" : PINNED_WIDTH
      );
      measureInput();
    } else if (floating) {
      // Out of the grid there is no row to take a size from, so it carries its
      // own. Minimised, it is only as tall as its bar.
      textwindow.style.width = (geometry.width || 420) + "px";
      textwindow.style.height = geometry.minimized
        ? "auto"
        : (geometry.height || 260) + "px";
      // The input belongs to the world window and travels with it; leaving it
      // at the bottom of the screen would split one thing in two.
      const box = textwindow.getBoundingClientRect();
      place(form, { x: geometry.textAt.x, y: geometry.textAt.y + box.height });
      form.style.width = box.width + "px";
    } else {
      textwindow.style.width = "";
      textwindow.style.height = "";
      place(form, null);
      form.style.width = "";
    }

    // The shape does not change — only its angle, and the stylesheet does that
    // from `aria-pressed`. One control in two states rather than two glyphs.
    pin.title = pinned ? "Unpin" : "Pin to the bottom";
    pin.setAttribute("aria-pressed", pinned ? "true" : "false");
    pin.setAttribute(
      "aria-label",
      pinned ? "Unpin the world window from the bottom" : "Pin the world window to the bottom"
    );

    textwindow.classList.toggle("minimized", geometry.minimized);
    desktop.classList.toggle("text-minimized", geometry.minimized);
    minimize.textContent = geometry.minimized ? "+" : "–";
    minimize.title = geometry.minimized ? "Restore" : "Minimize";
    minimize.setAttribute(
      "aria-label",
      (geometry.minimized ? "Restore" : "Minimize") + " the world window"
    );
    // How many faces fit depends on how wide the bar is, and every way the
    // bar changes width — the grip, the browser, pinning — arrives here.
    refitFaces();
  }

  /**
   * Draw the strip again for the room it is already showing.
   *
   * Guarded rather than reaching for `room`: this runs during start-up, when
   * there is no room yet and `room` is a `let` further down the file that has
   * not been reached.
   */
  function refitFaces() {
    if (facesRoom) drawFaces(facesRoom);
  }

  /**
   * Load the room's backdrop without making anybody wait for it.
   *
   * The image is fetched into a detached `Image`, and only painted once the
   * browser has it — so the desktop never shows a half-drawn photograph, and
   * never delays for one either. Until then the desktop keeps its own solid
   * ground, which is a colour the theme already defines.
   */
  let backdropWanted = null;
  function showBackdrop(view) {
    const url = view.background;
    if (!url) {
      paint(desktop, "", view);
      backdropWanted = null;
      return;
    }
    // Already showing it: reframe, which is free, and fetch nothing.
    if (backdropWanted === url) {
      paint(desktop, url, view);
      return;
    }
    backdropWanted = url;
    const image = new Image();
    image.addEventListener("load", function () {
      // Somewhere else by now — a slow picture for a room you have left must
      // not paint itself over the one you are standing in.
      if (backdropWanted !== url) return;
      paint(desktop, url, view);
    });
    // A backdrop that will not load leaves the desktop on its plain ground,
    // which is a perfectly good room to stand in.
    image.addEventListener("error", function () {
      if (backdropWanted === url) paint(desktop, "", view);
    });
    image.src = url;
  }

  /**
   * The open folder under a point, if there is one worth dropping into.
   *
   * Only a window showing a folder, only one whose owner has said this person
   * may change it, and never the folder that is already showing the thing
   * being dragged — dropping something into the window it came out of is a
   * move to where it already is.
   */
  function folderUnder(x, y, dragging) {
    for (const panel of document.querySelectorAll(".detail.detail-folder")) {
      if (panel.dataset.mine !== "1") continue;
      if (String(panel.dataset.dbref) === String(dragging)) continue;
      const box = panel.getBoundingClientRect();
      if (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) {
        return panel;
      }
    }
    return null;
  }

  function clearFolderTargets() {
    for (const panel of document.querySelectorAll(".detail.drop-into")) {
      panel.classList.remove("drop-into");
    }
  }

  /** Put a panel where it was dragged, or hand it back to the layout. */
  function place(panel, at) {
    if (at) {
      panel.classList.add("floating");
      panel.style.left = at.x + "px";
      panel.style.top = at.y + "px";
    } else {
      panel.classList.remove("floating");
      panel.style.left = "";
      panel.style.top = "";
    }
  }

  function setMinimized(value) {
    geometry.minimized = value;
    applyGeometry();
    saveGeometry();
    if (!value) output.scrollTop = output.scrollHeight;
  }

  // Pinned or carried about. Pinning gives up wherever the window had been
  // dragged to, because a pinned window has one place and remembering a second
  // one would only be a way for the two to disagree.
  bind(pin, "click", function () {
    geometry.pinned = !geometry.pinned;
    if (geometry.pinned) {
      geometry.textAt = null;
    } else {
      // Let go exactly where it stood, at the size it already was.
      //
      // Unpinning used to hand it back to the grid, and the grid puts the
      // input in the row *below* — a `--gap` away. That gap is the two coming
      // apart, and it closed again the moment the window was dragged, because
      // dragging is what made it float. So unpinning floats it too, and the
      // input travels with it from the start.
      const box = textwindow.getBoundingClientRect();
      geometry.textAt = { x: Math.round(box.left), y: Math.round(box.top) };
      if (geometry.width === null) geometry.width = Math.round(box.width);
      if (geometry.height === null) geometry.height = Math.round(box.height);
      applyGeometry();
      fitOnScreen();
    }
    applyGeometry();
    saveGeometry();
  });

  bind(minimize, "click", function () {
    setMinimized(!geometry.minimized);
  });

  // Double-clicking the title bar is the other way everyone expects to do it.
  bind(bar, "dblclick", function (event) {
    if (event.target.closest("button")) return;
    setMinimized(!geometry.minimized);
  });

  // Every window on this desktop can be moved, not only the ones that float
  // by default. The world window and the map are dragged by their bars — not
  // by their whole surface, the way the floating windows are, because one is
  // full of text to select and the other of squares to click.
  // A pinned window has one place, so its bar is a label rather than a handle.
  // Refused here rather than by taking the listener away, so that pinning and
  // unpinning is one flag and not a rewiring.
  dragBy(
    bar,
    textwindow,
    null,
    function (at) {
      geometry.textAt = at;
      applyGeometry();
    },
    null,
    function () {
      return !!geometry.pinned;
    }
  );
  dragBy(mapPanel, mapPanel, "#map, .map-title", function (at) {
    geometry.mapAt = at;
  });

  // ---- Resizing ----
  //
  // Four corners, because a window you can only take hold of in one place has
  // to be moved before it can be made bigger in the direction you wanted.
  //
  // The world window is the exception, and only while it is *docked*: the
  // layout pins its bottom and right edges, so the top-left is the only corner
  // with anywhere to go. Dragging any other one would move the grip away from
  // the pointer. Dragged out of the grid it carries its own position, and then
  // all four work — which is why the other three are only shown once it is
  // floating.

  /** Which way each corner grows, as signs on x and y. */
  const CORNERS = [
    { at: "nw", x: -1, y: -1 },
    { at: "ne", x: 1, y: -1 },
    { at: "sw", x: -1, y: 1 },
    { at: "se", x: 1, y: 1 },
  ];

  /**
   * Let an element be resized by dragging any of its corners.
   *
   * `onSize(width, height, left, top)` is handed the whole new box rather than
   * a delta: a corner that moves the top-left changes the position as well as
   * the size, and working that out in one place keeps the two from disagreeing
   * — which is what makes a window appear to jump as it is resized.
   */
  function resizeByCorners(element, least, onSize) {
    for (const corner of CORNERS) {
      const hold = document.createElement("div");
      hold.className = "grip grip-" + corner.at;
      hold.dataset.corner = corner.at;
      element.appendChild(hold);

      let from = null;
      hold.addEventListener("pointerdown", function (event) {
        if (event.button !== 0) return;
        event.preventDefault();
        event.stopPropagation();
        const box = element.getBoundingClientRect();
        from = {
          x: event.clientX,
          y: event.clientY,
          width: box.width,
          height: box.height,
          left: box.left,
          top: box.top,
        };
        hold.setPointerCapture(event.pointerId);
        desktop.classList.add("resizing");
      });
      hold.addEventListener("pointermove", function (event) {
        if (!from) return;
        // Clamped first, then the corner worked out from the size that was
        // actually allowed. The other way round, a window held at its minimum
        // would go on sliding as the pointer kept moving.
        const width = Math.max(
          least.width,
          from.width + (event.clientX - from.x) * corner.x
        );
        const height = Math.max(
          least.height,
          from.height + (event.clientY - from.y) * corner.y
        );
        const left = corner.x < 0 ? from.left + (from.width - width) : from.left;
        const top = corner.y < 0 ? from.top + (from.height - height) : from.top;
        onSize(Math.round(width), Math.round(height), Math.round(left), Math.round(top));
      });
      const done = function (event) {
        if (!from) return;
        from = null;
        desktop.classList.remove("resizing");
        if (event && event.pointerId !== undefined) {
          try {
            hold.releasePointerCapture(event.pointerId);
          } catch (e) {
            // Already released, which is not worth caring about.
          }
        }
        if (onSize.finished) onSize.finished();
      };
      hold.addEventListener("pointerup", done);
      hold.addEventListener("pointercancel", done);
    }
  }

  let drag = null;

  bind(grip, "pointerdown", function (event) {
    if (geometry.minimized) return;
    event.preventDefault();
    const box = textwindow.getBoundingClientRect();
    drag = {
      x: event.clientX,
      y: event.clientY,
      height: box.height,
      width: box.width,
      left: box.left,
      top: box.top,
    };
    grip.setPointerCapture(event.pointerId);
    desktop.classList.add("resizing");
  });

  bind(grip, "pointermove", function (event) {
    if (!drag) return;
    // Up and left are negative, and both should grow the window.
    const height = drag.height - (event.clientY - drag.y);
    const width = drag.width - (event.clientX - drag.x);
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;

    geometry.height = Math.round(Math.max(MIN_HEIGHT, Math.min(height, ceiling)));
    const wide = Math.round(Math.max(MIN_WIDTH, width));
    if (geometry.pinned) {
      // One for one. It used to be two, because a centred window moved both
      // edges at once; anchored into the corner, only the left one moves and
      // doubling made the edge run away from the hand dragging it.
      geometry.pinnedWidth = Math.min(wide, window.innerWidth);
    } else {
      geometry.width = wide;
    }
    if (!geometry.pinned && geometry.textAt) {
      // Grow up and to the left, exactly as it does inside the grid, by moving
      // the corner the grip is holding rather than the one opposite it.
      geometry.textAt = {
        x: Math.round(drag.left - (geometry.width - drag.width)),
        y: Math.round(drag.top - (geometry.height - drag.height)),
      };
    }
    applyGeometry();
  });

  function endDrag(event) {
    if (!drag) return;
    drag = null;
    desktop.classList.remove("resizing");
    if (event && event.pointerId !== undefined && grip.hasPointerCapture(event.pointerId)) {
      grip.releasePointerCapture(event.pointerId);
    }
    saveGeometry();
  }

  bind(grip, "pointerup", endDrag);
  bind(grip, "pointercancel", endDrag);

  // The other three. Shown only once the window is floating — see the note
  // above — and driven through the same geometry the top-left grip writes, so
  // there is one idea of how big this window is however it was made that size.
  const worldSize = function (width, height, left, top) {
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;
    const wide = Math.round(Math.max(MIN_WIDTH, width));
    // Two shapes for two arrangements. Pinning must not take the size somebody
    // chose for the floating window, and unpinning has to give it back.
    if (geometry.pinned) {
      geometry.pinnedWidth = Math.min(wide, window.innerWidth);
    } else {
      geometry.width = wide;
    }
    geometry.height = Math.round(Math.max(MIN_HEIGHT, Math.min(height, ceiling)));
    if (!geometry.pinned && geometry.textAt) geometry.textAt = { x: left, y: top };
    applyGeometry();
  };
  worldSize.finished = saveGeometry;
  resizeByCorners(textwindow, { width: MIN_WIDTH, height: MIN_HEIGHT }, worldSize);

  // The grip is focusable, so the keyboard can resize too.
  bind(grip, "keydown", function (event) {
    const step = event.shiftKey ? 40 : 10;
    const box = textwindow.getBoundingClientRect();
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;
    let handled = true;

    switch (event.key) {
      case "ArrowUp":
        geometry.height = Math.min(box.height + step, ceiling);
        break;
      case "ArrowDown":
        geometry.height = Math.max(box.height - step, MIN_HEIGHT);
        break;
      case "ArrowLeft":
        geometry.width = box.width + step;
        break;
      case "ArrowRight":
        geometry.width = Math.max(box.width - step, MIN_WIDTH);
        break;
      default:
        handled = false;
    }
    if (!handled) return;
    event.preventDefault();
    geometry.height = Math.round(geometry.height !== null ? geometry.height : box.height);
    geometry.width = Math.round(geometry.width !== null ? geometry.width : box.width);
    applyGeometry();
    saveGeometry();
  });

  // A window sized on a large screen must not swallow a small one — and a
  // browser made narrower must not leave it hanging off the side.
  bind(window, "resize", function () {
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;
    if (geometry.height !== null && geometry.height > ceiling) {
      geometry.height = Math.round(ceiling);
    }
    // A page zoomed in or out has a different root font size, and that is
    // what the face floor is measured from.
    faceFloorPx = 0;
    fitOnScreen();
    applyGeometry();
    // The hole is worked out from the room the window has, so a window that
    // changed size gives a different answer — and the picture over it has to
    // be told either way.
    fitScreens();
  });

  loadGeometry();
  applyGeometry();
  // A layout saved on a wider screen, or on another machine entirely, is the
  // other way a window arrives already off the edge. Measured after the first
  // apply, because until then there is nothing on screen to measure.
  fitOnScreen();
  applyGeometry();

  // ---- Talking to the world ----
  //
  // The socket is next door, in shell.js. This desktop can be replaced while
  // it is open, so it must not be able to reach it: everything goes out
  // through the handle the shell gave us, and the lifecycle below is the shell
  // telling this desktop what the socket did.

  function send(message) {
    return ctx.send(message);
  }

  /** The loading box, which belongs to the half that outlives this one. */
  function progress(step, portion) {
    ctx.progress(step, portion);
  }

  function ready() {
    ctx.ready();
  }

  /** The socket is open: the world is reachable and typing is worth doing. */
  function opened() {
    input.disabled = false;
    input.focus();
    progress("Entering the world…", 0.5);
  }

  /** The socket has gone.

      Only the input box, which stops taking what nobody could deliver. What
      has happened is said by the shell, which dims the page — a line here
      would be a line in the window the *world* speaks through, and the next
      thing anybody said would push it out of sight and leave a desktop that
      looked live and answered nothing. */
  function closed() {
    input.disabled = true;
  }

  /** Something worth one line and no interruption — a desktop swapped out
      from under someone should say so, and nothing more than say so.
      Named apart from the `note` that builds a paragraph inside a window:
      two function declarations of one name in one scope is legal, the last
      one wins, and this one lost silently. */
  function sayLine(text) {
    write(text, "system");
  }

  // ---- Falling behind ----
  //
  // The shell asks `/version` and decides what to do with the answer; a
  // stylesheet it swaps by itself, and a new desktop it imports and hands the
  // connection to. Only one case has to be put to the person: a change to the
  // shell or the page around it can only be had by reloading, and a reload
  // throws away every open window and anything half typed into an editor. That
  // is theirs to spend, not the server's, so it is offered rather than taken.

  /** Set once a reload has been offered, so it is not offered twice. */
  let offered = false;

  /** Say the desktop has moved on, and give a way to catch up with it. */
  function offerReload() {
    if (offered) return;
    offered = true;
    const line = document.createElement("div");
    line.className = "line-system";
    line.textContent = "The desktop has been updated. ";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "inline-action";
    button.textContent = "Reload";
    button.title = "Fetch the new desktop. Open windows will be lost.";
    button.addEventListener("click", function () {
      location.reload();
    });
    line.appendChild(button);
    output.appendChild(line);
    output.scrollTop = output.scrollHeight;
  }

  // The last message of each kind that shapes what is on screen, kept so that
  // a desktop replacing this one can be handed what this one was looking at
  // and draw it without asking the world for any of it again. The order is the
  // order they are replayed in: who you are, then how you like it, then where
  // you are.
  const CARRIED = ["hello", "prefs", "room", "map", "shortcuts"];
  const last = {};

  function receive(message) {
    if (CARRIED.indexOf(message.type) !== -1) last[message.type] = message;
    switch (message.type) {
      case "text":
        write(message.text);
        break;
      case "error":
        // Every one of these came from the desktop rather than from the input
        // box: a typed command's refusal comes back as text, on the same
        // channel the command itself went out on. Somebody who did something
        // with the mouse is not watching the log for the answer, so the answer
        // goes where they are looking.
        showDialog({ text: message.text });
        break;
      case "dialog":
        showDialog(message);
        break;
      case "goodbye":
        // The close that follows is a logout, not a connection to be retried.
        // Remembered rather than acted on here, so whatever the server said on
        // the way out is written before the page goes anywhere. The shell is
        // told because the shell is what holds the socket that is about to
        // close, and what decides that a close is an ending.
        ctx.leaving();
        break;
      case "hello":
        progress("Looking around…", 0.75);
        // Here rather than at boot: a hello is sent when the page arrives and
        // again by every world that takes the connections over, so this asks
        // exactly when there is a new answer to be had.
        ctx.checkVersion();
        me = { dbref: message.dbref, name: message.name };
        document.title = message.name + " — GOM";
        if (Array.isArray(message.themes) && message.themes.length) {
          themes = message.themes;
        }
        if (typeof message.password_min === "number") {
          passwordMin = message.password_min;
        }
        if (message.upload) {
          // Taken from the server rather than assumed, so the size this page
          // shrinks a picture to fit is the size the server will actually take.
          limits.maxBytes = message.upload.max_bytes;
          limits.maxPixels = message.upload.max_pixels;
          limits.largestEdge = message.upload.largest_edge;
        }
        break;
      case "room":
        drawRoom(message);
        // There is a room to stand in, so there is something worth showing.
        // Not waited on any longer than this: the backdrop is still arriving,
        // and waiting for it is what made the page slow in the first place.
        ready();
        break;
      case "map":
        drawMap(message);
        break;
      case "panel":
        openPanel(message);
        break;
      case "window":
        openWindow(message);
        break;
      case "editor":
        openEditor(message);
        break;
      case "explorer":
        showExplorer(message);
        break;
      case "sound":
        hearSound(message);
        break;
      case "profiles":
        showProfiles(message);
        break;
      case "history":
        drawPersonHistory(message);
        break;
      case "shortcuts":
        drawShortcuts(message.shortcuts);
        break;
      case "prefs":
        applySavedPrefs(message.ui);
        applyTheme(message.theme);
        break;
      case "pong":
        break;
      // room, icons and map arrive in steps 3.6 and 3.7. Unknown types are
      // ignored so an older page never breaks against a newer server.
      default:
        break;
    }
  }

  // ---- The room ----
  //
  // The server sends a room only when it has changed, so this redraws
  // wholesale rather than trying to work out what moved. A room holds a
  // handful of things, and replacing a handful of nodes is cheaper than
  // reasoning about which one left.

  let room = null;

  function drawRoom(view) {
    room = view;
    title.textContent = view.name;
    drawFaces(view);

    // The background is cropped from the centre: the text window covers the
    // middle, and the detail that matters is at the edges.
    //
    // Fetched *behind* the desktop rather than in front of it. It is the
    // largest thing on the page by a wide margin — a few hundred kilobytes
    // against a few dozen for everything else — and a desktop that waited for
    // it was a desktop that took seconds to appear. The room shows on its
    // plain ground and the picture arrives underneath a moment later.
    showBackdrop(view);

    drawIcons(view.contents);
  }

  // ---- Who is here, on the title bar ----
  //
  // The same people the icon column draws, in a strip after the room's name,
  // so the bar reads as one sentence: this is Limbo, and this is who is in
  // Limbo. They are `<button>`s and that is load-bearing rather than tidy:
  // this bar is a drag handle with no surface filter, so every pointerdown on
  // it starts a drag *unless* the target is inside a button, input, select,
  // textarea, anchor or label. The same list guards the double-click that
  // minimises the window. A span here would drag the window about and
  // minimise it when double-clicked.

  /** Everyone standing here, newest arrival first. */
  function whoIsHere(view) {
    if (!view) return [];
    const people = (view.contents || []).filter(function (c) {
      return c.kind === "player";
    });
    // A crowded room has already had most of its people folded out of
    // `contents` and into the crowd. Reading both keeps this strip agreeing
    // with the count on the map about who is present.
    if (view.crowd && view.crowd.members) people.push(...view.crowd.members);
    return people.sort(newestFirst);
  }

  /** One face. */
  function makeFace(entry) {
    const face = document.createElement("button");
    face.type = "button";
    // No `is-self` any more: every face wears the same ring, so the class had
    // nothing left to style. `entry.is_self` is still in the room message if
    // a distinction is ever wanted again.
    face.className = "bar-face";
    face.dataset.dbref = entry.dbref;
    face.title = entry.name;
    face.setAttribute("aria-label", entry.name);
    if (entry.icon) {
      paint(face, entry.icon, entry);
      face.classList.add("has-image");
    } else {
      // Its own element now, because the name tag below is a second child and
      // `textContent` would take it away again.
      const letter = document.createElement("span");
      letter.className = "bar-initial";
      letter.textContent = initial(entry.name);
      face.appendChild(letter);
    }

    // The name, on a tag across the foot of the circle.
    //
    // How small the lettering goes is the stylesheet's, from the width of the
    // circle it is on. What is said here is only how long the name is, which
    // needs no measuring — a longer one is set smaller so that more of it
    // fits before the ellipsis has to do the rest.
    const tag = document.createElement("span");
    tag.className = "bar-name";
    tag.textContent = entry.name;
    const length = entry.name.length;
    face.dataset.name = length > 10 ? "longest" : length > 6 ? "longer" : "long";
    face.appendChild(tag);
    return face;
  }

  /**
   * Draw the strip, dropping the tail for a count when it will not fit.
   *
   * The shrinking is the stylesheet's — flex takes the faces from full size
   * down to their floor on its own. Only this last step needs measuring, and
   * it is a question about what to draw rather than how big to draw it.
   */
  function drawFaces(view) {
    facesRoom = view;
    const people = whoIsHere(view);
    const floor = faceFloor();
    const space = faces.clientWidth;
    // `+ gap` on both sides: n faces have n-1 gaps between them, so each one
    // costs its own width plus a gap, and the row is owed one gap back.
    const fit =
      floor > 0 ? Math.floor((space + FACE_GAP) / (floor + FACE_GAP)) : people.length;

    let shown = people;
    let folded = 0;
    if (people.length > fit) {
      // One slot goes to the count, so it is never itself the thing cut off.
      shown = people.slice(0, Math.max(0, fit - 1));
      folded = people.length - shown.length;
    }

    // Redrawn only when the answer changes. This runs from `applyGeometry`,
    // which runs on every frame of a drag — rebuilding a row of faces sixty
    // times a second would repaint every picture in it for nothing.
    const key =
      shown.map(function (p) { return p.dbref + ":" + p.icon; }).join(",") +
      "|" + folded;
    if (key === facesDrawn) return;
    facesDrawn = key;

    faces.replaceChildren();
    for (const person of shown) faces.appendChild(makeFace(person));
    if (folded) faces.appendChild(makeMoreFaces(people, folded));
  }

  /** The chip standing for everyone who did not fit. */
  function makeMoreFaces(people, folded) {
    const more = document.createElement("button");
    more.type = "button";
    more.className = "bar-face-more";
    more.textContent = "+" + folded;
    more.title = folded + " more here";
    // Kept on the element, the way the crowd icon keeps its own: opening it
    // needs nothing from the server.
    more.folded = {
      count: folded,
      members: people.slice(people.length - folded),
    };
    return more;
  }

  /**
   * How small a face is allowed to get, asked of the stylesheet rather than
   * written down twice.
   *
   * Measured once. It can only change if the root font size does, which is
   * what the resize handler clears it for.
   */
  function faceFloor() {
    if (faceFloorPx) return faceFloorPx;
    const probe = document.createElement("div");
    probe.style.cssText =
      "position:absolute;visibility:hidden;width:var(--face-small)";
    document.body.appendChild(probe);
    faceFloorPx = probe.getBoundingClientRect().width;
    probe.remove();
    return faceFloorPx;
  }

  /**
   * A face opens that person, the way their icon does: on a double-click.
   *
   * One click opened it, which is not what opening anything else here takes —
   * and a strip of faces is something a pointer crosses on its way to the
   * scrollback, so a single click opened windows nobody asked for.
   */
  bind(faces, "dblclick", function (event) {
    const face = event.target.closest(".bar-face");
    if (!face) return;
    openOrClose(Number(face.dataset.dbref));
  });

  /** And from the keyboard, where a double-click cannot be asked for. */
  bind(faces, "keydown", function (event) {
    if (event.key !== "Enter") return;
    const face = event.target.closest(".bar-face");
    if (!face) return;
    event.preventDefault();
    openOrClose(Number(face.dataset.dbref));
  });

  /** The count is a control rather than a person, so one click is enough. */
  bind(faces, "click", function (event) {
    const chip = event.target.closest(".bar-face-more");
    if (chip && chip.folded) openCrowd(chip.folded);
  });

  /** Everyone the title bar's count stands for. */
  function openCrowd(crowd) {
    const made = makeWindow({
      key: "crowd",
      title: crowd.count + " more here",
    });
    const list = document.createElement("ul");
    list.className = "detail-list";
    for (const person of crowd.members) {
      const item = document.createElement("li");
      item.textContent = person.name + (person.connected ? "" : " (asleep)");
      item.addEventListener("dblclick", function () {
        send({ type: "open", dbref: person.dbref });
      });
      list.appendChild(item);
    }
    made.body.appendChild(list);
  }

  /** The first letter of a name, for an object with no icon of its own. */
  function initial(name) {
    const trimmed = (name || "?").trim();
    return trimmed ? Array.from(trimmed)[0].toUpperCase() : "?";
  }

  /** The last set the server sent, so the column can be redrawn without it. */
  let lastContents = null;

  /**
   * The order icons are laid out in when nobody has moved them.
   *
   * "default" is the order the server sent, which is by dbref — the order they
   * came into existence. That is not an order anybody chose, which is why the
   * others are on offer.
   */
  function arranged(contents) {
    const list = contents.slice();
    if (geometry.arrange === "name") {
      list.sort(function (a, b) {
        return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
      });
    } else if (geometry.arrange === "arrival") {
      list.sort(newestFirst);
    }
    return list;
  }

  /**
   * Newest first, and anything that has never moved sorts last rather than
   * pretending to have arrived at the dawn of the world.
   *
   * Lifted out of `arranged` when the title bar wanted the same order: two
   * copies of a comparator are two chances for the icon column and the faces
   * above it to disagree about who arrived when.
   */
  function newestFirst(a, b) {
    const at = a.arrived || "";
    const bt = b.arrived || "";
    if (at === bt) return a.dbref - b.dbref;
    if (!at) return 1;
    if (!bt) return -1;
    return bt < at ? -1 : 1;
  }

  // ---- Where things sit, for everybody ----
  //
  // A desktop position used to be yours alone, kept in your own layout. It is
  // the room's now: it lives on the object, arrives with the room, and moving
  // something moves it on every screen in that room. Arranging a room is
  // arranging it for whoever is standing in it, which is the point and also
  // the thing to remember.

  /**
   * Bring a position onto the screen it is about to be drawn on.
   *
   * Shared positions and different screens do not agree by themselves: a thing
   * put down at the right-hand edge of a wide window is off the side of a
   * narrow one, and an icon nobody can see is an icon nobody can move back.
   * So it is pulled in until it touches the edge and stops there.
   */
  function onScreen(at, size) {
    // Coerced, because a size read back off an element is a string and
    // "64" + 28 is "6428" — a number that would push every icon to the corner.
    const edge = (Number(size) || 64) + 28;
    return {
      x: Math.max(0, Math.min(at.x, window.innerWidth - edge)),
      y: Math.max(0, Math.min(at.y, window.innerHeight - edge)),
    };
  }

  /**
   * Tell the world where things were put, in one message.
   *
   * Rounded here, at the edge, because here is where it stops being the
   * page's business. A box measured on screen is a float — `getBoundingClientRect`
   * answers 55.5 as readily as 55 — and the world stores a whole number of
   * pixels, so an unrounded drag was refused outright with "invalid type:
   * floating point `55.5`, expected i64" and the icon sprang back.
   *
   * At the boundary rather than in each caller: there is one place where these
   * leave the page, and a rule applied anywhere else is a rule the next caller
   * will forget.
   */
  function reportPlaces(places) {
    if (!places.length) return;
    send({
      type: "place_icons",
      at: places.map(function (spot) {
        return {
          dbref: Math.round(spot.dbref),
          x: Math.round(spot.x),
          y: Math.round(spot.y),
        };
      }),
    });
  }

  /**
   * Every so often, bring back anything that has ended up off the screen.
   *
   * A safety net rather than the rule. Nothing here is *supposed* to be able
   * to leave the screen — dragging clamps, and a shared position is pulled in
   * before it is drawn — but positions are shared between people whose windows
   * are not the same size, and a browser window can be made smaller at any
   * moment with everything already placed. Something unreachable is something
   * nobody can drag back, so it does not wait for somebody to notice.
   *
   * Two minutes: often enough that a thing is not lost for a session, rare
   * enough to be free. It runs on a timer rather than on `resize` because
   * resizing fires continuously while a window is being dragged, and a room
   * rearranged sixty times a second for everybody in it would be far worse
   * than an icon out of sight for a minute.
   */
  const SWEEP_EVERY = 120000;

  function sweepIntoView() {
    // Windows are yours, so this only moves them.
    for (const panel of windows.values()) {
      const box = panel.getBoundingClientRect();
      if (box.width === 0 && box.height === 0) continue;
      const x = Math.max(0, Math.min(box.left, window.innerWidth - 80));
      const y = Math.max(0, Math.min(box.top, window.innerHeight - 40));
      if (Math.round(x) === Math.round(box.left) && Math.round(y) === Math.round(box.top)) {
        continue;
      }
      panel.style.left = x + "px";
      panel.style.top = y + "px";
      rememberWindow(panel.dataset.windowKey, { x: x, y: y });
      saveGeometry();
    }

    // Icons are the room's, so moving one moves it for everybody — which is
    // why only one that is genuinely outside is touched, and not merely one
    // that would sit differently on this screen.
    const corrected = [];
    for (const entry of lastContents || []) {
      if (!entry.at) continue;
      const pulled = onScreen(entry.at, entry.size);
      if (pulled.x !== entry.at.x || pulled.y !== entry.at.y) {
        corrected.push({ dbref: entry.dbref, x: pulled.x, y: pulled.y });
      }
    }
    reportPlaces(corrected);
  }

  every(SWEEP_EVERY, sweepIntoView);

  /** Lay the icons out in rows across the desktop, and remember where. */
  /**
   * The grid icons snap to, defined once.
   *
   * It used to live inside `snapToGrid` as four locals, which was fine while
   * snapping was the only thing that knew about it — and stopped being fine
   * the moment somebody else arrived and needed a slot of their own.
   */
  const GRID = { step: 96, top: 90, left: 20, bottom: 140 };

  function perColumn() {
    return Math.max(
      1,
      Math.floor((window.innerHeight - GRID.top - GRID.bottom) / GRID.step)
    );
  }

  /** Where the nth slot is, filling a column before starting the next. */
  function slotAt(index) {
    const down = perColumn();
    return {
      x: GRID.left + Math.floor(index / down) * GRID.step,
      y: GRID.top + (index % down) * GRID.step,
    };
  }

  /** How many slots there are before the desktop has simply run out. */
  function slotCount() {
    const across = Math.max(
      1,
      Math.floor((window.innerWidth - GRID.left) / GRID.step)
    );
    return perColumn() * across;
  }

  /**
   * The space an icon takes up, as a box at a position.
   *
   * Never narrower than the step it snaps to: two icons a grid step apart do
   * not touch, and it is that gap which makes an arrangement look deliberate
   * rather than merely non-overlapping.
   */
  function iconBox(at, size) {
    const edge = Math.max(GRID.step, (size || 64) + 12);
    return { x: at.x, y: at.y, edge: edge };
  }

  function boxesOverlap(a, b) {
    return (
      a.x < b.x + b.edge &&
      b.x < a.x + a.edge &&
      a.y < b.y + b.edge &&
      b.y < a.y + a.edge
    );
  }

  /**
   * Where the room currently says each icon is.
   *
   * Read from the last room rather than kept, because the room is the record.
   * Two copies of one answer would disagree the first time a push was missed.
   */
  function placedNow() {
    const at = {};
    for (const entry of lastContents || []) {
      if (entry.at) at[entry.dbref] = entry.at;
    }
    return at;
  }

  /**
   * Remember where a window was put and how big it was made.
   *
   * Keyed the way the window is keyed, so the properties window for one object
   * and the script editor for the same object are two windows with two places
   * — which is what they are on screen.
   */
  function rememberWindow(key, box) {
    const keys = Object.keys(geometry.windows);
    if (!geometry.windows[key] && keys.length >= MAX_REMEMBERED_WINDOWS) {
      // The oldest goes back to the cascade rather than the layout growing
      // without limit, exactly as an icon does.
      delete geometry.windows[keys[0]];
    }
    // Merged, because moving a window says nothing about its size and
    // resizing says nothing about where it was put. Whichever half is not
    // being reported keeps what it had.
    const was = geometry.windows[key] || {};
    const keep = function (given, before) {
      return typeof given === "number" ? Math.round(given) : before;
    };
    geometry.windows[key] = {
      x: keep(box.x, was.x),
      y: keep(box.y, was.y),
      w: keep(box.w, was.w),
      h: keep(box.h, was.h),
    };
    // Deliberately not saved here. A drag reports sixty positions a second and
    // only the last is where the window was left, so the caller saves once
    // when the pointer is let go — which is what `dragBy` already does.
  }

  /**
   * The part of the page a window may fill.
   */
  function desktopArea() {
    return { x: 0, y: 0, w: window.innerWidth, h: window.innerHeight };
  }

  /** Windows filling the screen, and the box each had before it did. */
  const restoreTo = new Map();

  /**
   * The outline that says where a dragged window would land.
   *
   * One element, reused, because there is only ever one drag. Made the first
   * time it is wanted rather than at startup: a page nobody drags a window on
   * should not carry it.
   */
  let snapHint = null;

  function showSnap(area) {
    if (!snapHint) {
      snapHint = document.createElement("div");
      snapHint.id = "snap-hint";
      snapHint.setAttribute("aria-hidden", "true");
      desktop.appendChild(snapHint);
    }
    snapHint.style.left = area.x + "px";
    snapHint.style.top = area.y + "px";
    snapHint.style.width = area.w + "px";
    snapHint.style.height = area.h + "px";
    snapHint.hidden = false;
  }

  function hideSnap() {
    if (snapHint) snapHint.hidden = true;
  }

  /**
   * Fill a region, remembering what to go back to.
   *
   * One function for maximising and for snapping to an edge, because they are
   * the same act with different rectangles — and a window that had been
   * snapped and was then maximised must still go back to where it was before
   * either, not to the half of the screen it was in.
   */
  function fillWith(key, panel, area) {
    if (!restoreTo.has(key)) {
      const box = panel.getBoundingClientRect();
      restoreTo.set(key, { x: box.left, y: box.top, w: box.width, h: box.height });
    }
    panel.classList.add("filled");
    settle(panel);
    panel.style.left = area.x + "px";
    panel.style.top = area.y + "px";
    panel.style.width = area.w + "px";
    panel.style.height = area.h + "px";
  }

  /** Put it back where it was before it filled anything. */
  function unfill(key, panel) {
    const was = restoreTo.get(key);
    if (!was) return false;
    restoreTo.delete(key);
    panel.classList.remove("filled");
    settle(panel);
    panel.style.left = was.x + "px";
    panel.style.top = was.y + "px";
    panel.style.width = was.w + "px";
    panel.style.height = was.h + "px";
    return true;
  }

  /**
   * Let a window travel to where it is being put, for a moment.
   *
   * On only while it is being placed. A transition left on the window would
   * fight every drag afterwards, so the pointer would lead and the window
   * would follow a tenth of a second behind it.
   */
  function settle(panel) {
    panel.classList.add("settling");
    after(150, function () {
      panel.classList.remove("settling");
    });
  }

  /** Maximise, or put back if it is already filling something. */
  function toggleFill(key, panel) {
    if (!unfill(key, panel)) fillWith(key, panel, desktopArea());
  }

  /**
   * Which half a window dragged to an edge should take, if any.
   *
   * The pointer decides, not the window's own box: a window is wide and its
   * edge crosses the screen's long before somebody means it to.
   */
  function edgeAt(x, y) {
    const area = desktopArea();
    const reach = 12;
    if (y <= reach) return area;
    if (x <= reach) return { x: 0, y: 0, w: Math.round(area.w / 2), h: area.h };
    if (x >= window.innerWidth - reach) {
      const half = Math.round(area.w / 2);
      return { x: area.w - half, y: 0, w: half, h: area.h };
    }
    return null;
  }

  /** What was remembered for a window, if it is still worth using. */
  function placeOf(key) {
    const at = geometry.windows[key];
    if (!at || typeof at.x !== "number" || typeof at.y !== "number") return null;
    // A window remembered on a wider screen must not open off the edge of a
    // narrower one, where there would be no way to take hold of it.
    const room = { w: window.innerWidth, h: window.innerHeight };
    return {
      x: Math.max(0, Math.min(at.x, room.w - 120)),
      y: Math.max(0, Math.min(at.y, room.h - 60)),
      w: typeof at.w === "number" ? at.w : null,
      h: typeof at.h === "number" ? at.h : null,
    };
  }

  function snapToGrid(contents) {
    // Told to the room rather than kept here, so everybody standing in it sees
    // the same tidy desktop rather than only the person who tidied it.
    reportPlaces(
      contents.map(function (entry, at) {
        const spot = slotAt(at);
        return { dbref: entry.dbref, x: spot.x, y: spot.y };
      })
    );
  }

  /**
   * Give an icon nobody has placed a slot of its own.
   *
   * Somebody who connects after the icons have been arranged has no position,
   * so their icon fell back into the column — which is in the same corner the
   * grid starts in, underneath the icons already there. A desktop that had
   * been tidied got untidy again every time anybody arrived.
   *
   * Only once something *has* been placed: with an empty layout the column is
   * the arrangement, and it neither overlaps nor needs help.
   */
  function placeNewcomers(entries) {
    const placed = placedNow();
    if (!Object.keys(placed).length) return;

    const sizeOf = {};
    for (const entry of entries) sizeOf[entry.dbref] = entry.size || 64;

    // Where things already are, as the space they actually take up — not as
    // the grid slot they happen to be nearest.
    //
    // Asking for the nearest slot was wrong in both directions. An icon
    // dragged *between* slots claimed one and covered as many as four, so the
    // ones beside it still read as free. And an icon dragged below the last
    // row had no nearest slot at all: the answer was "not on the grid", which
    // was then treated as "taking up no room", and the next thing to arrive
    // was put straight on top of it. Dropping something while your own icon
    // sat low on the desktop did exactly that, every time.
    const boxes = [];
    for (const key of Object.keys(placed)) {
      boxes.push(iconBox(onScreen(placed[key], sizeOf[key]), sizeOf[key]));
    }

    const most = slotCount();
    const fresh = [];
    for (const entry of entries) {
      if (placed[entry.dbref]) continue;
      const size = sizeOf[entry.dbref];
      // The first slot whose space is genuinely clear, which is the nearest
      // one to where the grid starts — so a hole left by somebody who has
      // gone is filled before the arrangement grows.
      let slot = 0;
      let at = slotAt(slot);
      // Bounded by how many slots there are *plus* how many are being placed,
      // rather than by the slot count alone. Stopping at the count left every
      // icon past it holding the same position — which is stacking, the very
      // thing this loop exists to avoid — where carrying on gives each one a
      // place of its own, off the side of a full desktop.
      const limit = most + entries.length;
      while (slot < limit && boxes.some((box) => boxesOverlap(iconBox(at, size), box))) {
        slot++;
        at = slotAt(slot);
      }
      boxes.push(iconBox(at, size));
      // Put there *now*, not when the room says so.
      //
      // Placed icons are positioned and unplaced ones are laid out by the icon
      // column, and the two know nothing about each other — so an icon waiting
      // for its position to come back from the server sits in the column,
      // underneath whatever is already placed over that corner of the screen.
      // A round trip is not long, but arriving is exactly when it happens: your
      // own icon is new to every room you walk into.
      entry.at = { x: at.x, y: at.y };
      fresh.push({ dbref: entry.dbref, x: at.x, y: at.y });
    }
    // Told to the room, which sends it back and draws it. One extra turn, and
    // in exchange there is one record of where things are rather than one per
    // person looking.
    reportPlaces(fresh);
  }

  function drawIcons(contents) {
    // Things only. Who is standing here is drawn on the world window's title
    // bar, and drawing them twice made the busiest part of the screen the one
    // with the least in it that you could pick up and move.
    lastContents = contents.filter(function (entry) {
      return entry.kind !== "player";
    });
    const order = arranged(lastContents);
    placeNewcomers(order);
    spreadOut(order);
    icons.replaceChildren();
    for (const entry of order) {
      icons.appendChild(makeIcon(entry));
    }
  }

  /**
   * Move apart any placed icons that would be drawn on top of one another.
   *
   * A position belongs to the room and is the same on every screen in it, but
   * `onScreen` pulls one onto the screen it is being drawn on — and two icons
   * a comfortable distance apart on a wide screen clamp to the *same* place on
   * a narrow one, where they sit exactly on top of each other and stay there.
   *
   * Fixed for this screen and this screen only: nothing here is reported. The
   * room's record is what somebody arranged, and letting whoever happens to
   * have the narrowest window rewrite it for everybody would be a worse bug
   * than the one being fixed.
   */
  function spreadOut(entries) {
    const boxes = [];
    const most = slotCount() + entries.length;
    for (const entry of entries) {
      if (!entry.at) continue;
      const size = entry.size || 64;
      let at = onScreen(entry.at, size);
      if (boxes.some((box) => boxesOverlap(iconBox(at, size), box))) {
        let slot = 0;
        let free = slotAt(slot);
        while (slot < most && boxes.some((box) => boxesOverlap(iconBox(free, size), box))) {
          slot++;
          free = slotAt(slot);
        }
        at = free;
        entry.at = { x: at.x, y: at.y };
      }
      boxes.push(iconBox(at, size));
    }
  }

  /**
   * @param options.placeable  false for an icon inside a window, which belongs
   *                           to that window rather than to the desktop — it
   *                           must not take a position somebody dragged it to
   *                           on the desktop, and must not be draggable off it.
   */
  function makeIcon(entry, options) {
    const placeable = !options || options.placeable !== false;
    const cell = document.createElement("div");
    cell.className = "icon icon-" + entry.kind;
    if (entry.is_self) cell.classList.add("icon-self");
    if (entry.is_picture) cell.classList.add("icon-picture");
    // A character who has closed their window is still standing here.
    if (!entry.connected) cell.classList.add("icon-asleep");
    cell.dataset.dbref = entry.dbref;
    cell.dataset.name = entry.name;
    cell.tabIndex = 0;
    cell.title = entry.connected ? entry.name : entry.name + " (asleep)";

    const art = document.createElement("div");
    art.className = "icon-art";
    // An owner-set size applies to the art, not the label, so long names do
    // not push the column about.
    if (entry.size) {
      art.style.width = entry.size + "px";
      art.style.height = entry.size + "px";
      cell.dataset.size = entry.size;
    }
    if (entry.icon) {
      paint(art, entry.icon, entry);
      art.classList.add("has-image");
    } else {
      art.textContent = initial(entry.name);
    }

    const label = document.createElement("span");
    label.className = "icon-label";
    label.textContent = entry.name;

    cell.append(art, label);

    if (!placeable) {
      // Inside a window. It opens where it sits, and — since a person's window
      // shows what they are carrying — it can be dragged out of one and into
      // another. What it cannot do is be *left* somewhere: a shelf is a list,
      // and there is nowhere in a list to put something down.
      cell.addEventListener("dblclick", function () {
        send({ type: "open", dbref: entry.dbref });
      });
      dragOffShelf(cell, entry.dbref);
      return cell;
    }

    // Where the room says it is, not where this browser last saw it. Pulled
    // onto the screen first: the position is shared and screens are not.
    if (entry.at) {
      const at = onScreen(entry.at, entry.size);
      // Fixed rather than absolute, so an icon can be put anywhere on the
      // desktop instead of only inside the column it started in.
      cell.classList.add("placed");
      cell.style.left = at.x + "px";
      cell.style.top = at.y + "px";
    }
    dragIcon(cell, entry.dbref);
    return cell;
  }

  /**
   * Let an icon be picked up and put down somewhere else.
   *
   * Nothing happens until the pointer has actually travelled, so a click still
   * opens what it lands on and a double-click still works. Without that,
   * every icon on the desktop would become impossible to open.
   */
  const DRAG_THRESHOLD = 4;

  function dragIcon(cell, dbref) {
    let from = null;
    cell.addEventListener("pointerdown", function (event) {
      if (event.button !== 0) return;
      const box = cell.getBoundingClientRect();
      from = {
        x: event.clientX,
        y: event.clientY,
        dx: event.clientX - box.left,
        dy: event.clientY - box.top,
        moving: false,
      };
      cell.setPointerCapture(event.pointerId);
    });
    cell.addEventListener("pointermove", function (event) {
      if (!from) return;
      if (!from.moving) {
        const travelled =
          Math.abs(event.clientX - from.x) + Math.abs(event.clientY - from.y);
        if (travelled < DRAG_THRESHOLD) return;
        from.moving = true;
        cell.classList.add("placed", "dragging");
      }
      event.preventDefault();
      cell.style.left = Math.max(0, event.clientX - from.dx) + "px";
      cell.style.top = Math.max(0, event.clientY - from.dy) + "px";
      // Say where it would land before it lands there.
      const folder = folderUnder(event.clientX, event.clientY, dbref);
      clearFolderTargets();
      if (folder) folder.classList.add("drop-into");
    });
    const drop = function (event) {
      if (!from) return;
      const moved = from.moving;
      from = null;
      cell.classList.remove("dragging");
      if (event.pointerId !== undefined && cell.hasPointerCapture(event.pointerId)) {
        cell.releasePointerCapture(event.pointerId);
      }
      if (!moved) return;
      // Dropped on an open folder, which means put it in there rather than
      // leave it where the pointer stopped. Worked out from where the *pointer*
      // is, not the icon: an icon is a good deal bigger than the point
      // somebody aimed with, and a corner of it overlapping a window is not
      // the same as meaning to drop it there.
      const folder = folderUnder(event.clientX, event.clientY, dbref);
      clearFolderTargets();
      if (folder) {
        send({ type: "put_in", dbref: dbref, into: Number(folder.dataset.dbref) });
        return;
      }
      // Told to the room, so it lands in the same place on every screen in it.
      // Pulled onto this screen first, so a thing cannot be pushed somewhere
      // it can be seen from here and nowhere else.
      const box = cell.getBoundingClientRect();
      const at = onScreen({ x: box.left, y: box.top }, cell.dataset.size);
      reportPlaces([{ dbref: Number(dbref), x: at.x, y: at.y }]);
    };
    cell.addEventListener("pointerup", drop);
    cell.addEventListener("pointercancel", drop);
  }

  /**
   * Drag something out of a window it is sitting inside.
   *
   * The other half of dropping something into one. Dropped on another window,
   * it goes in there; dropped on the desktop, it goes to the floor of the
   * room, which is what "out" means for something somebody is carrying.
   *
   * Deliberately not `dragIcon`. That one moves an icon the room has placed
   * and reports where it was left; this one has nowhere to be left, because a
   * shelf lays its icons out itself and would put this one straight back.
   */
  function dragOffShelf(cell, dbref) {
    let start = null;
    let ghost = null;
    cell.addEventListener("pointerdown", function (event) {
      if (event.button !== 0) return;
      start = { x: event.clientX, y: event.clientY, moving: false };
      cell.setPointerCapture(event.pointerId);
    });
    cell.addEventListener("pointermove", function (event) {
      if (!start) return;
      if (!start.moving) {
        const travelled =
          Math.abs(event.clientX - start.x) + Math.abs(event.clientY - start.y);
        if (travelled < DRAG_THRESHOLD) return;
        start.moving = true;
        // A copy follows the pointer. Moving the icon itself would mean moving
        // a cell out of a grid that is about to lay itself out again.
        ghost = cell.cloneNode(true);
        ghost.classList.add("dragging", "placed");
        document.body.appendChild(ghost);
      }
      event.preventDefault();
      ghost.style.left = event.clientX - 30 + "px";
      ghost.style.top = event.clientY - 30 + "px";
      const folder = folderUnder(event.clientX, event.clientY, dbref);
      clearFolderTargets();
      if (folder) folder.classList.add("drop-into");
    });
    const drop = function (event) {
      if (!start) return;
      const moved = start.moving;
      start = null;
      if (ghost) {
        ghost.remove();
        ghost = null;
      }
      if (event.pointerId !== undefined && cell.hasPointerCapture(event.pointerId)) {
        cell.releasePointerCapture(event.pointerId);
      }
      if (!moved) return;
      const folder = folderUnder(event.clientX, event.clientY, dbref);
      clearFolderTargets();
      if (folder) {
        send({ type: "put_in", dbref: dbref, into: Number(folder.dataset.dbref) });
        return;
      }
      // Onto the desktop, which is the floor of the room. Refused by the world
      // if this person may not — the same `put_in` and the same rule as every
      // other way of moving something.
      if (room && room.dbref !== undefined) {
        send({ type: "put_in", dbref: dbref, into: room.dbref });
      }
    };
    cell.addEventListener("pointerup", drop);
    cell.addEventListener("pointercancel", drop);
  }

  // ---- Arranging the icons ----
  //
  // A right-click menu, because that is where a desktop keeps this. If the
  // browser will not give us the event we lose nothing: the icons still drag,
  // and everything here can be reached by dragging them by hand.

  const ARRANGEMENTS = [
    { key: "name", label: "Sort alphabetically" },
    { key: "arrival", label: "Sort by arrival time" },
    { key: "grid", label: "Snap to grid" },
    { key: "default", label: "Default order" },
  ];

  let openMenu = null;

  function closeMenu() {
    if (!openMenu) return;
    openMenu.remove();
    openMenu = null;
  }

  function arrangeIcons(how) {
    if (how === "grid") {
      // Positions of its own, so it stays put rather than reflowing.
      if (lastContents) snapToGrid(arranged(lastContents));
    } else {
      geometry.arrange = how;
      saveGeometry();
      // Sorting puts everything back in the flow, which for a shared desktop
      // means telling the room to forget where things were rather than this
      // browser forgetting its own copy. `-1` is how the world spells "nobody
      // has placed this".
      if (lastContents) {
        reportPlaces(
          lastContents
            .filter(function (entry) {
              return entry.at;
            })
            .map(function (entry) {
              return { dbref: entry.dbref, x: -1, y: -1 };
            })
        );
      }
    }
    if (lastContents) drawIcons(lastContents);
  }

  /**
   * A menu at a point, built from whatever was asked for.
   *
   * @param items  { label, run, current }
   */
  function showMenu(x, y, items) {
    closeMenu();
    const menu = document.createElement("div");
    menu.className = "menu";
    menu.setAttribute("role", "menu");
    for (const item of items) {
      const choice = document.createElement("button");
      choice.type = "button";
      choice.className = "menu-item";
      choice.setAttribute("role", "menuitem");
      choice.textContent = item.label;
      if (item.current) choice.classList.add("menu-current");
      choice.addEventListener("click", function () {
        item.run();
        closeMenu();
      });
      menu.appendChild(choice);
    }
    // Above everything, and taken from the same counter the windows use
    // rather than guessed at in the stylesheet. A fixed number worked until
    // twenty windows had been opened or raised — after which right-clicking
    // an icon *inside* a window put the menu behind it, which is exactly the
    // case the menu was extended to cover.
    //
    // Nothing can climb over it while it is open: a menu closes on the next
    // click anywhere, and raising a window takes a click.
    menu.style.zIndex = String(++topmost);
    document.body.appendChild(menu);
    // Nudged back on screen if it opened near an edge.
    const box = menu.getBoundingClientRect();
    menu.style.left = Math.min(x, window.innerWidth - box.width - 6) + "px";
    menu.style.top = Math.min(y, window.innerHeight - box.height - 6) + "px";
    openMenu = menu;
  }

  /** What a right-click on the desktop itself offers: how to lay icons out. */
  /**
   * What a right-click on the desktop itself offers.
   *
   * The room's own properties first, because the desktop *is* the room — its
   * background, its description and its name are all set there, and until now
   * the only way to reach them was to find the room on the map and right-click
   * that instead. Offered only to somebody who can act on them.
   */
  function desktopMenu() {
    const items = [];
    if (room && room.mine) {
      items.push({
        label: "Room properties",
        run: function () {
          send({ type: "properties", dbref: room.dbref });
        },
      });
    }
    return items.concat(arrangeMenu());
  }

  function arrangeMenu() {
    return ARRANGEMENTS.map(function (item) {
      return {
        label: item.label,
        current: item.key === geometry.arrange && item.key !== "grid",
        run: function () {
          arrangeIcons(item.key);
        },
      };
    });
  }

  /**
   * What a right-click on a thing offers.
   *
   * Properties matters more than it looks: an object that answers its own
   * double-click can open something that is not a window — or, if it decides
   * there is nothing to show, nothing at all — and then there is no title bar
   * to carry the properties control. This is the way in that always exists.
   */
  function objectMenu(dbref, name) {
    return [
      {
        label: "Open",
        run: function () {
          send({ type: "open", dbref: dbref });
        },
      },
      {
        label: "Properties of " + name,
        run: function () {
          send({ type: "properties", dbref: dbref });
        },
      },
    ];
  }

  // On the document rather than the desktop: a window is appended to the body,
  // so an icon inside a folder would never reach a listener on the desktop.
  bind(document, "contextmenu", function (event) {
    if (openMenu) closeMenu();

    // A thing, wherever it is being shown — in the room, on the shortcut bar,
    // or inside a folder somebody has opened.
    const thing = event.target.closest(
      ".icon[data-dbref], .shortcut[data-dbref], .map-cell[data-dbref]"
    );
    if (thing) {
      event.preventDefault();
      showMenu(
        event.clientX,
        event.clientY,
        objectMenu(Number(thing.dataset.dbref), thing.dataset.name || "it")
      );
      return;
    }

    // A field in a settings table. Checked before the bail-out below, the
    // same way the icon check is: the browser's menu is right for most of a
    // window, and this is the one place inside one with something better to
    // offer.
    const field = event.target.closest("[data-attribute]");
    if (field) {
      const menu = attributeMenu(field);
      if (menu.length) {
        event.preventDefault();
        showMenu(event.clientX, event.clientY, menu);
        return;
      }
    }

    // Inside a window or the text log, the browser's own menu is the right
    // one: that is where copy and paste live.
    if (event.target.closest(".detail, #textwindow, #inputbar, #map")) return;
    if (!event.target.closest("#desktop")) return;

    event.preventDefault();
    showMenu(event.clientX, event.clientY, desktopMenu());
  });

  bind(window, "pointerdown", function (event) {
    if (openMenu && !event.target.closest(".menu")) closeMenu();
  });
  bind(window, "keydown", function (event) {
    if (event.key === "Escape") closeMenu();
  });

  // The same menu, from a keyboard. A right-click is not a gesture everybody
  // has — and the buttons this replaced *were* reachable by tabbing to them, so
  // taking them away without this would have taken the editors away from
  // anybody not using a mouse.
  bind(document, "keydown", function (event) {
    const wanted = event.key === "ContextMenu" || (event.shiftKey && event.key === "F10");
    if (!wanted) return;
    const field = event.target.closest && event.target.closest("[data-attribute]");
    if (!field) return;
    const menu = attributeMenu(field);
    if (!menu.length) return;
    event.preventDefault();
    // Beside the field rather than under the pointer, because there is no
    // pointer.
    const box = field.getBoundingClientRect();
    showMenu(box.left, box.bottom, menu);
  });

  /**
   * What to offer on an attribute in a settings table.
   *
   * One item, and only for something the viewer may change — the server has
   * already decided that per attribute, so this is reading an answer rather
   * than making one.
   *
   * Which editor is a question about the attribute, not about the object: a
   * script wants colour and line numbers, a picture wants a zoom and a
   * crosshair, and everything else — a paragraph, a number, a choice, a line —
   * wants a box the right shape, which the value editor builds from what the
   * registry says the attribute is.
   */
  function attributeMenu(field) {
    const name = field.dataset.attribute;
    const dbref = Number(field.dataset.dbref);
    if (!name || !field.dataset.editable) return [];
    return [
      {
        label: "Edit " + name,
        run: function () {
          send({ type: "edit", dbref: dbref, kind: editorKindFor(name), what: name });
        },
      },
    ];
  }

  /** Attributes the picture editor is the right window for. */
  const PICTURE_ATTRS = ["PICTURE", "ICON", "BACKGROUND", "ZOOM", "FOCUS_X", "FOCUS_Y"];

  function editorKindFor(name) {
    if (name === "SCRIPT") return "script";
    if (PICTURE_ATTRS.indexOf(name) !== -1) return "picture";
    return "value";
  }

  /** Double-clicking an object opens it, as on a desktop. */
  bind(icons, "dblclick", function (event) {
    const cell = event.target.closest(".icon");
    if (!cell) return;
    openOrClose(Number(cell.dataset.dbref));
  });

  // The keyboard equivalent of a double-click.
  //
  // Enter, and *not* Space. An icon keeps focus after being clicked, so a
  // space typed on the way to the command line was reaching this and shutting
  // the window that had just been opened — which is what "it closes when you
  // click the icons" turned out to mean. Space is a typing key.
  bind(icons, "keydown", function (event) {
    if (event.key !== "Enter") return;
    const cell = event.target.closest(".icon");
    if (!cell) return;
    event.preventDefault();
    openOrClose(Number(cell.dataset.dbref));
  });

  /**
   * Windows this gesture opened, so this gesture can put them away.
   *
   * By object, because that is what a double-click names. The *key* is what
   * goes in, because a key names one window and an object may have several.
   */
  const openedByClick = new Map();

  /**
   * Open the thing, or put it away if this same gesture is what opened it.
   *
   * The gesture that opens something is the obvious one for closing it again,
   * and a desktop where the way to shut a window is to hunt for its corner
   * cross is a desktop that makes you hunt.
   *
   * But **only what it opened itself**, and that is the part this got wrong
   * twice. It used to close any window standing for the object — so
   * double-clicking an icon while its properties were open shut the properties
   * instead of opening the folder, and a window somebody had opened from the
   * settings control or from a menu was closed by a gesture that had never
   * opened it. A window is put away by whatever put it there.
   */
  function openOrClose(dbref) {
    const key = openedByClick.get(dbref);
    if (key && windows.has(key)) {
      closeWindow(key);
      openedByClick.delete(dbref);
      return;
    }
    // Stale: closed by its own cross, or never opened. Ask again.
    openedByClick.delete(dbref);
    watchFor = dbref;
    send({ type: "open", dbref: dbref });
  }

  /**
   * The object whose window we asked for and have not seen arrive yet.
   *
   * The page cannot know which window a double-click will produce — the world
   * decides that from the object's view — so it notes what it asked about and
   * claims the next window that comes back for it.
   */
  let watchFor = null;

  /** Called by `makeWindow` once a window exists, to record whose it is. */
  function noteOpened(key, dbref) {
    if (watchFor === null || dbref !== watchFor) return;
    openedByClick.set(dbref, key);
    watchFor = null;
  }

  // ---- Dropping a picture onto something ----
  //
  // Drag a picture from the desktop onto an icon and it becomes that object's
  // picture. Everything that decides whether it is allowed happens at the
  // server; what happens here is only telling the person what became of it.
  //
  // The listeners are delegated from the containers rather than attached to
  // each icon, because the icon column is torn down and rebuilt every time
  // anything in the room changes.

  // What an upload may be. The server says so on connecting; these are only
  // what to believe until it has, since a picture cannot be dropped before the
  // desktop has drawn anyway.
  /** Filled in from the server on connecting; this is only what to draw until then. */
  let themes = [];

  /** Told by the server on connecting; this is what to assume until then. */
  let passwordMin = 6;

  const limits = {
    maxBytes: 2 * 1024 * 1024,
    maxPixels: 24000000,
    largestEdge: 1440,
  };

  /** A size a person would recognise. */
  function inWords(bytes) {
    if (bytes >= 1024 * 1024) {
      return (bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, "") + " MB";
    }
    return Math.round(bytes / 1024) + " KB";
  }

  /** Is the thing being dragged a file at all, rather than selected text? */
  function draggingFiles(event) {
    const types = event.dataTransfer && event.dataTransfer.types;
    return !!types && Array.prototype.indexOf.call(types, "Files") !== -1;
  }

  /**
   * Show a picture on an element, framed the way its object asks.
   *
   * Zoom and centring are stored on the object and applied here, as
   * `background-size` and `background-position` — which is what every icon
   * already used, so framing needed carrying rather than implementing. An
   * object that has never been framed gets 100 and 50/50, which is exactly
   * what the plain rules did before.
   */
  // Which call to `paint` an element is currently showing the result of, so a
  // measurement that arrives late can tell whether it is still wanted.
  let framings = 0;

  function paint(element, url, frame) {
    if (!url) {
      element.style.backgroundImage = "";
      return;
    }
    element.style.backgroundImage = "url(" + CSS.escape(url) + ")";
    const zoom = (frame && frame.zoom) || 100;
    const x = frame && typeof frame.focus_x === "number" ? frame.focus_x : 50;
    const y = frame && typeof frame.focus_y === "number" ? frame.focus_y : 50;
    element.style.backgroundPosition = x + "% " + y + "%";
    // Below 100 the picture no longer fills its box, and a background that
    // does not fill its box *tiles* unless told not to. Set here rather than
    // in the stylesheet because this is the one function that draws every
    // picture, and several of the elements it draws on never needed it before.
    element.style.backgroundRepeat = "no-repeat";

    // Every paint supersedes the one before it on this element. A framing
    // worked out for an earlier call must not land afterwards and undo it.
    const token = ++framings;
    element.dataset.framing = token;

    // `cover` at 100 rather than "100%", so a picture that does not match the
    // shape of its box still fills it — which is what an icon has always done.
    if (zoom === 100) {
      element.style.backgroundSize = "cover";
      return;
    }
    // Anything else is a multiple of that, and there the keyword runs out:
    // `cover` is a rule, not a number, and CSS offers no way to ask for a
    // fraction of it. So work out which edge the picture is held by — the one
    // that would otherwise leave a gap — and scale along that edge alone.
    //
    // Along one axis rather than both, because a single percentage keeps
    // tracking the box: a window resized after the fact still frames the
    // picture the way it was set, where two pixel measurements would freeze it
    // at whatever size the box happened to be when it was drawn.
    element.style.backgroundSize = "cover";
    withNaturalSize(url, function (size) {
      if (element.dataset.framing !== String(token)) return;
      if (frameAgainstBox(element, zoom, size)) return;
      // No box yet — and that is the *usual* case, not a rare one: an icon is
      // painted while it is being built and only put on the desktop
      // afterwards, so it has no size at the moment it is drawn.
      //
      // Giving up here left the picture at `cover`, and it went unnoticed
      // because the very first paint of a picture works: the browser has to
      // fetch it, so the measurement happens later, by which time the element
      // is on the page. Every paint after that reads a remembered size,
      // answers immediately, and finds nothing to measure. That is why a zoom
      // just changed did not show until a reload hard enough to empty the
      // picture cache.
      watchForABox(element, token, zoom, size);
    });
  }

  /**
   * Frame the picture against the box the element actually has.
   *
   * `false` when there is no box to measure yet, which is not a failure —
   * only a "not now".
   */
  function frameAgainstBox(element, zoom, size) {
    const box = element.getBoundingClientRect();
    if (!box.width || !box.height) return false;
    const heldByWidth = box.width / size.w >= box.height / size.h;
    element.style.backgroundSize = heldByWidth ? zoom + "% auto" : "auto " + zoom + "%";
    return true;
  }

  /** Wait for an element to be given a size, then frame it. */
  function watchForABox(element, token, zoom, size) {
    if (typeof ResizeObserver !== "function") return;
    const watching = new ResizeObserver(function () {
      // Painted again since: somebody else owns this element now.
      if (element.dataset.framing !== String(token)) {
        watching.disconnect();
        return;
      }
      if (frameAgainstBox(element, zoom, size)) watching.disconnect();
    });
    watching.observe(element);
  }

  /**
   * Show a whole picture, framed by nothing.
   *
   * Zoom and centring say how a picture survives being *reduced* — which part
   * of it is worth keeping when it is shrunk into a small square, or spread
   * across a room's background. Opening the picture itself is the opposite
   * request: it asks to see the thing, and all of it. Cropping it here would
   * make the one place somebody went to look at a picture the one place they
   * could not see it.
   *
   * `contain` rather than `cover` for the same reason — `cover` fills the box
   * by cutting off whatever does not fit, which is exactly what this must not
   * do. A picture whose shape does not match the box gets space around it,
   * which is the honest way to show a picture you have not been asked to crop.
   */
  function showWhole(element, url) {
    if (!url) {
      element.style.backgroundImage = "";
      return;
    }
    element.style.backgroundImage = "url(" + CSS.escape(url) + ")";
    element.style.backgroundSize = "contain";
    element.style.backgroundPosition = "center";
    element.style.backgroundRepeat = "no-repeat";
  }

  /**
   * How much of the screen a picture opened on its own may take.
   *
   * Its own size if it is smaller. A picture window is not a place to work,
   * it is a place to look at one thing, and one that filled the screen would
   * bury everything it was opened from.
   */
  const PICTURE_SHARE = 0.4;

  /**
   * Size a picture window to the picture in it.
   *
   * The window has no width of its own — it shrink-wraps what is inside it —
   * so giving the picture a real size is what gives the window one. Before
   * this the picture was told to be as wide as the window and four units by
   * three, and anything shaped differently got bars above and below it: the
   * window was a fixed shape and the picture had to fit it, rather than the
   * other way round.
   *
   * Never scaled *up*. A small picture is shown at its own size, and the
   * window stops narrowing at the width its title bar needs — so a small
   * picture sits in a little space rather than being blown up to fill one,
   * which is the one case where a border is the right answer.
   */
  function sizeToPicture(element, url) {
    withNaturalSize(url, function (size) {
      const scale = Math.min(
        1,
        (window.innerWidth * PICTURE_SHARE) / size.w,
        (window.innerHeight * PICTURE_SHARE) / size.h
      );
      // Both, so the aspect ratio in the stylesheet stops applying: it is the
      // fallback for a picture whose size never arrives, not a shape to force
      // one that did into.
      element.style.width = Math.round(size.w * scale) + "px";
      element.style.height = Math.round(size.h * scale) + "px";
    });
  }

  // How large each picture actually is, once it is known.
  //
  // Needed only because zoom is a multiple of "just fills the frame", and
  // working out which edge does the filling means comparing the picture's
  // shape to the box's. Cached by address, which is safe: a picture's URL
  // carries a version, so different bytes are always a different address.
  const naturalSizes = new Map();
  const waitingOnSize = new Map();

  function withNaturalSize(url, then) {
    const known = naturalSizes.get(url);
    if (known) {
      then(known);
      return;
    }
    let waiting = waitingOnSize.get(url);
    if (!waiting) {
      waiting = [];
      waitingOnSize.set(url, waiting);
      const image = new Image();
      image.addEventListener("load", function () {
        const size = { w: image.naturalWidth, h: image.naturalHeight };
        waitingOnSize.delete(url);
        if (!size.w || !size.h) return;
        naturalSizes.set(url, size);
        for (const draw of waiting) draw(size);
      });
      // A picture that will not load leaves whatever is drawn already, which
      // is `cover` — the same thing it showed before any of this.
      image.addEventListener("error", function () {
        waitingOnSize.delete(url);
      });
      image.src = url;
    }
    waiting.push(then);
  }

  /** The object underneath the pointer, if a picture can be dropped on it. */
  function dropTargetAt(target) {
    const cell = target.closest(".icon");
    if (cell) return cell;
    // An open window is a target too, so a picture can be dropped on something
    // you are already looking at rather than hunted for in the column again.
    const panel = target.closest(".detail");
    if (panel && panel.dataset.dbref) return panel;
    return null;
  }

  let hovered = null;

  function highlight(element) {
    if (hovered === element) return;
    if (hovered) hovered.classList.remove("drop-target");
    hovered = element;
    if (hovered) hovered.classList.add("drop-target");
  }

  bind(document, "dragover", function (event) {
    if (!draggingFiles(event)) return;
    const target = dropTargetAt(event.target);
    if (!target) {
      highlight(null);
      return;
    }
    // Without this the browser navigates away to the dropped file.
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
    highlight(target);
  });

  bind(document, "dragleave", function (event) {
    // Only when the pointer has actually left the window, not merely crossed
    // between an icon and its own label.
    if (event.relatedTarget === null) highlight(null);
  });

  bind(document, "drop", function (event) {
    if (!draggingFiles(event)) return;
    const target = dropTargetAt(event.target);
    highlight(null);
    if (!target) return;
    event.preventDefault();

    const file = event.dataTransfer.files && event.dataTransfer.files[0];
    if (!file) return;
    if (event.dataTransfer.files.length > 1) {
      write("One file at a time. Sending the first.", "error");
    }
    sendFile(file, Number(target.dataset.dbref), target);
  });

  /**
   * Does this picture use its alpha channel, or merely have one?
   *
   * Asked of the pixels rather than of the file's name or type, because those
   * do not answer it: plenty of PNGs are perfectly opaque, and a WebP or a GIF
   * may be see-through. It is the same question the server asks before
   * deciding what to write, asked here for the same reason.
   *
   * Sampled small, which cannot miss transparency that matters: scaling
   * averages the alpha, so any real see-through region still comes back under
   * 255. A single stray pixel might be missed, and a single stray pixel is not
   * what anybody means by a transparent background.
   */
  function usesAlpha(bitmap) {
    const edge = 128;
    const scale = Math.min(1, edge / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const context = canvas.getContext("2d", { willReadFrequently: true });
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    let pixels;
    try {
      pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
    } catch (e) {
      // A canvas that cannot be read back. It should not arise for a file
      // somebody chose themselves, but of the two guesses available when it
      // does, this is the one that costs bytes rather than a picture.
      return true;
    }
    for (let i = 3; i < pixels.length; i += 4) {
      if (pixels[i] !== 255) return true;
    }
    return false;
  }

  /**
   * Shrink a picture until it will fit, and say what that took.
   *
   * A photograph off a phone is several megabytes, and refusing it would be a
   * poor answer when the server is going to scale it down to a thousand pixels
   * anyway. So it is scaled here first. Nothing is lost that would have
   * survived the upload: the floor is the largest size the server keeps, and
   * quality is given up before size is.
   *
   * Resolves with the blob to send, or rejects if it cannot be read at all.
   */
  function shrinkToFit(file) {
    const most = limits.maxBytes;

    return createImageBitmap(file).then(function (bitmap) {
      const longest = Math.max(bitmap.width, bitmap.height);
      const pixels = bitmap.width * bitmap.height;

      // Small enough on both counts: send exactly what was dropped, rather
      // than re-encoding it for no reason.
      if (file.size <= most && pixels <= limits.maxPixels) {
        bitmap.close && bitmap.close();
        return { blob: file, scaled: false, type: file.type };
      }

      // What comes out has to be able to carry what went in. JPEG has no alpha
      // channel at all, so a picture with a transparent background re-encoded
      // as one does not come back: the see-through parts are filled in with
      // whatever colour was hiding under them — often white, sometimes black,
      // never nothing — and the cut-out is gone for good. PNG costs more
      // bytes. It is the only one of the two that can hold the picture.
      const transparent = usesAlpha(bitmap);
      const type = transparent ? "image/png" : "image/jpeg";

      const canvas = document.createElement("canvas");
      const context = canvas.getContext("2d");

      // Quality first, then size: a slightly softer picture at full size beats
      // a crisp one that has been shrunk further than it needed to be. PNG is
      // lossless and has no quality to give, so for a transparent picture size
      // is the only thing there is to give up — which is why it is a list, and
      // why for PNG the list has one entry in it.
      const qualities = transparent ? [undefined] : [0.82, 0.7, 0.6];
      let edge = Math.min(longest, limits.largestEdge);
      // …unless there are simply too many pixels, in which case the size has
      // to come down whatever the quality.
      if (pixels > limits.maxPixels) {
        edge = Math.min(edge, Math.floor(longest * Math.sqrt(limits.maxPixels / pixels)));
      }

      function attempt(step) {
        const scale = edge / Math.max(bitmap.width, bitmap.height);
        // Setting either dimension clears the canvas to transparent black, so
        // an attempt never draws over the one before it.
        canvas.width = Math.max(1, Math.round(bitmap.width * scale));
        canvas.height = Math.max(1, Math.round(bitmap.height * scale));
        context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);

        return new Promise(function (resolve) {
          canvas.toBlob(resolve, type, qualities[step]);
        }).then(function (blob) {
          if (blob && blob.size <= most) {
            bitmap.close && bitmap.close();
            return { blob: blob, scaled: true, width: canvas.width, type: type };
          }
          if (step + 1 < qualities.length) return attempt(step + 1);
          // Out of quality to give up, so give up size — but never below a
          // point where the picture would be visibly poor.
          if (edge > 320) {
            edge = Math.max(320, Math.round(edge * 0.75));
            return attempt(0);
          }
          bitmap.close && bitmap.close();
          return {
            blob: blob,
            scaled: true,
            width: canvas.width,
            type: type,
            stubborn: true,
          };
        });
      }

      return attempt(0);
    });
  }

  /**
   * Hand a file to the server.
   *
   * The checks here are for speed of feedback only — the server decodes the
   * file and decides for itself, and its answer is the one that counts.
   */
  /**
   * Send whatever was dropped, by whichever path it belongs on.
   *
   * The two are genuinely different journeys, not one with a flag. A picture is
   * shrunk here before it goes, because the server would only shrink it again
   * and sending four megabytes to have it turned into two hundred kilobytes is
   * four megabytes wasted. A sound is sent exactly as it is: there is nothing
   * the page could do to it that would not be worse than the original.
   */
  function sendFile(file, dbref, target) {
    if (file.type.startsWith("audio/") || soundByName(file.name)) {
      sendSound(file, dbref, target);
      return;
    }
    sendPicture(file, dbref, target);
  }

  /** The endings this server takes as a sound, matching what it sniffs for. */
  const SOUND_ENDINGS = ["mp3", "ogg", "oga", "flac", "wav"];

  /**
   * Whether a name ends in one of them.
   *
   * A fallback for a browser that offered no type, and nothing more: the
   * server reads the bytes and does not take either the name or the type on
   * trust. Written as a list rather than a pattern because the list is the
   * thing worth reading, and it is the same list the server sniffs for.
   */
  function soundByName(name) {
    const text = String(name || "");
    const dot = text.lastIndexOf(".");
    if (dot < 0) return false;
    return SOUND_ENDINGS.indexOf(text.slice(dot + 1).toLowerCase()) !== -1;
  }

  /**
   * A sound, sent whole.
   *
   * The filename travels as a query rather than in the body, because the body
   * *is* the file — there is no multipart wrapper to put it in. The server uses
   * it as a name to show and for nothing else; what kind of file this is it
   * decides for itself, by reading the bytes.
   */
  function sendSound(file, dbref, target) {
    const into = target.dataset.name || "it";
    write("Sending " + file.name + "…");
    if (target.classList) target.classList.add("uploading");

    fetch("/upload/" + dbref + "?name=" + encodeURIComponent(file.name), {
      method: "POST",
      body: file,
      credentials: "same-origin",
      headers: { "Content-Type": file.type || "audio/mpeg" },
    })
      .then(function (response) {
        return response.json().then(function (body) {
          return { ok: response.ok, body: body };
        });
      })
      .then(function (result) {
        if (!result.ok) {
          write(result.body.error || "That sound was refused.", "error");
          return;
        }
        if (result.body.state === "pending") {
          write(
            '"' + file.name + '" is in ' + into + ", and will not play for " +
              "anybody until an administrator approves it."
          );
        } else {
          write('"' + file.name + '" is in ' + into + " and ready to play.");
        }
      })
      .catch(function () {
        write("That sound could not be sent.", "error");
      })
      .finally(function () {
        if (target.classList) target.classList.remove("uploading");
      });
  }

  function sendPicture(file, dbref, target) {
    if (!file.type.startsWith("image/")) {
      write('"' + file.name + '" is not a picture.', "error");
      return;
    }

    const name = target.dataset.name || "it";
    write("Sending " + file.name + "…");
    if (target.classList) target.classList.add("uploading");

    shrinkToFit(file)
      .catch(function () {
        // Unreadable here — a format the browser does not know, say. Send it
        // as it came and let the server have its own opinion.
        return { blob: file, scaled: false };
      })
      .then(function (made) {
        if (made.scaled) {
          write(
            '"' + file.name + '" was larger than ' + inWords(limits.maxBytes) +
              ", so it was scaled down to " + made.width + " pixels wide " +
              "before sending."
          );
        }
        return fetch("/upload/" + dbref, {
          method: "POST",
          body: made.blob,
          credentials: "same-origin",
          // What was actually made, which is not always a JPEG: a picture
          // with a transparent background is re-encoded as PNG so it keeps
          // one. The server sniffs the bytes and does not take this on trust,
          // but saying something untrue here would be a lie waiting to be
          // believed by whatever reads it next.
          headers: { "Content-Type": made.type || file.type },
        });
      })
      .then(function (response) {
        return response.json().then(function (body) {
          return { ok: response.ok, body: body };
        });
      })
      .then(function (result) {
        if (!result.ok) {
          write(result.body.error || "That picture was refused.", "error");
          return;
        }
        if (result.body.state === "pending") {
          write(
            "Your picture is on " + name + ", blurred until an administrator " +
              "approves it."
          );
        } else {
          write("Your picture is on " + name + ".");
        }
        // The room view is pushed by the server when the world changes, so
        // there is nothing to redraw here.
      })
      .catch(function () {
        write("That picture could not be sent.", "error");
      })
      .finally(function () {
        if (target.classList) target.classList.remove("uploading");
      });
  }

  // ---- The map ----
  //
  // A square of cells around the player. Only rooms they have actually walked
  // into appear; the rest stay blank however plainly their doors can be seen.
  // Around the edge sit four buttons, drawn only for ways that exist.

  const COMPASS = [
    { dir: "north", side: "n" },
    { dir: "west", side: "w" },
    { dir: "east", side: "e" },
    { dir: "south", side: "s" },
  ];

  /**
   * The pin, drawn rather than written.
   *
   * The same shape the world window's title bar carries, built here with the
   * DOM rather than with `innerHTML` — nothing else on this page parses markup
   * out of a string, and a constant that is safe today is an invitation
   * tomorrow. An emoji would not do either: it arrives with its own palette
   * and reads as a sticker rather than as ink on the bar.
   */
  function pinGlyph() {
    const NS = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("focusable", "false");
    const path = document.createElementNS(NS, "path");
    path.setAttribute(
      "d",
      "M9.9 1.1 14.9 6.1l-1.1 1.1-1.4-.4-2.6 2.6.4 2.3-1.1 1.1-3-3-3.6 3.6-.8-.8 3.6-3.6-3-3L3.4 5l2.3.4 2.6-2.6-.4-1.4z"
    );
    svg.appendChild(path);
    return svg;
  }

  /**
   * How close and how far a map may be zoomed.
   *
   * The same two numbers the world holds, kept here so a button can be greyed
   * out rather than pressed and refused. The world clamps regardless — this is
   * what the page shows, not what it decides.
   */
  const MAP_CLOSEST = 1;
  const MAP_FURTHEST = 5;

  function drawMap(view) {
    mapPanel.replaceChildren();

    // Said in words as well as drawn. A grid of squares is only obviously a map
    // once you already know it is one.
    const heading = document.createElement("div");
    heading.className = "map-title";
    const label = document.createElement("span");
    label.textContent = "Map";

    // The same choice the world window offers, and said the same way: pinned
    // to its corner, or carried about. Built here rather than in index.html
    // because the map redraws itself wholesale on every step, and a control
    // outside that would have to be kept out of the way of it.
    const pinned = !geometry.mapAt;
    const mapPin = document.createElement("button");
    mapPin.type = "button";
    mapPin.className = "map-pin";
    mapPin.title = pinned ? "Unpin" : "Pin to the corner";
    mapPin.setAttribute("aria-pressed", pinned ? "true" : "false");
    mapPin.setAttribute(
      "aria-label",
      pinned ? "Unpin the map from the corner" : "Pin the map to the corner"
    );
    mapPin.appendChild(pinGlyph());
    mapPin.addEventListener("click", function () {
      // Pinning gives up wherever it had been dragged to: a pinned map has one
      // place, and remembering a second would only be a way for the two to
      // disagree. Unpinning leaves it exactly where it is, so it does not jump
      // out from under the hand that just pressed the button.
      if (geometry.mapAt) {
        geometry.mapAt = null;
      } else {
        const box = mapPanel.getBoundingClientRect();
        geometry.mapAt = onScreenAt({ x: box.left, y: box.top }, box.width, box.height);
      }
      applyGeometry();
      saveGeometry();
      drawMap(view);
    });
    // Closer and further. The panel does not change size, so this changes how
    // many squares are across it — which is the only thing that can make a
    // room bigger in a box that stays the same. Closer shows less ground.
    //
    // Which way round: `+` shows fewer, larger rooms, because that is what
    // zooming in means everywhere else, and the map is the thing being zoomed
    // rather than the ground under it.
    // Out one side of the name and in the other, which is the arrangement
    // every zoom control has: less on the left, more on the right, and the
    // thing being zoomed between them.
    const zoomButton = function (mark, step, title) {
      const zoom = document.createElement("button");
      zoom.type = "button";
      zoom.className = "map-zoom";
      zoom.textContent = mark;
      zoom.title = title;
      zoom.setAttribute("aria-label", title);
      const wanted = view.radius + step;
      // Nothing beyond the ends. A control that is there and refuses is a
      // control that has to be explained.
      zoom.disabled = wanted < MAP_CLOSEST || wanted > MAP_FURTHEST;
      zoom.addEventListener("click", function () {
        send({ type: "map_zoom", radius: wanted });
      });
      return zoom;
    };

    heading.appendChild(zoomButton("\u2212", 1, "Show more, smaller"));
    heading.appendChild(label);
    heading.appendChild(zoomButton("+", -1, "Show less, larger"));
    // The pin sits out at the edge rather than in the row, so the three in the
    // middle stay centred on the map however wide the name happens to be.
    heading.appendChild(mapPin);
    mapPanel.appendChild(heading);

    const frame = document.createElement("div");
    frame.className = "map-frame";

    for (const point of COMPASS) {
      // A direction with no way out gets no button at all, rather than a
      // disabled one: there is nothing there to press.
      if (!view.buttons.includes(point.dir)) continue;
      const button = document.createElement("button");
      button.type = "button";
      button.className = "map-go map-go-" + point.side;
      button.dataset.dir = point.dir;
      button.title = "Go " + point.dir;
      button.setAttribute("aria-label", "Go " + point.dir);
      // No letter on it. A triangle pointing the way says which way it points,
      // and the name is still on the title and the label for anybody who
      // cannot see the shape.
      frame.appendChild(button);
    }

    const size = view.radius * 2 + 1;
    const grid = document.createElement("div");
    grid.className = "map-grid";
    grid.style.setProperty("--map-size", String(size));

    const byOffset = new Map();
    for (const cell of view.cells) {
      byOffset.set(cell.dx + "," + cell.dy, cell);
    }

    // Rows run from the top down, so north — a higher dy — comes first.
    for (let dy = view.radius; dy >= -view.radius; dy--) {
      for (let dx = -view.radius; dx <= view.radius; dx++) {
        const cell = byOffset.get(dx + "," + dy);
        const square = document.createElement("div");
        square.className = "map-cell";
        if (!cell) {
          square.classList.add("map-unknown");
        } else {
          square.title = cell.name;
          square.dataset.dbref = cell.dbref;
          square.dataset.name = cell.name;
          square.tabIndex = 0;
          square.classList.add("map-room");
          if (cell.here) square.classList.add("map-here");
          for (const way of cell.exits) {
            square.classList.add("map-link-" + way.dir);
            // A doorway through the wall and a path reaching out of it. One
            // element for both, because they are one thing: a way out is a
            // gap in the wall and the ground beyond it.
            const path = document.createElement("span");
            path.className = "map-way map-way-" + way.dir;
            // A path that stops because there is nothing beyond it and one
            // that stops because *you* have not been beyond it look the same
            // drawn the same way, and only one of them is worth walking down.
            if (!way.known) {
              path.classList.add("map-way-unknown");
              path.title = "A way out you have not taken";
            }
            square.appendChild(path);
          }
          // A floor above or below. Not a way out — planes are separate grids
          // and no amount of walking north reaches one — so it is a mark on
          // the square rather than a path off it.
          for (const [flag, which] of [[cell.up, "up"], [cell.down, "down"]]) {
            if (!flag) continue;
            const stair = document.createElement("span");
            stair.className = "map-stair map-stair-" + which;
            stair.title = which === "up" ? "Somewhere above" : "Somewhere below";
            square.appendChild(stair);
          }
          // How many are standing here. Only ever on the square underfoot —
          // the server says nothing about anywhere else, because a map of
          // where you have been is not a report of where everybody is.
          if (typeof cell.people === "number") {
            const count = document.createElement("span");
            count.className = "map-count";
            count.textContent = String(cell.people);
            count.title =
              cell.people === 1 ? "One person here" : cell.people + " people here";
            square.appendChild(count);
          }
        }
        grid.appendChild(square);
      }
    }

    frame.appendChild(grid);
    mapPanel.appendChild(frame);
  }

  bind(mapPanel, "click", function (event) {
    const button = event.target.closest(".map-go");
    if (!button) return;
    send({ type: "cmd", line: button.dataset.dir });
  });

  // Double-clicking a room on the map opens it, the same way double-clicking
  // anything else does. That is also how a room gets a background picture:
  // the window that opens is a drop target like any other.
  bind(mapPanel, "dblclick", function (event) {
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    send({ type: "open", dbref: Number(square.dataset.dbref) });
  });

  bind(mapPanel, "keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    event.preventDefault();
    send({ type: "open", dbref: Number(square.dataset.dbref) });
  });

  // ---- Editors ----
  //
  // An editor is a window with a widget in it, opened by name. The world says
  // *which* editor and on what; the widget itself is here, and has to be — a
  // script gets ten statements a tick, and dragging a picture about fires
  // sixty events a second.
  //
  // Adding one later is a case in this switch and a name in the server's list.

  function openEditor(view) {
    const made = makeWindow({
      key: "editor:" + view.kind + ":" + view.dbref,
      title: view.name + " — " + view.kind,
      className: "detail-editor detail-editor-" + view.kind,
      // The way back to what the thing *is*, from a window showing one corner
      // of it. The same control every other window has.
      properties: view.dbref,
    });
    opening.set(made.key, view);
    made.panel.dataset.dbref = view.dbref;
    made.panel.dataset.name = view.name;

    switch (view.kind) {
      case "picture":
        made.body.appendChild(pictureEditor(view, made.close));
        break;
      case "pictures":
        made.body.appendChild(pictureChooser(view));
        break;
      case "script":
        made.body.appendChild(scriptEditor(view));
        break;
      case "value":
        made.body.appendChild(valueEditor(view, made.close));
        break;
      default:
        // A kind this page has not learned yet. Say so rather than opening an
        // empty window: a newer world talking to an older page is exactly the
        // case the protocol tolerates, and silence would look like a bug.
        made.body.appendChild(
          note("This desktop does not have a \"" + view.kind + "\" editor.")
        );
    }
  }

  /**
   * Pick which picture to frame.
   *
   * Everything the person *owns* that has a picture — owned rather than merely
   * controlled, because controlling something is a permission question asked
   * per object and answering it for a whole world to build a list is a great
   * deal of work for a list nobody asked to be exhaustive.
   *
   * With two ways past the list, because a list is never quite what somebody
   * wants: name an object directly, and — for an administrator — name whose
   * pictures to show.
   */
  function pictureChooser(view) {
    const wrap = document.createElement("div");
    wrap.className = "editor-chooser";

    const shown = view.pictures || [];
    if (shown.length) {
      const grid = document.createElement("div");
      grid.className = "chooser-grid";
      for (const entry of shown) {
        const pick = document.createElement("button");
        pick.type = "button";
        pick.className = "chooser-item";
        pick.title = entry.name + (entry.mine ? "" : " — not yours to change");
        const art = document.createElement("span");
        art.className = "chooser-art";
        paint(art, entry.icon, entry);
        const label = document.createElement("span");
        label.className = "chooser-label";
        label.textContent = entry.name;
        pick.append(art, label);
        pick.addEventListener("click", function () {
          send({ type: "edit", kind: "picture", dbref: entry.dbref });
        });
        grid.appendChild(pick);
      }
      wrap.appendChild(grid);
    } else {
      wrap.appendChild(
        note(
          view.owner
            ? view.owner + " has nothing with a picture on it."
            : "You have nothing with a picture on it yet."
        )
      );
    }

    // Naming something directly, because a list is never quite what somebody
    // wants — and a dbref always works.
    wrap.appendChild(
      askFor("Or name an object", "a name, or #7", function (typed) {
        send({ type: "edit", kind: "picture", what: typed });
      })
    );

    if (view.may_choose_owner) {
      wrap.appendChild(
        askFor("Show somebody else's", "a character's name", function (typed) {
          send({ type: "edit", kind: "pictures", what: typed });
        })
      );
    }
    return wrap;
  }

  /** A labelled box and a button, for the times a list is not enough. */
  function askFor(label, hint, then) {
    const row = document.createElement("form");
    row.className = "chooser-ask";
    const caption = document.createElement("label");
    caption.textContent = label;
    const field = document.createElement("input");
    field.type = "text";
    field.placeholder = hint;
    caption.appendChild(field);
    const go = document.createElement("button");
    go.type = "submit";
    go.textContent = "Open";
    row.append(caption, go);
    row.addEventListener("submit", function (event) {
      event.preventDefault();
      const typed = field.value.trim();
      if (typed) then(typed);
    });
    return row;
  }

  /**
   * Zoom and centre a picture by dragging it about.
   *
   * The whole widget is one painted box and three numbers. Nothing is fetched
   * while dragging and nothing is cut from the picture: zoom and centring are
   * `background-size` and `background-position`, so this is showing you the
   * same CSS the desktop will use, live, on the picture that is already there.
   *
   * Saved with the command the attribute editor sends, so the permission
   * question is asked once, by `perm::can`, on the same path as every other
   * change. Somebody who may look but not write gets the view and no controls.
   */
  function pictureEditor(view, done) {
    const wrap = document.createElement("div");
    wrap.className = "editor-picture";

    const frame = {
      zoom: view.zoom || 100,
      focus_x: typeof view.focus_x === "number" ? view.focus_x : 50,
      focus_y: typeof view.focus_y === "number" ? view.focus_y : 50,
    };

    const stage = document.createElement("div");
    stage.className = "editor-stage";
    stage.setAttribute("role", "img");
    stage.setAttribute("aria-label", view.name);
    wrap.appendChild(stage);

    if (!view.picture) {
      wrap.appendChild(note("There is no picture on this yet. Drop one on it first."));
      return wrap;
    }

    const readout = document.createElement("p");
    readout.className = "editor-readout";

    const redraw = function () {
      paint(stage, view.picture, frame);
      readout.textContent =
        "Zoom " + frame.zoom + "%  ·  centred " + frame.focus_x + "% across, " +
        frame.focus_y + "% down";
      if (slider) slider.value = frame.zoom;
    };

    let slider = null;
    if (!view.mine) {
      redraw();
      wrap.append(readout, note("This is not yours to change."));
      return wrap;
    }

    const clamp = function (n, least, most) {
      return Math.max(least, Math.min(most, Math.round(n)));
    };

    // Dragging moves the picture, not the window onto it: pulling right should
    // bring what is on the left into view, which is a *smaller* position
    // percentage. Getting that backwards is the difference between a control
    // that feels like a picture and one that feels like a scrollbar.
    let holding = null;
    stage.addEventListener("pointerdown", function (event) {
      if (event.button !== 0) return;
      holding = { x: event.clientX, y: event.clientY };
      stage.setPointerCapture(event.pointerId);
      stage.classList.add("dragging");
      event.preventDefault();
    });
    stage.addEventListener("pointermove", function (event) {
      if (!holding) return;
      const box = stage.getBoundingClientRect();
      frame.focus_x = clamp(
        frame.focus_x - ((event.clientX - holding.x) / box.width) * 100,
        0,
        100
      );
      frame.focus_y = clamp(
        frame.focus_y - ((event.clientY - holding.y) / box.height) * 100,
        0,
        100
      );
      holding = { x: event.clientX, y: event.clientY };
      redraw();
    });
    const letGo = function (event) {
      if (!holding) return;
      holding = null;
      stage.classList.remove("dragging");
      if (event && event.pointerId !== undefined) {
        try {
          stage.releasePointerCapture(event.pointerId);
        } catch (e) {
          // Already released, which is not worth caring about.
        }
      }
    };
    stage.addEventListener("pointerup", letGo);
    stage.addEventListener("pointercancel", letGo);

    stage.addEventListener(
      "wheel",
      function (event) {
        frame.zoom = clamp(frame.zoom - event.deltaY / 10, ZOOM_LEAST, ZOOM_MOST);
        redraw();
        // Only once it is doing something: a wheel over a window that is not
        // zooming should still scroll the window.
        event.preventDefault();
      },
      { passive: false }
    );

    const controls = document.createElement("div");
    controls.className = "editor-controls";

    // A slider as well as the wheel, because a wheel is not available to
    // everybody and is hard to be precise with.
    slider = document.createElement("input");
    slider.type = "range";
    slider.min = ZOOM_LEAST;
    slider.max = ZOOM_MOST;
    slider.setAttribute("aria-label", "Zoom");
    slider.addEventListener("input", function () {
      frame.zoom = clamp(slider.value, ZOOM_LEAST, ZOOM_MOST);
      redraw();
    });
    controls.appendChild(slider);

    const reset = document.createElement("button");
    reset.type = "button";
    reset.textContent = "Reset";
    reset.addEventListener("click", function () {
      frame.zoom = 100;
      frame.focus_x = 50;
      frame.focus_y = 50;
      redraw();
    });
    controls.appendChild(reset);

    const save = document.createElement("button");
    save.type = "button";
    save.className = "editor-save";
    save.textContent = "Save";
    save.addEventListener("click", function () {
      for (const [name, value] of [
        ["ZOOM", frame.zoom],
        ["FOCUS_X", frame.focus_x],
        ["FOCUS_Y", frame.focus_y],
      ]) {
        // Quiet: three "Set." lines in the world's own voice, for something
        // done with a mouse, in a window that is already showing the result.
        send({
          type: "cmd",
          quiet: true,
          line: "@set #" + view.dbref + "/" + name + "=" + value,
        });
      }
      // Finished. The desktop behind it is already redrawing with the new
      // framing, so leaving the window open would only invite saving twice.
      if (done) done();
    });
    controls.appendChild(save);

    wrap.append(readout, controls);
    redraw();
    return wrap;
  }

  /**
   * A text editor for GOMTalk, with colour.
   *
   * A textarea over a highlighted backdrop: a `<pre>` underneath holding
   * coloured spans, a transparent textarea on top, the two kept in scroll
   * lock. Unfashionable and correct — the text is a real textarea, so
   * selection, undo, spellcheck-off and every keyboard on earth work without
   * being reimplemented, and if the colour never arrives the editor still
   * edits.
   *
   * The colours come from the server's own lexer, so they cannot drift from
   * what actually compiles. Asked for on a pause rather than a keystroke,
   * because a round trip per character is work nobody needs and a fifth of a
   * second is imperceptible.
   */
  function scriptEditor(view) {
    const wrap = document.createElement("div");
    wrap.className = "editor-script";

    const stack = document.createElement("div");
    stack.className = "editor-stack";

    const gutter = document.createElement("div");
    gutter.className = "editor-gutter";
    gutter.setAttribute("aria-hidden", "true");

    const paper = document.createElement("pre");
    paper.className = "editor-paper";
    paper.setAttribute("aria-hidden", "true");

    const text = document.createElement("textarea");
    text.className = "editor-text";
    text.value = view.source || "";
    text.spellcheck = false;
    text.setAttribute("aria-label", view.name + "'s script");
    if (!view.mine) text.readOnly = true;

    stack.append(gutter, paper, text);
    wrap.appendChild(stack);

    const status = document.createElement("p");
    status.className = "editor-readout";
    wrap.appendChild(status);

    // The gutter and the colours are two views of the same text, so they are
    // drawn together and scrolled together. Anything else drifts by a line the
    // first time somebody scrolls fast.
    // Drawn plainly until an answer arrives, and redrawn with the fault marked
    // when one does. Both build the same spans, so the numbers do not jump
    // sideways the moment the server first replies.
    const drawGutter = function () {
      markFault(gutter, status, {}, text.value);
    };

    const lockScroll = function () {
      paper.scrollTop = text.scrollTop;
      paper.scrollLeft = text.scrollLeft;
      gutter.scrollTop = text.scrollTop;
    };

    /** Plain text under the textarea, until the colours arrive. */
    const drawPlain = function () {
      paper.textContent = text.value + "\n";
    };

    let asked = null;
    const colour = function () {
      if (asked) stop(asked);
      asked = after(200, function () {
        asked = null;
        fetch("/tokenise", {
          method: "POST",
          credentials: "same-origin",
          headers: { "Content-Type": "text/plain" },
          body: text.value,
        })
          .then(function (r) {
            return r.ok ? r.json() : null;
          })
          .then(function (answer) {
            if (!answer) return;
            paint_source(paper, text.value, answer);
            markFault(gutter, status, answer, text.value);
          })
          .catch(function () {
            // The world may be being replaced, or the page offline. Colour is
            // decoration; the editor goes on working without it.
          });
      });
    };

    const redraw = function () {
      drawGutter();
      drawPlain();
      lockScroll();
      colour();
    };

    text.addEventListener("input", redraw);
    text.addEventListener("scroll", lockScroll);

    if (view.mine) {
      const controls = document.createElement("div");
      controls.className = "editor-controls";
      const save = document.createElement("button");
      save.type = "button";
      save.className = "editor-save";
      save.textContent = "Save";
      save.addEventListener("click", function () {
        saveScript(view.dbref, text.value, status);
      });
      controls.appendChild(save);
      wrap.appendChild(controls);
    } else {
      wrap.appendChild(note("This is not yours to change."));
    }

    redraw();
    return wrap;
  }

  /**
   * Point at the line the server stopped making sense on.
   *
   * The compiler already knew which line it was; the editor used to make you
   * count. Marked in the gutter as well as written out, because a message
   * that names a line you then have to find is only half an answer.
   */
  function markFault(gutter, status, answer, source) {
    const fault = answer.fault || answer.stopped;
    gutter.replaceChildren();
    const lines = source.split("\n").length;
    for (let n = 1; n <= lines; n++) {
      const mark = document.createElement("span");
      mark.className = fault && fault.line === n ? "gutter-line at-fault" : "gutter-line";
      mark.textContent = n + "\n";
      gutter.appendChild(mark);
    }
    if (!fault) {
      status.textContent = "";
      status.classList.remove("editor-fault");
      return;
    }
    status.textContent =
      "Line " + fault.line + ": " + (fault.why || "this does not read.");
    status.classList.add("editor-fault");
  }

  /**
   * Lay the coloured spans over the source.
   *
   * Rebuilt from the text each time rather than patched, because a span that
   * drifted from the character underneath it would be worse than no colour:
   * the two layers have to line up exactly or the editor looks broken.
   */
  function paint_source(paper, source, answer) {
    const spans = answer.spans || [];
    const lines = source.split("\n");
    // Spans arrive in order, so one pass over each line is enough.
    const byLine = new Map();
    for (const span of spans) {
      if (!byLine.has(span.line)) byLine.set(span.line, []);
      byLine.get(span.line).push(span);
    }

    paper.replaceChildren();
    lines.forEach(function (line, index) {
      const marks = byLine.get(index + 1) || [];
      let at = 0;
      for (const span of marks) {
        const start = span.column - 1;
        if (start < at || start > line.length) continue;
        if (start > at) paper.appendChild(document.createTextNode(line.slice(at, start)));
        const piece = document.createElement("span");
        piece.className = "tok tok-" + span.kind + (WORDS.has(span.word) ? " tok-keyword" : "");
        piece.textContent = line.slice(start, start + span.len);
        paper.appendChild(piece);
        at = start + span.len;
      }
      paper.appendChild(document.createTextNode(line.slice(at) + "\n"));
    });
  }

  /**
   * The words the page colours as keywords.
   *
   * GOMTalk has no reserved words — the parser decides when a word is doing a
   * keyword's job — so this is a *hint*, not a rule, and it lives here rather
   * than in the lexer for exactly that reason. A word on this list used as a
   * variable is coloured and still works.
   */
  const WORDS = new Set([
    "on", "end", "if", "then", "else", "repeat", "while", "until", "with",
    "to", "exit", "return", "put", "into", "get", "set", "of", "is", "not",
    "and", "or", "the", "me", "here", "actor", "times", "from",
  ]);

  /** Send a whole script, the way a person would type it. */
  function saveScript(dbref, source, status) {
    const lines = source.split("\n");
    // Cleared first, then a line at a time — exactly the commands somebody
    // types, through the one dispatcher, with no write path invented for the
    // page. Quiet, because a confirmation per line would bury the window.
    send({ type: "cmd", quiet: true, line: "@program #" + dbref + "=" });
    for (const line of lines) {
      send({ type: "cmd", quiet: true, line: "@program #" + dbref + "=" + line });
    }
    status.textContent =
      "Saved " + lines.length + (lines.length === 1 ? " line." : " lines.");
  }

  /** A line of explanation inside a window. */
  function note(text) {
    const p = document.createElement("p");
    p.className = "detail-desc";
    p.textContent = text;
    return p;
  }

  // ---- The shortcut bar ----
  //
  // The same on every desktop, wherever its owner is standing: what lives in
  // the master room is furniture for the whole world.

  function drawShortcuts(shortcuts) {
    shortcutBar.replaceChildren();
    for (const entry of shortcuts) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "shortcut";
      button.dataset.dbref = entry.dbref;
      button.dataset.name = entry.name;
      button.title = entry.name;

      // The same fallback the icon column uses. A shortcut with no picture
      // used to get no art at all, which left it looking unfinished beside the
      // others and made the bar jump about as pictures were added.
      const art = document.createElement("span");
      art.className = "shortcut-art";
      // An owner-set size, honoured here as it is in the room — the server has
      // always sent it for shortcuts and the bar simply threw it away. Capped,
      // though: ICON_SIZE goes to 512, the bar sizes itself to its contents,
      // and it takes that height from the gap the room shows through. One
      // object should not be able to push the text window off the screen.
      const size = Math.min(entry.size || 64, 96);
      art.style.width = size + "px";
      art.style.height = size + "px";
      if (entry.icon) {
        paint(art, entry.icon, entry);
        art.classList.add("has-image");
      } else {
        art.textContent = initial(entry.name);
      }
      button.appendChild(art);

      const label = document.createElement("span");
      label.className = "shortcut-label";
      label.textContent = entry.name;
      button.appendChild(label);
      shortcutBar.appendChild(button);
    }
  }

  // Two clicks, like an icon.
  //
  // These are the same objects the icon column holds — what lives in the
  // master room is drawn on every desktop — so opening one should not be a
  // different gesture depending on which side of the screen it is on. It was a
  // single click, which meant the second half of a double-click landed as a
  // second press, and a window that was already open was torn down and rebuilt
  // in front of somebody who had asked for it once.
  //
  // A double-click opens, and a second double-click puts it away, which is
  // what it does for an icon. Nothing at all happens on one click, because a
  // click that half-worked is worse than a click that did not.
  bind(shortcutBar, "dblclick", function (event) {
    const button = event.target.closest(".shortcut");
    if (!button) return;
    openOrClose(Number(button.dataset.dbref));
  });

  // A shortcut is a real button, so it is reachable by tab — and Enter on a
  // focused button has to mean what a double-click means, or the bar would be
  // openable by keyboard and not closeable.
  bind(shortcutBar, "keydown", function (event) {
    if (event.key !== "Enter") return;
    const button = event.target.closest(".shortcut");
    if (!button) return;
    event.preventDefault();
    openOrClose(Number(button.dataset.dbref));
  });

  // And a single click does nothing, said out loud rather than by omission:
  // a `<button>` fires on click by default and on Enter *and Space*, so both
  // have to be stopped or the bar keeps its old behaviour underneath the new
  // one.
  bind(shortcutBar, "click", function (event) {
    if (event.target.closest(".shortcut")) event.preventDefault();
  });

  // ---- Detail windows ----
  //
  // Opened by double-clicking an icon. Unlike the text window these *can* be
  // closed — they are things you went to look at, not the way the world speaks
  // to you. One window per object, so opening the same thing twice brings the
  // one you have to the front rather than stacking copies.

  // ---- Floating windows ----
  //
  // Three things float above the desktop — an object's details, the list behind
  // a crowd icon, and a panel a script opened — and they were three copies of
  // the same forty lines. This is the one copy. The text window is not among
  // them: it lives in the grid and cannot be closed at all.

  const windows = new Map();
  /**
   * The message that opened each window, by the same key.
   *
   * Kept so that a desktop replacing this one can open the same windows again
   * from the same messages. The world will not send them a second time — it
   * has no reason to, since nothing about the connection changed — and asking
   * it to would be asking it to re-run whatever produced them.
   */
  const opening = new Map();
  /**
   * The key of the window most recently built.
   *
   * So that reopening one from a saved message can find what it just made
   * without working the key out a second time. Every key is built in exactly
   * one place — the call to `makeWindow` — and a second copy of that formula
   * somewhere else is a second thing to keep in step.
   */
  let lastOpened = null;
  let topmost = 20;

  /**
   * A window with a title bar, a close button and a body to fill.
   *
   * `key` names it, so opening the same thing twice replaces rather than
   * stacks. Returns the panel and its body; the caller fills the body in.
   */
  function makeWindow(options) {
    const key = options.key;
    const existing = windows.get(key);
    // Deleting as well as removing: without this the map only ever grows, and
    // the cascade offset below drifts further off with every window opened.
    if (existing) {
      existing.remove();
      windows.delete(key);
      // A window reopened is a window on the desktop again, whatever state the
      // one it replaced was in.
    }
    // And any copy of it still fading out from a moment ago. Reopening
    // something faster than it can leave would otherwise leave a ghost of it
    // on the desktop for ever, since nothing is looking for that element any
    // more once it has been taken out of the record.
    for (const stray of document.querySelectorAll(".detail.closing")) {
      if (stray.dataset.windowKey === key) stray.remove();
    }

    const panel = document.createElement("section");
    panel.className = "detail";
    panel.dataset.windowKey = key;
    // Split, because `classList.add` throws on a string containing a space —
    // and silently taking the whole window with it. Every caller until now
    // passed one class, so nothing had ever tripped over it.
    if (options.className) {
      for (const name of String(options.className).split(/\s+/)) {
        if (name) panel.classList.add(name);
      }
    }
    panel.style.zIndex = String(++topmost);
    // Where it was left, if it has been anywhere. Otherwise staggered, so a
    // second window does not land exactly on the first.
    const remembered = placeOf(key);
    if (remembered) {
      panel.style.left = remembered.x + "px";
      panel.style.top = remembered.y + "px";
      // Where it was left, but not how big it was made — for a window whose
      // size is not its own to keep. A media window is the shape of whatever
      // is playing in it, and a size remembered from the last thing is a size
      // that fits nothing in particular: too small and the picture is clipped,
      // too large and it is a black border. The position is still theirs.
      if (!options.fitsContent) {
        if (remembered.w) panel.style.width = remembered.w + "px";
        if (remembered.h) panel.style.height = remembered.h + "px";
      }
    } else {
      const offset = (windows.size % 6) * 18;
      panel.style.top = 60 + offset + "px";
      panel.style.left = 120 + offset + "px";
    }

    // Resizable from any corner. A window that could only be taken hold of at
    // the bottom right — which is all the browser's own `resize` offers — has
    // to be moved before it can be made bigger upwards or to the left.
    const sized = function (width, height, left, top) {
      panel.style.width = width + "px";
      panel.style.height = height + "px";
      panel.style.left = left + "px";
      panel.style.top = top + "px";
      // A window being resized is a window whose hole has changed shape, not
      // merely moved — so the hole is measured again rather than only the
      // picture being carried to it. Without that the width followed, because
      // the stylesheet gives the hole the window's width, and the height sat
      // at whatever pixel value it was last given: a window that grew sideways
      // and not downwards.
      //
      // Straight away rather than on a timer: this already runs once a frame,
      // and a queue of sixty deferred calls a second would be worse than the
      // one measurement it saves.
      fitScreens();
    };
    // Written when the drag ends rather than on every frame: a resize is
    // sixty positions a second and only the last one is where it was left.
    sized.finished = function () {
      const box = panel.getBoundingClientRect();
      rememberWindow(key, { x: box.left, y: box.top, w: box.width, h: box.height });
      saveGeometry();
    };
    resizeByCorners(panel, { width: 200, height: 120 }, sized);

    const titlebar = document.createElement("div");
    titlebar.className = "detail-bar";
    // The gesture every desktop has. On the bar rather than the whole window,
    // because double-clicking a list or a picture means something else.
    titlebar.addEventListener("dblclick", function (event) {
      if (event.target.closest("button")) return;
      toggleFill(key, panel);
      const box = panel.getBoundingClientRect();
      rememberWindow(key, { x: box.left, y: box.top, w: box.width, h: box.height });
      saveGeometry();
    });
    const title = document.createElement("span");
    title.className = "detail-title";
    title.textContent = options.title;

    // The controls sit in a group of their own so a theme can put them where
    // its operating system puts them — after the title, or before it.
    const controls = document.createElement("span");
    controls.className = "detail-controls";

    // A way back to what a thing actually is, for a window that is showing
    // something else — a picture, a folder, a page. Not offered on a window
    // that is already the properties, where it would do nothing.
    if (options.properties) {
      const props = document.createElement("button");
      props.type = "button";
      props.className = "detail-props";
      props.title = "Properties";
      props.setAttribute("aria-label", "Properties of " + options.title);
      props.textContent = "\u2699";
      props.addEventListener("click", function () {
        send({ type: "properties", dbref: options.properties });
      });
      controls.appendChild(props);
    }

    const close = document.createElement("button");
    close.type = "button";
    close.className = "detail-close";
    close.title = "Close";
    close.setAttribute("aria-label", "Close " + options.title);
    close.textContent = "×";
    close.addEventListener("click", function () {
      closeWindow(key);
      if (options.onClose) options.onClose();
    });
    controls.append(close);
    titlebar.append(title, controls);

    const body = document.createElement("div");
    body.className = "detail-body";
    panel.append(titlebar, body);
    document.body.appendChild(panel);
    windows.set(key, panel);
    lastOpened = key;
    raise(panel);

    // The last argument makes `dragBy` save once when the pointer is let go.
    //
    // Dragging also picks a window up out of whatever it was filling: a
    // maximised window that could be dragged while still maximised would move
    // a rectangle nobody could get back.
    let dragging = false;
    dragBy(panel, panel, DRAG_SURFACES, function (at) {
      dragging = true;
      rememberWindow(key, at);
      // The picture goes with the window it is sitting on.
      placeScreen();
    }, function () {
      dragging = false;
      restoreTo.delete(key);
      panel.classList.remove("filled");
    });

    // Where it would land, while it is still being carried. Alongside the
    // drag rather than inside it, because `dragBy` reports the *window's*
    // corner and an edge is decided by where the *pointer* is: a window is
    // wide, and its own edge crosses the screen's long before anybody means
    // it to.
    panel.addEventListener("pointermove", function (event) {
      if (!dragging) return;
      const area = edgeAt(event.clientX, event.clientY);
      if (area) {
        showSnap(area);
      } else {
        hideSnap();
      }
    });
    panel.addEventListener("pointerup", function (event) {
      hideSnap();
      if (!dragging) return;
      dragging = false;
      const area = edgeAt(event.clientX, event.clientY);
      if (!area) return;
      fillWith(key, panel, area);
      const box = panel.getBoundingClientRect();
      rememberWindow(key, { x: box.left, y: box.top, w: box.width, h: box.height });
      saveGeometry();
    });
    panel.addEventListener("pointercancel", function () {
      dragging = false;
      hideSnap();
    });
    panel.addEventListener("pointerdown", function () {
      raise(panel);
    });

    return {
      panel: panel,
      body: body,
      key: key,
      // So a window that has finished its job can put itself away. An editor
      // that saved and then sat there is asking to be saved again.
      close: function () {
        closeWindow(key);
      },
    };
  }

  function closeWindow(key) {
    // Closing a media window is an answer, and it is remembered until the
    // track changes: somebody who has seen what is playing and put the window
    // away should not have it opened again by the same thing.
    if (key.startsWith("object:sound:") && heard) {
      const about = key.slice("object:sound:".length);
      if (String(heard.dbref) === about) {
        shushed.set(heard.dbref, heard.track);
        // Told to the room. For whoever put this on it means stop — they are
        // putting the record away, not walking off and leaving it playing.
        // For anybody else it means nothing at all, and the world is the one
        // that knows which of the two this is.
        send({ type: "sound", dbref: heard.dbref, action: "closed" });
      }
    }
    const panel = windows.get(key);
    if (panel) {
      // Taken out of the record at once and off the screen a moment later, so
      // everything that asks what is open gets the right answer immediately
      // while the window itself is still going. A timer rather than
      // `animationend`, because somebody who has asked for less motion gets no
      // animation and so no event to wait for — and a window that never left
      // would be far worse than one that left too quickly.
      panel.classList.add("closing");
      after(120, function () {
        panel.remove();
      });
    }
    windows.delete(key);
    opening.delete(key);
    restoreTo.delete(key);
    // Whatever is on top now should look like it.
    let front = null;
    windows.forEach(function (other) {
      if (!front || Number(other.style.zIndex) > Number(front.style.zIndex)) {
        front = other;
      }
    });
    if (front) raise(front);
    // The window the picture was sitting on may be the one that just went.
    // `raise` covers the case where another window was left to come forward;
    // this covers the case where none was, and it is the one that left a video
    // playing over an empty desktop.
    placeScreen();
  }

  /**
   * Bring a window to the front, and say so in the DOM.
   *
   * The z-index alone was never enough: nothing said which window was in
   * front, so no theme could draw it differently, and a desktop where every
   * window looks equally alive does not look like a desktop.
   */
  function raise(panel) {
    panel.style.zIndex = String(++topmost);
    windows.forEach(function (other) {
      other.classList.toggle("window-active", other === panel);
    });
    // The screen sits just above one window. Raising any window changes which
    // of them that is, or whether the picture should be covered at all.
    placeScreen();
  }

  /**
   * Open an object, in whichever of the eight windows it says it is.
   *
   * The object decides, not the page: `view` arrives already worked out, so
   * what a thing shows and what it says it is can never disagree. Every branch
   * below reuses something the desktop already draws — an icon, a list, the
   * settings table — rather than inventing a second way to draw it.
   */
  function openWindow(view) {
    // One window under two names. `media` is what it is called now and `sound`
    // is what every jukebox already says; they are folded together here rather
    // than in nine places further down, so the key, the class and the CSS all
    // stay as they are and no window anybody has sized moves.
    const kind = view.view === "media" ? "sound" : view.view || "properties";
    // Not a window of its own: the profile editor is one window however it was
    // reached, so this asks for it rather than building a second, empty frame
    // around it.
    if (kind === "profiles") {
      askProfiles("");
      return;
    }
    // Likewise: one folder however it was reached, asked for rather than
    // wrapped in a second empty frame.
    if (kind === "profilefolder") {
      send({ type: "profiles", action: "folder", name: "" });
      return;
    }
    const made = makeWindow({
      // The kind is part of the name, and it has to be. A window remembers how
      // big it was made under its key, and a jukebox and a settings table are
      // not the same shape — so keyed on the object alone, resizing one sized
      // the other, and opening the second brought back a size chosen for
      // something else entirely.
      //
      // It also means the two can be open together, which is the right answer
      // for a player: looking at what a thing *is* should not close what it is
      // doing.
      key: "object:" + kind + ":" + view.dbref,
      title: view.name,
      className: kind === "picture" ? "detail-picture" : "detail-" + kind,
      // A media window takes its size from whatever is playing in it, so a
      // size remembered from the last thing is not worth bringing back.
      fitsContent: kind === "sound",
      // Only for something you control. On anything else the window is a
      // read-only Details table, and a control that opened it would promise an
      // edit the server would then refuse — worse than not offering it.
      // Right-clicking still reaches the same window, which is how you look at
      // a stranger's object without being told you may change it.
      properties: kind === "properties" || !view.mine ? null : view.dbref,
    });
    opening.set(made.key, view);
    // If a double-click asked for this, it is a double-click's to close again.
    noteOpened(made.key, view.dbref);
    // Named here so a picture can be dropped on a window you already have open
    // rather than hunted for in the icon column again.
    made.panel.dataset.dbref = view.dbref;
    made.panel.dataset.name = view.name;
    // What it is and whether it is yours, so a drag looking for somewhere to
    // put something can tell without asking the server mid-gesture.
    if (kind === "folder" || kind === "gallery" || kind === "player" || kind === "room") {
      // A person's window is a drop target for the same reason a folder's is:
      // it shows what they are holding, and something dropped on it is being
      // given to them. `put_in` already demands write on both ends, so the
      // three people who may — themselves, God, and whoever controls them —
      // fall out of the rule that was already there.
      made.panel.classList.add("detail-folder");
    }
    made.panel.dataset.mine = view.mine ? "1" : "0";

    switch (kind) {
      case "picture":
        if (view.picture) {
          // A picture object is its picture. Nothing else belongs in the
          // window — and nothing is cropped out of it either: this is the one
          // place somebody came to look at the whole thing.
          const image = document.createElement("div");
          image.className = "detail-art";
          image.setAttribute("role", "img");
          image.setAttribute("aria-label", view.name);
          showWhole(image, view.picture);
          sizeToPicture(image, view.picture);
          made.body.appendChild(image);
        } else {
          made.body.appendChild(describe(view));
        }
        break;

      case "sound":
        made.body.appendChild(soundPanel(view.dbref));
        // Shaped from what the room has already said, rather than waiting for
        // the answer to the question below: a window that opened flat and grew
        // a picture a round trip later is a window that jumps.
        fitScreens();
        // The window has no state of its own: it asks, and draws whatever
        // comes back. Which is also what makes a second window on the same
        // jukebox show the same thing rather than a second opinion.
        send({ type: "sound", dbref: view.dbref, action: "ask" });
        break;

      case "folder":
      case "gallery":
        made.body.appendChild(shelf(view, kind));
        break;

      case "player":
      case "room":
        // One window for both. A place and a person are different in what the
        // row of icons offers, not in the shape of the thing.
        personWindow(made, view);
        break;

      case "list":
        made.body.appendChild(nameList(view.contents || []));
        break;

      case "note":
        made.body.appendChild(page(view));
        break;

      default:
        made.body.appendChild(describe(view));
    }
  }

  // ---- A person's window ----
  //
  // Double-clicking somebody used to give whichever window the object happened
  // to deserve: a folder if they were carrying anything, a settings table if
  // they were not. Neither is what a person is. This is one window built for
  // one — a row of icons over a pane, laid out the way a file manager lays out
  // a folder, with the same three things anybody actually wants to know:
  // what they are holding, what they are allowed to do, and what they have
  // been doing.
  //
  // What they are carrying is the window's resting state, and it has an icon
  // of its own saying so. It used to be reached by pressing whichever icon was
  // already lit — which worked, and which nobody would ever have discovered.
  // A way back that has to be explained is not a way back.
  //
  // Inventory first, because it is where the window opens: the row reads left
  // to right in the order somebody meets it.

  const PERSON_PANES = [
    { key: "contents", label: "Inventory" },
    { key: "properties", label: "Properties" },
    { key: "profiles", label: "Profiles" },
    { key: "history", label: "History" },
  ];

  /**
   * The same window for a place, with what only fits a person left out.
   *
   * No profiles: a room is not allowed to do anything, so there is nothing to
   * list. And "Contents" rather than "Inventory", because a room does not
   * carry what is in it — people are standing in it.
   */
  const ROOM_PANES = [
    { key: "contents", label: "Contents" },
    { key: "properties", label: "Properties" },
    { key: "history", label: "History" },
  ];

  /** Which row of icons this kind of thing gets. */
  function panesFor(view) {
    return view.view === "room" ? ROOM_PANES : PERSON_PANES;
  }

  /**
   * Which pane each person's window is showing, by dbref.
   *
   * Kept out here because the window is rebuilt from scratch every time the
   * world sends the object again — which it does the moment a profile is
   * dragged on — and a pane that jumped back to the contents on every change
   * would make dragging a second profile impossible.
   */
  const personPane = new Map();

  /** What each person's history is currently filtered to, by dbref. */
  const personAsk = new Map();

  /**
   * What the history boxes start out ticked as.
   *
   * Connections and admin, and not speech. An audit that opened with a
   * transcript would put the least interesting and most private thing first,
   * and somebody looking for "did they get booted" would have to read past a
   * week of chatter to find out.
   */
  function newPersonAsk() {
    return {
      speech: false,
      connections: true,
      admin: true,
      objects: false,
      search: "",
    };
  }

  function personWindow(made, view) {
    const dbref = view.dbref;
    made.panel.person = { dbref: dbref, view: view };

    // `toolbar` rather than `bar`: the page has a module-level `bar` — the
    // text window's title bar — and a local of that name has shadowed it here
    // before, which reads as nothing at all until something reaches for the
    // wrong one.
    const toolbar = document.createElement("div");
    toolbar.className = "person-bar";
    toolbar.setAttribute("role", "tablist");
    toolbar.setAttribute("aria-label", "What to show about " + view.name);

    const showing = personPane.get(dbref) || "contents";
    for (const pane of panesFor(view)) {
      toolbar.appendChild(personButton(made, view, pane, showing === pane.key));
    }
    made.body.appendChild(toolbar);

    const pane = document.createElement("div");
    pane.className = "person-pane";
    made.body.appendChild(pane);
    made.panel.person.pane = pane;

    fillPersonPane(made.panel, showing);
  }

  /** One icon in the row, drawn like a desktop icon rather than like a tab. */
  function personButton(made, view, pane, lit) {
    const cell = document.createElement("button");
    cell.type = "button";
    cell.className = "person-tab";
    cell.dataset.pane = pane.key;
    cell.setAttribute("role", "tab");
    cell.setAttribute("aria-selected", lit ? "true" : "false");

    const art = document.createElement("span");
    art.className = "person-tab-art person-art-" + pane.key;
    // The first is the person themselves, which is what makes the row read as
    // "this is Ada, and these are things about Ada" rather than as three
    // unrelated buttons.
    if (pane.key === "properties" && view.icon) {
      paint(art, view.icon, view);
      art.classList.add("has-image");
    }

    const label = document.createElement("span");
    label.className = "person-tab-label";
    label.textContent = pane.label;
    cell.append(art, label);

    cell.addEventListener("click", function () {
      // Plainly: the one pressed is the one shown. Pressing the lit one used
      // to go back to the contents, which was the only way there — now that
      // Inventory has an icon of its own, a control that did something
      // different depending on whether it was already lit would be a control
      // that surprises you for no gain.
      const now = pane.key;
      personPane.set(view.dbref, now);
      for (const other of made.panel.querySelectorAll(".person-tab")) {
        other.setAttribute("aria-selected", other.dataset.pane === now ? "true" : "false");
      }
      fillPersonPane(made.panel, now);
    });
    return cell;
  }

  /** Draw whichever pane is showing, from what the window already has. */
  function fillPersonPane(panel, showing) {
    const parts = panel.person;
    if (!parts) return;
    const view = parts.view;
    const pane = parts.pane;
    pane.replaceChildren();
    pane.dataset.pane = showing || "contents";


    if (showing === "properties") {
      pane.appendChild(describe(view));
      return;
    }
    if (showing === "profiles") {
      pane.appendChild(personProfiles(view));
      return;
    }
    if (showing === "history") {
      pane.appendChild(personHistory(view));
      askPersonHistory(view.dbref);
      return;
    }
    // The resting state, and the default: what they are carrying, drawn the
    // way the room draws it.
    pane.appendChild(shelf(view, "folder"));
  }

  /**
   * The profiles somebody holds, as icons.
   *
   * Synthetic: a profile is a name in an attribute, not an object, so there is
   * nothing here with a dbref. That is why they cannot travel by `put_in` and
   * have a message of their own — and why nothing has to be kept in step as
   * profiles are made and deleted.
   */
  function personProfiles(view) {
    const wrap = document.createElement("div");
    wrap.className = "shelf person-profiles";
    const held = view.profiles || [];
    if (!held.length) {
      const empty = document.createElement("p");
      empty.className = "detail-what";
      // Two different silences: nobody told us, and there is nothing to tell.
      empty.textContent = view.mine
        ? "No profiles."
        : "You may not see this person's profiles.";
      wrap.appendChild(empty);
      return wrap;
    }
    for (const name of held) {
      wrap.appendChild(profileIcon(name, view.dbref, !!view.may_assign));
    }
    return wrap;
  }

  /**
   * One profile, drawn as an icon and draggable off the window.
   *
   * Dragging it out is how a profile is taken away, which is the other half of
   * dragging one in from the Profiles folder. Whether either is allowed is
   * decided by the world; this only asks.
   */
  function profileIcon(name, from, draggable) {
    const cell = document.createElement("div");
    cell.className = "icon icon-profile";
    cell.dataset.profile = name;
    if (from !== undefined) cell.dataset.heldBy = from;
    cell.tabIndex = 0;
    cell.title = name;
    if (!draggable) cell.classList.add("icon-fixed");

    const art = document.createElement("div");
    art.className = "icon-art person-art-profiles";

    const label = document.createElement("span");
    label.className = "icon-label";
    label.textContent = name;
    cell.append(art, label);

    cell.addEventListener("dblclick", function () {
      askProfiles(name);
    });
    // Only for somebody who may actually hand one out. A drag that is always
    // refused is worse than no drag: it looks like the server is broken rather
    // than like the rule it is.
    if (draggable) dragProfile(cell, name, from);
    return cell;
  }

  /**
   * Let a profile be dragged onto somebody, or off them.
   *
   * The same shape as `dragIcon` and deliberately not the same function: that
   * one carries a dbref, reports where an icon was left, and drops into any
   * folder. A profile has no dbref, has nowhere on the desktop to be left, and
   * belongs only on a person.
   */
  function dragProfile(cell, name, from) {
    let start = null;
    let ghost = null;
    cell.addEventListener("pointerdown", function (event) {
      if (event.button !== 0) return;
      start = { x: event.clientX, y: event.clientY, moving: false };
      cell.setPointerCapture(event.pointerId);
    });
    cell.addEventListener("pointermove", function (event) {
      if (!start) return;
      if (!start.moving) {
        const travelled =
          Math.abs(event.clientX - start.x) + Math.abs(event.clientY - start.y);
        if (travelled < DRAG_THRESHOLD) return;
        start.moving = true;
        // A copy that follows the pointer, rather than the icon itself: the
        // icon belongs to a list that is about to be redrawn under it.
        ghost = cell.cloneNode(true);
        ghost.classList.add("dragging", "placed");
        document.body.appendChild(ghost);
      }
      event.preventDefault();
      ghost.style.left = event.clientX - 24 + "px";
      ghost.style.top = event.clientY - 18 + "px";
      const onto = personUnder(event.clientX, event.clientY, from);
      clearFolderTargets();
      if (onto) onto.classList.add("drop-into");
    });
    const drop = function (event) {
      if (!start) return;
      const moved = start.moving;
      start = null;
      if (ghost) {
        ghost.remove();
        ghost = null;
      }
      if (event.pointerId !== undefined && cell.hasPointerCapture(event.pointerId)) {
        cell.releasePointerCapture(event.pointerId);
      }
      if (!moved) return;
      const onto = personUnder(event.clientX, event.clientY, from);
      clearFolderTargets();
      if (onto) {
        send({ type: "assign", profile: name, who: Number(onto.dataset.dbref), holds: true });
        return;
      }
      // Dropped nowhere in particular. From a person's window that means take
      // it away; from the Profiles folder it means nothing at all, because a
      // profile has no home on the desktop to be dropped onto.
      if (from !== undefined) {
        send({ type: "assign", profile: name, who: Number(from), holds: false });
      }
    };
    cell.addEventListener("pointerup", drop);
    cell.addEventListener("pointercancel", drop);
  }

  /** A person's window under this point, other than the one dragged from. */
  function personUnder(x, y, from) {
    for (const panel of document.querySelectorAll(".detail.detail-player")) {
      if (String(panel.dataset.dbref) === String(from)) continue;
      const box = panel.getBoundingClientRect();
      if (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) {
        return panel;
      }
    }
    return null;
  }

  // ---- The audit ----

  const PERSON_BOXES = [
    ["connections", "Connections"],
    ["speech", "What was said"],
    ["objects", "Objects"],
    ["admin", "Admin"],
  ];

  /** The filter row and an empty list, which the answer fills in. */
  function personHistory(view) {
    const wrap = document.createElement("div");
    wrap.className = "person-history";

    const ask = personAsk.get(view.dbref) || newPersonAsk();
    personAsk.set(view.dbref, ask);

    const find = document.createElement("div");
    find.className = "explorer-find";

    const box = document.createElement("label");
    box.className = "explorer-box";
    const field = document.createElement("input");
    field.type = "search";
    field.placeholder = "Search";
    field.setAttribute("aria-label", "Search this history");
    field.autocomplete = "off";
    field.value = ask.search;
    box.appendChild(field);
    find.appendChild(box);

    const ticks = document.createElement("div");
    ticks.className = "explorer-ticks";
    // A place has one kind of history and there is nothing to tick: boxes that
    // only ever narrow a list to itself are four controls that do nothing.
    for (const [key, label] of view.view === "room" ? [] : PERSON_BOXES) {
      const tick = document.createElement("label");
      tick.className = "explorer-tick";
      tick.dataset.tick = key;
      // `check`, not `input`: the page's own input box is a module-level
      // `input`, and a local of that name shadows it.
      const check = document.createElement("input");
      check.type = "checkbox";
      check.checked = !!ask[key];
      const mark = document.createElement("span");
      mark.className = "explorer-mark";
      const caption = document.createElement("span");
      caption.textContent = label;
      tick.append(check, mark, caption);
      ticks.appendChild(tick);
      check.addEventListener("change", function () {
        ask[key] = check.checked;
        askPersonHistory(view.dbref);
      });
    }
    find.appendChild(ticks);
    wrap.appendChild(find);

    const list = document.createElement("div");
    list.className = "person-log";
    wrap.appendChild(list);

    const foot = document.createElement("div");
    foot.className = "explorer-foot";
    wrap.appendChild(foot);

    // Debounced, for the same reason the explorer's is: a keystroke is not a
    // question, it is somebody part way through asking one.
    let soon = null;
    field.addEventListener("input", function () {
      if (soon) stop(soon);
      soon = after(180, function () {
        soon = null;
        ask.search = field.value;
        askPersonHistory(view.dbref);
      });
    });

    list.textContent = "";
    const waiting = document.createElement("p");
    waiting.className = "detail-what";
    waiting.textContent = "Looking…";
    list.appendChild(waiting);
    return wrap;
  }

  function askPersonHistory(dbref) {
    const ask = personAsk.get(dbref) || newPersonAsk();
    send({
      type: "history",
      dbref: dbref,
      speech: ask.speech,
      connections: ask.connections,
      admin: ask.admin,
      objects: ask.objects,
      search: ask.search,
    });
  }

  /** The answer. Drawn into whichever window asked, if it is still open. */
  function drawPersonHistory(view) {
    // A place's window as well as a person's. `personUnder` above stays
    // people-only on purpose: a profile is something somebody holds, and a
    // room holds nothing of the kind.
    for (const panel of document.querySelectorAll(
      ".detail.detail-player, .detail.detail-room"
    )) {
      if (String(panel.dataset.dbref) !== String(view.dbref)) continue;
      const list = panel.querySelector(".person-log");
      const foot = panel.querySelector(".person-history .explorer-foot");
      if (!list) continue;
      list.replaceChildren();

      const rows = view.entries || [];
      if (!rows.length) {
        const empty = document.createElement("p");
        empty.className = "detail-what";
        empty.textContent = "Nothing to show.";
        list.appendChild(empty);
      }
      for (const row of rows) {
        const line = document.createElement("div");
        line.className = "person-line person-line-" + (row.group || "other");
        const when = document.createElement("span");
        when.className = "person-when";
        when.textContent = shortWhen(row.at);
        when.title = row.at;
        const what = document.createElement("span");
        what.className = "person-what";
        what.textContent = row.text;
        line.append(when, what);
        list.appendChild(line);
      }
      if (foot) {
        // Two halves with two different reaches, said plainly rather than left
        // to look like an empty week: what was said is kept for a few days and
        // then thrown away, and what was done to objects is in the change log
        // and goes back to the beginning of the world.
        // A place remembers as far back as the change log goes, which is to
        // the beginning of the world — nothing about it was written for this,
        // so nothing about it is thrown away.
        if (view.kept_days === null || view.kept_days === undefined) {
          foot.textContent = "What has come and gone here, as far back as this world goes.";
        } else {
          foot.textContent = view.full
            ? "Speech and connections are kept for " + view.kept_days + " days."
            : "You may see when " + view.name + " was connected, and no more.";
        }
      }
    }
  }

  /**
   * A timestamp somebody can read at a glance.
   *
   * The whole of it is on the row's title, so the exact moment is one hover
   * away — but a column of forty full RFC 3339 stamps is a column nobody reads.
   */
  function shortWhen(at) {
    if (typeof at !== "string") return "";
    const day = at.slice(5, 10).replace("-", "/");
    const time = at.slice(11, 16);
    if (!day || !time) return at;
    return day + " " + time;
  }

  // ---- Saying one thing ----
  //
  // The generic message window: a title bar with its close control, some
  // words, and an OK. Everything the desktop refuses goes through here, and so
  // does `alert` in GOMTalk, so there is one of these rather than one per
  // caller — and one *at a time*, because a window that could stack would let
  // a script in a loop paper over the whole screen.

  const DIALOG = "dialog";

  /**
   * Put one message in front of somebody.
   *
   * `title` is optional and usually absent: most of these are refusals, and a
   * refusal that had to be titled before it could be shown is a refusal
   * nobody would bother to write.
   */
  function showDialog(message) {
    const text = (message && message.text) || "";
    if (!text) return;
    const made = makeWindow({
      key: DIALOG,
      title: (message && message.title) || "GOM",
      className: "detail-dialog",
    });
    // So a desktop replacing this one puts it back up: a message somebody has
    // not read yet is exactly the thing that should survive a swap.
    opening.set(made.key, { type: "dialog", title: message.title, text: text });

    const said = document.createElement("p");
    said.className = "dialog-text";
    said.textContent = text;
    made.body.appendChild(said);

    const row = document.createElement("div");
    row.className = "dialog-buttons";
    const ok = document.createElement("button");
    ok.type = "button";
    ok.className = "dialog-ok";
    ok.textContent = "OK";
    ok.addEventListener("click", made.close);
    row.appendChild(ok);
    made.body.appendChild(row);

    // Announced rather than merely drawn, so a screen reader says it instead
    // of leaving somebody to notice a window has appeared.
    made.panel.setAttribute("role", "alertdialog");
    made.panel.setAttribute("aria-label", text);

    raise(made.panel);
    // Focused, so Enter and Space dismiss it and Escape is not the only way
    // out. Late enough that the window is in the document to be focused.
    after(0, function () {
      ok.focus();
    });
    return made;
  }

  /** Contents as icons, or as bigger pictures for a gallery. */
  function shelf(view, kind) {
    const wrap = document.createElement("div");
    wrap.className = kind === "gallery" ? "shelf shelf-gallery" : "shelf";
    const contents = view.contents || [];
    if (!contents.length) {
      const empty = document.createElement("p");
      empty.className = "detail-what";
      empty.textContent = "Empty.";
      wrap.appendChild(empty);
      return wrap;
    }
    for (const entry of contents) {
      // The same icon the room draws, so a thing looks like itself wherever it
      // is being looked at.
      wrap.appendChild(makeIcon(entry, { placeable: false }));
    }
    return wrap;
  }

  /** Contents as a column of names — denser, for something holding a lot. */
  function nameList(contents) {
    const list = document.createElement("ul");
    list.className = "detail-list";
    for (const entry of contents) {
      const item = document.createElement("li");
      item.textContent = entry.name + (entry.connected === false ? " (asleep)" : "");
      item.dataset.dbref = entry.dbref;
      item.addEventListener("dblclick", function () {
        send({ type: "open", dbref: entry.dbref });
      });
      list.appendChild(item);
    }
    return list;
  }

  /** Something written down, read rather than inspected. */
  function page(view) {
    const wrap = document.createElement("div");
    wrap.className = "note";
    const body = document.createElement("p");
    body.className = "note-text";
    body.textContent = view.text || "Nothing is written here.";
    wrap.appendChild(body);
    return wrap;
  }

  // ---- Panels ----
  //
  // A window a script asked for. The server sends what is in it — a title, some
  // items, some buttons, and how many may be picked — and this decides what
  // that looks like. Neither end knows anything about the other's business,
  // which is what makes the Approval Gallery a script rather than a feature.

  // ---- The object explorer ----
  //
  // One window, and `WHO` is that window with its question already asked. Two
  // would have meant two lists of people to keep agreeing with each other.
  //
  // Nothing here decides what may be seen. The checkmarks are a request; the
  // answer says what was actually searched, and the window follows the answer
  // rather than what it asked for — so a page that asked for the whole world
  // and was given its own things shows its own things, and shows that it did.

  const EXPLORER = "explorer";

  /** What the window last asked for, so a keystroke can ask again. */
  let exploring = null;

  function showExplorer(view) {
    const made = windows.get(EXPLORER);
    const panel = made || buildExplorer();
    if (!panel) return;
    drawFound(panel, view);
    if (view.open && made) raise(made);
  }

  /** Ask the world, with whatever the window is currently set to. */
  function askExplorer(open) {
    if (!exploring) return;
    send({
      type: "explore",
      query: exploring.query,
      people: exploring.people,
      objects: exploring.objects,
      connected: exploring.connected,
      all: exploring.all,
      open: !!open,
    });
  }

  function buildExplorer() {
    const made = makeWindow({
      key: EXPLORER,
      title: "Object Explorer",
      className: "detail-explorer",
    });
    opening.set(made.key, { type: "explorer", open: true, rows: [] });

    const find = document.createElement("div");
    find.className = "explorer-find";

    const box = document.createElement("label");
    box.className = "explorer-box";
    const field = document.createElement("input");
    field.type = "search";
    field.placeholder = "Name";
    field.setAttribute("aria-label", "Filter by name");
    field.autocomplete = "off";
    box.appendChild(field);
    find.appendChild(box);

    const ticks = document.createElement("div");
    ticks.className = "explorer-ticks";
    const boxes = {};
    for (const [key, label] of [
      ["people", "People"],
      ["objects", "Objects"],
      ["connected", "Connected only"],
      ["all", "All"],
    ]) {
      const tick = document.createElement("label");
      tick.className = "explorer-tick";
      tick.dataset.tick = key;
      const input = document.createElement("input");
      input.type = "checkbox";
      const mark = document.createElement("span");
      mark.className = "explorer-mark";
      const text = document.createElement("span");
      text.textContent = label;
      tick.append(input, mark, text);
      ticks.appendChild(tick);
      boxes[key] = input;
    }
    find.appendChild(ticks);
    made.body.appendChild(find);

    const list = document.createElement("div");
    list.className = "explorer-list";
    made.body.appendChild(list);

    const foot = document.createElement("div");
    foot.className = "explorer-foot";
    made.body.appendChild(foot);

    made.panel.explorer = { field: field, boxes: boxes, list: list, foot: foot };

    // Typed rather than pressed: a search box that needed a button would be a
    // search box people stopped using. Debounced, because a keystroke is not a
    // question — it is somebody part way through asking one.
    let soon = null;
    const changed = function () {
      if (soon) stop(soon);
      soon = after(180, function () {
        soon = null;
        readExplorer(made.panel);
        askExplorer(false);
      });
    };
    field.addEventListener("input", changed);
    for (const key of Object.keys(boxes)) {
      boxes[key].addEventListener("change", function () {
        readExplorer(made.panel);
        askExplorer(false);
      });
    }
    return made.panel;
  }

  /** Take what the window is set to, and remember it as the question. */
  function readExplorer(panel) {
    const parts = panel.explorer;
    if (!parts) return;
    exploring = {
      query: parts.field.value,
      people: parts.boxes.people.checked,
      objects: parts.boxes.objects.checked,
      connected: parts.boxes.connected.checked,
      all: parts.boxes.all.checked,
    };
  }

  function drawFound(panel, view) {
    const parts = panel.explorer;
    if (!parts) return;

    // The answer decides, not the request. A page that asked for the whole
    // world and was given its own things must show its own things and say so,
    // or somebody would read a short list as an empty world.
    const asked = view.asked || {};
    for (const key of ["people", "objects", "connected", "all"]) {
      if (typeof asked[key] === "boolean") parts.boxes[key].checked = asked[key];
    }
    readExplorer(panel);

    // Hidden rather than disabled for somebody who cannot control other
    // people's things: a control that is there but refuses is a control that
    // has to be explained.
    const all = parts.boxes.all.closest(".explorer-tick");
    if (all) all.hidden = !view.may_see_all;
    // A column for addresses only where there are addresses to put in it. The
    // rows are laid out by the list, so the list is what is told.
    parts.list.classList.toggle("explorer-hosts", !!view.may_see_hosts);
    // It narrows people and says nothing about objects, so it stops offering
    // to when there are no people in the question.
    const only = parts.boxes.connected.closest(".explorer-tick");
    if (only) only.classList.toggle("explorer-idle", !parts.boxes.people.checked);
    parts.boxes.connected.disabled = !parts.boxes.people.checked;

    parts.list.textContent = "";
    const rows = Array.isArray(view.rows) ? view.rows : [];
    if (!parts.boxes.people.checked && !parts.boxes.objects.checked) {
      parts.list.appendChild(explorerNote("Nothing is ticked, so there is nothing to look through."));
    } else if (!rows.length) {
      parts.list.appendChild(
        explorerNote(view.done ? "Nothing here is called that." : "Searching…")
      );
    } else {
      for (const one of rows) parts.list.appendChild(explorerRow(one));
    }

    const counted = rows.length + (view.capped ? "+" : "");
    parts.foot.textContent = view.done
      ? counted + " found"
      : counted + " found · searching " + (view.looked || 0) + "…";
  }

  function explorerNote(text) {
    const said = document.createElement("p");
    said.className = "explorer-none";
    said.textContent = text;
    return said;
  }

  function explorerRow(one) {
    const row = document.createElement("div");
    row.className = "explorer-row";
    row.dataset.dbref = one.dbref;
    row.tabIndex = 0;
    row.setAttribute("role", "button");

    const ref = document.createElement("span");
    ref.className = "explorer-ref";
    ref.textContent = "#" + one.dbref;

    const who = document.createElement("span");
    who.className = "explorer-who";
    const name = document.createElement("b");
    name.textContent = one.name;
    who.appendChild(name);
    if (one.where) {
      const where = document.createElement("span");
      where.className = "explorer-where";
      where.textContent = one.kind === "exit" ? one.where : "in " + one.where;
      who.appendChild(where);
    }

    row.append(ref, who);
    // Where they are connecting from, for somebody the world was willing to
    // tell. Absent for everybody else — not blanked here, but never sent, so
    // there is nothing in the page to be read out of it.
    if (one.host) {
      const from = document.createElement("span");
      from.className = "explorer-host";
      from.textContent = one.host;
      from.title = "Connecting from " + one.host;
      row.appendChild(from);
    }
    // A chair is not asleep, it is a chair — so a thing is given no state
    // rather than one that would read as being away.
    if (one.connected !== null && one.connected !== undefined) {
      const state = document.createElement("span");
      state.className = one.connected ? "explorer-state explorer-up" : "explorer-state";
      state.textContent = one.connected ? "connected" : "away";
      row.appendChild(state);
    }

    // The same gesture as an icon: what a row stands for is an object, and
    // double-clicking an object is how this desktop opens one.
    row.addEventListener("dblclick", function () {
      send({ type: "open", dbref: one.dbref });
    });
    row.addEventListener("keydown", function (event) {
      if (event.key === "Enter") send({ type: "open", dbref: one.dbref });
    });
    return row;
  }

  // ---- The profile editor ----
  //
  // Every profile, what each one grants, and who holds it. Nothing reaches the
  // world until OK — which is the whole reason it is safe to tick twenty boxes
  // — so what is held here is a *difference from what the server last said*,
  // kept per profile, and applied one profile at a time when the button is
  // pressed.
  //
  // Read-only is not a stripped-down version of the same window. It is the same
  // window with the boxes refusing to move: what a profile grants is the thing
  // worth reading, and hiding what is *not* granted would leave somebody unable
  // to tell a narrow profile from a missing one.

  const PROFILES = "profiles";

  /** The last thing the server said, and what has been changed since. */
  let profileView = null;
  let profileEdits = {};
  let profileTab = "perms";
  let profileOnly = true;

  /** Set while a window is wanted, so an answer cannot conjure one back. */
  let profileWanted = false;

  function showProfiles(view) {
    // The folder is the same list drawn as icons, so it comes back on the same
    // message and parts company here. It keeps none of the editor's state:
    // nothing in it is held and applied, so there is nothing to hold.
    if (view.as === "folder") {
      drawProfileFolder(view);
      return;
    }
    profileView = view;
    // Every apply is answered, and OK closes the window before the answers
    // arrive — so without this the window would shut and then reappear, once
    // per profile that was changed. An answer to something nobody is looking
    // at any more is worth keeping and not worth showing.
    if (!profileWanted && !windows.has(PROFILES)) return;
    const made = windows.get(PROFILES) || buildProfiles();
    if (!made) return;
    drawProfiles();
    raise(windows.get(PROFILES));
  }

  const PROFILE_FOLDER = "profile-folder";

  /**
   * Every profile there is, as icons to drag onto people.
   *
   * A window of its own rather than a tab on the editor: one answers "what may
   * a builder do", the other "who is a builder", and they are reached from
   * different places and by different people.
   */
  function drawProfileFolder(view) {
    const made = makeWindow({
      key: PROFILE_FOLDER,
      title: "All Profiles",
      className: "detail-folder detail-profile-folder",
    });
    opening.set(made.key, { type: "profiles", action: "folder" });
    // No dbref: this window is not an object, and nothing may be dropped into
    // it. `folderUnder` skips it because `data-mine` is never set.
    const wrap = document.createElement("div");
    wrap.className = "shelf person-profiles";
    for (const entry of view.profiles || []) {
      const cell = profileIcon(entry.name, undefined, !!view.mine);
      if (typeof entry.held === "number") {
        cell.title = entry.name + " — held by " + entry.held;
      }
      wrap.appendChild(cell);
    }
    made.body.appendChild(wrap);

    const foot = document.createElement("div");
    foot.className = "explorer-foot";
    foot.textContent = view.mine
      ? "Drag a profile onto somebody's window to give it to them."
      : "Only God may give a profile out.";
    made.body.appendChild(foot);
  }

  /** Ask for one, keeping whatever has been changed and not yet applied. */
  function askProfiles(name) {
    profileWanted = true;
    send({ type: "profiles", action: "open", name: name || "" });
  }

  /**
   * Put it away, whichever way it was put away.
   *
   * Held changes go with it. Nothing was written — that is the whole point of
   * holding them — so there is nothing to undo, and leaving them behind would
   * mean a window opened later started out disagreeing with the world for
   * reasons nobody could see.
   */
  function shutProfiles(close) {
    profileWanted = false;
    profileEdits = {};
    close();
  }

  function buildProfiles() {
    const made = makeWindow({
      key: PROFILES,
      title: "Profiles",
      className: "detail-profiles",
      // The cross means what Cancel means. A window closed with changes still
      // held would leave them waiting for a window that is not there.
      onClose: function () {
        profileWanted = false;
        profileEdits = {};
      },
    });
    opening.set(made.key, { type: "profiles", action: "open" });

    const body = document.createElement("div");
    body.className = "profiles";

    const list = document.createElement("div");
    list.className = "profiles-list";
    list.setAttribute("role", "tablist");
    body.appendChild(list);

    const right = document.createElement("div");
    right.className = "profiles-detail";

    const tabs = document.createElement("div");
    tabs.className = "profiles-tabs";
    for (const [key, label] of [
      ["perms", "Permissions"],
      ["people", "People"],
      ["settings", "Settings"],
    ]) {
      const tab = document.createElement("button");
      tab.type = "button";
      tab.className = "profiles-tab";
      tab.dataset.tab = key;
      tab.textContent = label;
      tab.addEventListener("click", function () {
        profileTab = key;
        drawProfiles();
      });
      tabs.appendChild(tab);
    }
    right.appendChild(tabs);

    const filter = document.createElement("div");
    filter.className = "profiles-filter";
    const only = document.createElement("label");
    only.className = "profiles-tick";
    const onlyBox = document.createElement("input");
    onlyBox.type = "checkbox";
    onlyBox.checked = true;
    const onlyMark = document.createElement("span");
    onlyMark.className = "profiles-mark";
    const onlyWords = document.createElement("span");
    only.append(onlyBox, onlyMark, onlyWords);
    onlyBox.addEventListener("change", function () {
      profileOnly = onlyBox.checked;
      drawProfiles();
    });
    const count = document.createElement("span");
    count.className = "profiles-count";
    filter.append(only, count);
    right.appendChild(filter);

    const rows = document.createElement("div");
    rows.className = "profiles-rows";
    right.appendChild(rows);
    body.appendChild(right);
    made.body.appendChild(body);

    const foot = document.createElement("div");
    foot.className = "profiles-foot";
    const pending = document.createElement("span");
    pending.className = "profiles-pending";
    const keys = document.createElement("span");
    keys.className = "profiles-keys";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "profiles-key";
    cancel.textContent = "Cancel";
    // Nothing was written, so there is nothing to put back: dropping what was
    // held *is* the revert.
    cancel.addEventListener("click", function () {
      shutProfiles(made.close);
    });
    const ok = document.createElement("button");
    ok.type = "button";
    ok.className = "profiles-key profiles-go";
    ok.textContent = "OK";
    ok.addEventListener("click", function () {
      applyProfiles();
      shutProfiles(made.close);
    });
    keys.append(cancel, ok);
    foot.append(pending, keys);
    made.body.appendChild(foot);

    made.panel.profiles = {
      list: list,
      tabs: tabs,
      filter: filter,
      only: onlyBox,
      onlyWords: onlyWords,
      count: count,
      rows: rows,
      pending: pending,
      ok: ok,
    };
    // The rows are rebuilt constantly, so the listener lives on what holds
    // them rather than on each one.
    rows.addEventListener("change", function (event) {
      touchProfile(event.target);
    });
    return made;
  }

  /**
   * What this profile should look like: what the server said, plus what has
   * been changed and not yet applied.
   */
  function draftOf(name) {
    if (!profileEdits[name]) {
      const view = profileView || {};
      profileEdits[name] = {
        all: !!view.all,
        commands: new Set(
          (view.commands || []).filter(function (c) { return c.granted; })
            .map(function (c) { return c.name; })
        ),
        holders: new Set(
          (view.people || []).filter(function (w) { return w.holds; })
            .map(function (w) { return w.dbref; })
        ),
        settings: Object.assign({}, view.settings || {}),
      };
    }
    return profileEdits[name];
  }

  /** How many ticks are waiting for OK. */
  function profileChanges() {
    const view = profileView;
    if (!view) return 0;
    let n = 0;
    for (const name of Object.keys(profileEdits)) {
      // Only the one on screen can be compared against what the server said;
      // the rest were compared when they were changed and are counted whole.
      if (name !== view.chosen) {
        n += 1;
        continue;
      }
      const draft = profileEdits[name];
      if (draft.all !== !!view.all) n += 1;
      for (const command of view.commands || []) {
        if (draft.commands.has(command.name) !== !!command.granted) n += 1;
      }
      for (const who of view.people || []) {
        if (draft.holders.has(who.dbref) !== !!who.holds) n += 1;
      }
      for (const key of Object.keys(view.settings || {})) {
        if (String(draft.settings[key]) !== String(view.settings[key])) n += 1;
      }
    }
    return n;
  }

  function touchProfile(box) {
    const view = profileView;
    if (!view || !view.mine) return;
    const draft = draftOf(view.chosen);
    if (box.dataset.command) {
      // Unticking one of an "everything" profile turns it into a list, which
      // is the only honest thing it can become.
      if (draft.all) {
        draft.all = false;
        draft.commands = new Set(
          (view.commands || []).map(function (c) { return c.name; })
        );
      }
      if (box.checked) {
        draft.commands.add(box.dataset.command);
      } else {
        draft.commands.delete(box.dataset.command);
      }
    } else if (box.dataset.who) {
      const dbref = Number(box.dataset.who);
      if (box.checked) {
        draft.holders.add(dbref);
      } else {
        draft.holders.delete(dbref);
      }
    } else if (box.dataset.setting) {
      draft.settings[box.dataset.setting] =
        box.type === "checkbox" ? box.checked : box.value;
    }
    drawProfiles();
  }

  function applyProfiles() {
    const view = profileView;
    if (!view || !view.mine) return;
    const names = Object.keys(profileEdits);
    if (!names.length) return;
    for (const name of names) {
      const draft = profileEdits[name];
      const settings = draft.settings || {};
      send({
        type: "profiles",
        action: "apply",
        name: name,
        change: {
          all: !!draft.all,
          commands: Array.from(draft.commands),
          holders: Array.from(draft.holders),
          read: settings.read || "",
          write: settings.write || "",
          delete: settings["delete"] || "",
          priority: Number(settings.priority) || 5,
          hosts: settings.hosts || "",
          allow: settings.allow || "",
          deny: settings.deny || "",
          make_characters: !!settings.make_characters,
          description: settings.description || "",
        },
      });
    }
    profileEdits = {};
  }

  /** A checkbox, ticked or not, movable or not. */
  function profileBox(on, locked, mark, value) {
    const wrap = document.createElement("label");
    wrap.className = locked ? "profiles-tick profiles-locked" : "profiles-tick";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = !!on;
    box.disabled = !!locked;
    box.dataset[mark] = value;
    const tick = document.createElement("span");
    tick.className = "profiles-mark";
    wrap.append(box, tick);
    return wrap;
  }

  function drawProfiles() {
    const panel = windows.get(PROFILES);
    const view = profileView;
    if (!panel || !panel.profiles || !view) return;
    const parts = panel.profiles;
    const locked = !view.mine;
    const draft = draftOf(view.chosen);

    parts.list.textContent = "";
    for (const one of view.profiles || []) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "profiles-name";
      button.setAttribute("role", "tab");
      button.setAttribute("aria-selected", String(one.name === view.chosen));
      const who = document.createElement("span");
      who.textContent = one.name;
      const held = document.createElement("span");
      held.className = "profiles-held";
      held.textContent = locked ? (one.held ? "yours" : "") : String(one.held);
      button.append(who, held);
      button.addEventListener("click", function () {
        askProfiles(one.name);
      });
      parts.list.appendChild(button);
    }

    for (const tab of parts.tabs.querySelectorAll(".profiles-tab")) {
      tab.setAttribute("aria-selected", String(tab.dataset.tab === profileTab));
    }
    parts.filter.hidden = profileTab === "settings";
    parts.only.checked = profileOnly;
    parts.onlyWords.textContent =
      profileTab === "perms" ? "Show only applied" : "Show only those in it";
    parts.rows.textContent = "";

    if (profileTab === "perms") drawProfileCommands(parts, view, draft, locked);
    else if (profileTab === "people") drawProfilePeople(parts, view, draft, locked);
    else drawProfileSettings(parts, view, draft, locked);

    const waiting = profileChanges();
    parts.pending.textContent = locked
      ? "Read-only. Only God may change a profile."
      : waiting
        ? waiting + " change" + (waiting === 1 ? "" : "s") + " waiting for OK."
        : "No changes.";
    parts.ok.disabled = locked;
  }

  function drawProfileCommands(parts, view, draft, locked) {
    if (draft.all) {
      const said = document.createElement("p");
      said.className = "profiles-none";
      said.textContent =
        "This profile grants every command, including ones added later. " +
        "Untick one to make it a list instead.";
      parts.rows.appendChild(said);
      // Something to untick, or "untick one" is advice nobody can take.
      const list = (view.commands || []).slice(0, 1);
      for (const command of list) parts.rows.appendChild(commandRow(command, draft, locked));
      parts.count.textContent = "every command";
      return;
    }
    const shown = (view.commands || []).filter(function (command) {
      return !profileOnly || draft.commands.has(command.name);
    });
    parts.count.textContent =
      draft.commands.size + " of " + (view.commands || []).length + " granted";
    if (!shown.length) {
      parts.rows.appendChild(
        profileNote("Nothing granted yet. Untick “Show only applied” to add something.")
      );
      return;
    }
    for (const command of shown) {
      parts.rows.appendChild(commandRow(command, draft, locked));
    }
    // Names in the set that this window never shows — an alias, or a command
    // since removed. Said rather than hidden, because they are kept on save
    // and somebody looking at a count that does not add up deserves to know
    // why.
    if ((view.stale || []).length) {
      parts.rows.appendChild(
        profileNote(
          "Also grants " + view.stale.join(", ") +
            ", which this server no longer has a command for. Kept as written."
        )
      );
    }
  }

  function commandRow(command, draft, locked) {
    const on = draft.commands.has(command.name);
    const row = document.createElement("div");
    row.className = on !== !!command.granted ? "profiles-row profiles-touched" : "profiles-row";
    const name = document.createElement("span");
    name.className = "profiles-verb";
    name.textContent = command.name;
    const about = document.createElement("span");
    about.className = "profiles-about";
    about.textContent = command.help || "";
    row.append(profileBox(on, locked, "command", command.name), name, about);
    return row;
  }

  function drawProfilePeople(parts, view, draft, locked) {
    const people = view.people || [];
    const shown = people.filter(function (who) {
      return !profileOnly || draft.holders.has(who.dbref);
    });
    parts.count.textContent = locked
      ? draft.holders.size
        ? "you hold it"
        : "you do not hold it"
      : draft.holders.size + " of " + people.length + " hold it";
    if (!shown.length) {
      parts.rows.appendChild(
        profileNote(
          locked
            ? "You do not hold this profile."
            : "Nobody holds this. Untick “Show only those in it” to give it to somebody."
        )
      );
      return;
    }
    for (const who of shown) {
      const on = draft.holders.has(who.dbref);
      const row = document.createElement("div");
      row.className = on !== !!who.holds ? "profiles-row profiles-touched" : "profiles-row";
      const name = document.createElement("span");
      name.className = "profiles-verb";
      name.textContent = who.name;
      const ref = document.createElement("span");
      ref.className = "profiles-about";
      ref.textContent = "#" + who.dbref;
      row.append(profileBox(on, locked, "who", who.dbref), name, ref);
      parts.rows.appendChild(row);
    }
  }

  const PROFILE_SCOPES = [
    ["nothing", "nothing"],
    ["own", "their own things"],
    ["not_gods", "everything but God’s"],
    ["everything", "everything"],
  ];

  function drawProfileSettings(parts, view, draft, locked) {
    const wrap = document.createElement("div");
    wrap.className = "profiles-settings";
    const settings = draft.settings || {};

    const line = function (label, field) {
      const row = document.createElement("div");
      row.className = "profiles-set";
      const words = document.createElement("label");
      words.textContent = label;
      row.append(words, field);
      wrap.appendChild(row);
      return field;
    };
    const note = function (text) {
      const said = document.createElement("p");
      said.className = "profiles-hint";
      said.textContent = text;
      wrap.appendChild(said);
    };

    for (const [key, label] of [
      ["read", "May look at"],
      ["write", "May change"],
      ["delete", "May destroy"],
    ]) {
      const pick = document.createElement("select");
      pick.disabled = locked;
      pick.dataset.setting = key;
      for (const [value, words] of PROFILE_SCOPES) {
        const choice = document.createElement("option");
        choice.value = value;
        choice.textContent = words;
        choice.selected = settings[key] === value;
        pick.appendChild(choice);
      }
      line(label, pick);
    }

    const priority = document.createElement("input");
    priority.type = "number";
    priority.min = "1";
    priority.max = "10";
    priority.value = settings.priority === undefined ? 5 : settings.priority;
    priority.disabled = locked;
    priority.dataset.setting = "priority";
    line("Script priority", priority);
    note("1 is fastest, 10 slowest. A character gets the best of the profiles they hold.");

    for (const [key, label, hint] of [
      ["hosts", "Scripts may reach", "Host patterns, space separated. * is anywhere."],
      ["allow", "May connect from", "Empty means anywhere not denied."],
      ["deny", "May not connect from", "A deny always wins."],
    ]) {
      const field = document.createElement("input");
      field.type = "text";
      field.value = settings[key] || "";
      field.placeholder = key === "hosts" ? "nowhere" : "anywhere";
      field.disabled = locked;
      field.dataset.setting = key;
      line(label, field);
      note(hint);
    }

    const make = profileBox(settings.make_characters, locked, "setting", "make_characters");
    line("May make characters", make);

    if (view.settings && view.settings.built_in) {
      note("A built-in profile. It cannot be renamed or deleted; what it grants can still be changed.");
    }
    parts.rows.appendChild(wrap);
  }

  function profileNote(text) {
    const said = document.createElement("p");
    said.className = "profiles-none";
    said.textContent = text;
    return said;
  }

  // ---- The jukebox ----
  //
  // The room plays, not the window. Everybody standing there hears whatever is
  // going, whether or not they have opened anything — so the audio element and
  // everything that drives it live out here, and the window is a view onto it
  // rather than the thing itself. That is also why the element is outside
  // `#desktop`: a desktop swap takes down every window, and a deploy is a
  // routine event, so music that lived in one would stop mid-song every time
  // somebody pushed a change.
  //
  // The clock is one number per report. Where the song should be is the offset
  // the server sent plus however long ago it arrived — and *however long ago*
  // is measured with `performance.now()`, which only ever counts forward. The
  // wall clock steps when a machine syncs time and jumps when a laptop wakes
  // up, and either would move the music.

  // ---- YouTube ----
  //
  // The one source that cannot be played by anything we write. YouTube's media
  // lives on addresses that are signed by running YouTube's own obfuscated
  // player code, are locked to the address that asked for them, and are served
  // without any header letting another site read them — so a browser refuses to
  // load them into an element of ours, and the only way round that is to proxy
  // the stream through this server, which is the one thing a jukebox playing
  // "from YouTube" must not do.
  //
  // So: their player, in a hidden frame, driven by the same controls as
  // everything else. Fetched **the first time somebody plays a YouTube link**
  // and never before, so a desktop that plays none asks youtube.com for
  // nothing at all.

  const tube = document.getElementById("jukebox-tube");
  /** The box both pictures live in, positioned over the window that shows it. */
  const screenBox = document.getElementById("jukebox-screen");
  /** Our own player, for anything a browser will play for us. */
  const videoBox = document.getElementById("jukebox-video");
  const vimeoBox = document.getElementById("jukebox-vimeo");
  /** Their player object, once it exists. */
  let tubePlayer = null;
  let tubeReady = false;
  /** Set when a video refuses to be embedded, so the window can say so. */
  let tubeRefused = "";
  /** The pending "did it actually start?" check. */
  let tubeWatch = null;

  /**
   * The video a link names, if it names one.
   *
   * Strict about the identifier rather than trusting the address it came from:
   * whatever is written in a playlist ends up inside a request to somebody
   * else's site, and eleven characters of a known alphabet is the whole of
   * what a video is called.
   */
  function youtubeId(url) {
    const text = String(url || "");
    let found = "";
    const short = text.match(/^https?:\/\/(?:www\.)?youtu\.be\/([^?&/]+)/i);
    const watch = text.match(/^https?:\/\/(?:www\.|m\.)?youtube\.com\/watch\?(?:.*&)?v=([^&]+)/i);
    const embed = text.match(/^https?:\/\/(?:www\.)?youtube\.com\/(?:embed|shorts|live)\/([^?&/]+)/i);
    if (short) found = short[1];
    else if (watch) found = watch[1];
    else if (embed) found = embed[1];
    if (!found) return "";
    return /^[A-Za-z0-9_-]{6,20}$/.test(found) ? found : "";
  }

  /** Fetch their player, once, the first time one is actually wanted. */
  function loadYouTube() {
    if (tubePlayer || document.getElementById("youtube-api")) return;
    // The name their script calls when it is ready. A global, because that is
    // the only way it will talk to us.
    window.onYouTubeIframeAPIReady = makeTube;
    const script = document.createElement("script");
    script.id = "youtube-api";
    script.src = "https://www.youtube.com/iframe_api";
    document.head.appendChild(script);
  }

  function makeTube() {
    if (tubePlayer || !window.YT || !window.YT.Player) return;
    tubePlayer = new window.YT.Player("jukebox-tube-slot", {
      // Filling whatever the screen has been given, rather than the nothing it
      // used to be told to fill: there is a picture to see now.
      height: "100%",
      width: "100%",
      // Still no controls of their own. Ours drive the *room*, and a second set
      // that moved only this listener would put everybody out of step — which
      // is also why the screen takes no clicks at all.
      //
      // `cc_load_policy: 0` asks for no subtitles. It is only an ask — a
      // person who has turned captions on in their own YouTube settings gets
      // them anyway — so the modules are unloaded as well once the player is
      // there, which is the part that actually takes them off.
      playerVars: {
        autoplay: 0,
        controls: 0,
        disablekb: 1,
        playsinline: 1,
        cc_load_policy: 0,
      },
      events: {
        onReady: function () {
          tubeReady = true;
          hushCaptions();
          followSound();
        },
        onStateChange: function (event) {
          // 1 is playing. Whatever the browser thought about being asked
          // unprompted, it has plainly got over it.
          if (event.data === 1 && needsAClick) {
            needsAClick = false;
            drawSound();
          }
          // 0 is ended. Said rather than decided, exactly as the audio element
          // says it: the server ignores a report about a track that is no
          // longer the one playing.
          if (event.data === 0 && heard) {
            send({
              type: "sound",
              dbref: heard.dbref,
              action: "ended",
              track: heard.track,
            });
          }
        },
        onError: function () {
          // An upload can forbid being embedded, and there is nothing to be
          // done about it — but a player that simply sat there would look
          // broken rather than refused.
          tubeRefused = "YouTube will not let that one play outside its own site.";
          drawSound();
        },
      },
    });
  }

  /**
   * Take the subtitles off.
   *
   * `cc_load_policy` is a request and loses to whatever somebody has set in
   * their own YouTube account, so the captions are unloaded outright. Both
   * names, because the HTML5 player answers to `captions` and the older one to
   * `cc`, and asking for a module that is not there costs nothing.
   *
   * Said again after every load: a new video brings its own back.
   */
  function hushCaptions() {
    if (!tubePlayer || !tubePlayer.unloadModule) return;
    for (const module of ["captions", "cc"]) {
      try {
        tubePlayer.unloadModule(module);
      } catch (e) {
        // Not every build of their player has both.
      }
    }
  }

  function stopTube() {
    if (tubePlayer && tubeReady && tubePlayer.pauseVideo) tubePlayer.pauseVideo();
  }

  // ---- The screen ----
  //
  // Anything with a picture plays in a box that lives outside the desktop and
  // is *positioned over* a hole in the media window. Not inside it:
  // re-parenting an iframe reloads it, so a picture that moved in when a window
  // opened would start the track again — and every window is torn down on a
  // desktop swap, which is the whole reason the audio lives out there too.
  //
  // The cost is that the two have to be kept in step by hand, which is what
  // `placeScreen` is, and why it is called from everything that can move a
  // window.

  // ---- Live streams ----
  //
  // A `.m3u8` is a playlist of short pieces rather than a file, which is how
  // anything actually live is served. Safari plays one straight from `src`;
  // everywhere else needs a library, and it is fetched the first time somebody
  // plays one and never before — the same bargain YouTube's player makes, and
  // for the same reason.

  /** Their library, once it exists, and the attachment it is driving. */
  let hlsLib = null;
  let hlsPlaying = null;
  let hlsFor = "";

  function isHls(url) {
    if (typeof url !== "string") return false;
    return /\.m3u8(\?|#|$)/i.test(url.split("#")[0]);
  }

  /** Whether this browser needs help with one. */
  function needsHls() {
    return !videoBox.canPlayType("application/vnd.apple.mpegurl");
  }

  function loadHls() {
    if (hlsLib || document.getElementById("hls-api")) return;
    const script = document.createElement("script");
    script.id = "hls-api";
    // Pinned, and from the one CDN this page is willing to ask.
    script.src = "https://cdnjs.cloudflare.com/ajax/libs/hls.js/1.5.17/hls.min.js";
    script.addEventListener("load", function () {
      hlsLib = window.Hls && window.Hls.isSupported() ? window.Hls : null;
      followSound();
    });
    document.head.appendChild(script);
  }

  /** Point the video element at a live stream, however this browser takes one. */
  function followHls(url) {
    // Whatever was attached before, if it was a different stream. Done here
    // rather than by the caller so both ways of taking one — the browser's own
    // and the library's — let go of the last.
    if (hlsFor && hlsFor !== url) stopHls();
    if (!needsHls()) {
      if (videoBox.src !== url) videoBox.src = url;
      hlsFor = url;
      return true;
    }
    if (!hlsLib) {
      loadHls();
      return false;
    }
    if (hlsFor !== url) {
      hlsPlaying = new hlsLib();
      hlsPlaying.loadSource(url);
      hlsPlaying.attachMedia(videoBox);
      hlsFor = url;
    }
    return true;
  }

  function stopHls() {
    if (hlsPlaying) {
      hlsPlaying.destroy();
      hlsPlaying = null;
    }
    hlsFor = "";
  }

  // ---- Vimeo ----
  //
  // The same arrangement as YouTube and for the same reason — their media
  // cannot be played by anything we write — with one difference that runs
  // through all of it: their player answers in promises, so where the track is
  // has to be *kept* as it is reported rather than asked for when it is wanted.

  let vimeoPlayer = null;
  let vimeoReady = false;
  let vimeoFor = "";
  /** Where their player last said it was, because asking returns a promise. */
  let vimeoAt = 0;

  function vimeoId(url) {
    if (typeof url !== "string") return "";
    const found =
      url.match(/player\.vimeo\.com\/video\/(\d+)/i) ||
      url.match(/vimeo\.com\/(?:channels\/[\w-]+\/)?(\d+)/i);
    return found ? found[1] : "";
  }

  function loadVimeo() {
    if (vimeoPlayer || document.getElementById("vimeo-api")) return;
    const script = document.createElement("script");
    script.id = "vimeo-api";
    script.src = "https://player.vimeo.com/api/player.js";
    script.addEventListener("load", function () {
      followSound();
    });
    document.head.appendChild(script);
  }

  function followVimeo(id, should) {
    if (!window.Vimeo || !window.Vimeo.Player) {
      loadVimeo();
      return;
    }
    if (vimeoFor !== id) {
      // Taken down rather than paused: their player is built around one video,
      // and a second one in the same slot would leave the first playing behind
      // it.
      endVimeo();
      const slot = document.getElementById("jukebox-vimeo-slot");
      if (!slot) return;
      vimeoReady = false;
      vimeoFor = id;
      vimeoPlayer = new window.Vimeo.Player(slot, {
        id: id,
        // Theirs off, ours on, for the same reason as YouTube's.
        controls: false,
        playsinline: true,
      });
      vimeoPlayer.on("timeupdate", function (at) {
        vimeoAt = (at && at.seconds) || 0;
      });
      vimeoPlayer.on("ended", function () {
        if (!heard) return;
        send({ type: "sound", dbref: heard.dbref, action: "ended", track: heard.track });
      });
      vimeoPlayer.ready().then(function () {
        vimeoReady = true;
        vimeoPlayer.setCurrentTime(Math.max(0, soundShouldBe())).catch(function () {});
        vimeoPlayer.play().catch(function () {
          needsAClick = true;
          drawSound();
        });
      });
      return;
    }
    if (!vimeoReady) return;
    if (Math.abs(vimeoAt - should) > 1.5) {
      vimeoPlayer.setCurrentTime(Math.max(0, should)).catch(function () {});
    }
    vimeoPlayer.play().catch(function () {
      needsAClick = true;
      drawSound();
    });
  }

  function stopVimeo() {
    if (!vimeoPlayer) return;
    // Taken down rather than paused when the track changes: their player is
    // built around one video and swapping the id is not a thing it does.
    if (vimeoPlayer.pause) vimeoPlayer.pause().catch(function () {});
  }

  function endVimeo() {
    if (vimeoPlayer && vimeoPlayer.destroy) vimeoPlayer.destroy().catch(function () {});
    vimeoPlayer = null;
    vimeoReady = false;
    vimeoFor = "";
    vimeoAt = 0;
  }

  /** Whether what is playing is something to look at. */
  function watchable(track) {
    if (!track) return false;
    // Either the server said so — it stored the file and knows its type — or
    // the address ends in something only a picture ends in. The server has
    // nothing to go on for a written URL but the text of it, so that half is
    // worked out here.
    return (
      !!track.video ||
      !!youtubeId(track.src) ||
      !!vimeoId(track.src) ||
      isHls(track.src) ||
      looksWatchable(track.src)
    );
  }

  /** Whether a written address looks like something with a picture in it. */
  function looksWatchable(url) {
    if (typeof url !== "string") return false;
    const path = url.split("?")[0].split("#")[0].toLowerCase();
    return /\.(mp4|webm|ogv|m4v|mov)$/.test(path);
  }

  /**
   * Put the screen over the hole in the window, or put it away.
   *
   * Called from everything that can move a window, because a fixed box over a
   * window has to be told when the window moves — there is no arrangement in
   * CSS that would follow it.
   */
  function placeScreen() {
    if (!screenBox) return;
    const track = trackOnDeck();
    // Nothing to look at, or nothing in the screen to look at it with: an
    // engine that has never been asked for anything is an empty black box, and
    // putting one over a poster would hide the very thing it was fetched for.
    if (!heard || !watchable(track) || !screenHasSomething(track)) {
      parkScreen();
      return;
    }
    // Not a window on its way out. `closeWindow` marks one and takes it off
    // the screen a moment later, and for that moment it is still in the
    // document with its hole in it — so the picture went on being drawn over a
    // window somebody had just closed, and stayed there, because nothing came
    // along afterwards to move it.
    const stage = document.querySelector(
      '.detail[data-dbref="' + String(heard.dbref) + '"]:not(.closing) .media-stage'
    );
    if (!stage) {
      parkScreen();
      return;
    }
    const box = stage.getBoundingClientRect();
    // A window that is minimised, closing, or not laid out yet measures as
    // nothing. Covering the corner of the screen with a black square would be
    // worse than showing no picture.
    if (box.width < 2 || box.height < 2) {
      parkScreen();
      return;
    }
    const panel = stage.closest(".detail");
    screenBox.style.left = Math.round(box.left) + "px";
    screenBox.style.top = Math.round(box.top) + "px";
    screenBox.style.width = Math.round(box.width) + "px";
    screenBox.style.height = Math.round(box.height) + "px";
    screenBox.style.opacity = "1";
    // Just above the window it is sitting on, so a window raised over that one
    // covers the picture as it covers everything else. `topmost` is pushed past
    // it so the *next* window raised clears it.
    const under = Number(panel && panel.style.zIndex) || 0;
    screenBox.style.zIndex = String(under + 1);
    if (topmost <= under + 1) topmost = under + 1;
  }

  /**
   * Give the hole a shape, by the same rules a picture window follows.
   *
   * `PICTURE_SHARE` of the screen at most and never enlarged, exactly as
   * `sizeToPicture` does it — a window that filled the screen would bury
   * everything it was opened from, and this one has controls under it that
   * have to stay reachable.
   *
   * The shape comes from the picture where the picture will say: our own
   * element reports `videoWidth` once it has read enough of the file. An embed
   * says nothing, so it is taken as sixteen by nine, which is what it will be.
   */
  /**
   * The most of the screen a window may take, as the stylesheet has it.
   *
   * `.detail { max-height: 85vh }` — kept here as well because the stage has to
   * be sized to leave room for the controls *under* it, and a stage that made
   * the window taller than this would simply have the controls clipped away by
   * that rule, out of sight and out of reach. There is a test that the two
   * numbers still agree.
   */
  const WINDOW_SHARE = 0.85;

  function sizeToStage(stage, w, h) {
    // The shape, not the size. An embed reports no size at all and is taken as
    // sixteen by nine — which is a *ratio*, and putting one through a rule that
    // says "never larger than its own size" gave a picture sixteen pixels wide
    // with a video player crushed into it.
    const ratio = (w || 16) / (h || 9);
    // As wide as the window lets it be: a media window has a width of its own,
    // so there is nothing here to work out and nothing to disagree with the
    // stylesheet about. Only the height follows, from the shape.
    const wide = stage.clientWidth || (stage.parentElement || {}).clientWidth || 0;
    if (wide < 2) return;

    // How much height there is left once everything else in the window has
    // had what it needs. Measured with the stage flattened rather than
    // guessed at: a title bar, a name, a handle, five buttons and a playlist
    // are not a number anybody should be writing down here.
    //
    // Without this the stage took a share of the *screen*, the window grew
    // past its own `max-height`, and the controls under it were clipped away
    // — present, unreachable, and with the video drawn over where they should
    // have been, because the screen is a fixed box and nothing clips it.
    const panel = stage.closest(".detail");
    stage.style.height = "0px";
    const rest = panel ? panel.getBoundingClientRect().height : 0;
    const room = window.innerHeight * WINDOW_SHARE - rest - 8;

    // Never taller than its own shape, never taller than the room left, and
    // never so short it is not worth showing.
    const high = Math.max(90, Math.min(wide / ratio, room));
    stage.style.height = Math.round(high) + "px";
  }

  /**
   * Show or hide the hole in one window, and shape it.
   *
   * The natural size is asked of the element rather than waited for: a video
   * reports nothing until it has read its own header, so this is called again
   * from `loadedmetadata` when the real shape arrives.
   */
  function fitStage(panel) {
    const stage = panel.querySelector(".media-stage");
    if (!stage) return;
    // Whatever the window is *about*, not only what is playing. With nothing
    // started there is no playing track, so this asked about `null`, decided
    // there was nothing to look at, and left the hole with no height at all —
    // which is why no picture appeared until something had been played, and
    // why resizing before that moved only the width.
    const track = trackOnDeck();
    const wanted = !!heard && String(heard.dbref) === panel.dataset.dbref && watchable(track);
    stage.hidden = !wanted;
    // A window with a picture in it wants more room than one with a handle and
    // five buttons. Said with a class so the stylesheet keeps both widths,
    // rather than a number worked out here that would drift from it.
    panel.classList.toggle("showing-video", wanted);
    // Whatever height a resize left on it is not the height of this picture.
    // Cleared so the window shrink-wraps what is in it, which is the whole of
    // "the window is the size of the media".
    panel.style.height = "";
    if (!wanted) return;
    // Sixteen by nine unless our own element has read a real shape, which it
    // only has for something it is playing itself.
    const ours = videoBox && videoBox.videoWidth > 0 && !youtubeId(track.src);
    sizeToStage(stage, ours ? videoBox.videoWidth : 16, ours ? videoBox.videoHeight : 9);
    dressStage(panel, track);
  }

  /**
   * Put a still behind the hole for something nobody has started yet.
   *
   * YouTube publishes a picture of every video at a plain address, so one
   * image is enough — and one image is a great deal less than their player,
   * which is a script, a frame and an ongoing conversation with their servers
   * for somebody who has done nothing but open a window. It is still a request
   * to Google, and it still tells them which video is being looked at; that is
   * the whole of what this costs and it is worth knowing.
   *
   * Vimeo has no such address — finding a thumbnail means asking their API —
   * so it is left alone rather than given a worse version of this.
   */
  function dressStage(panel, track) {
    const poster = panel.querySelector(".media-poster");
    if (!poster) return;
    const video = youtubeId(track.src);
    // Only while there is nothing over it. Once the picture is playing the
    // screen covers the stage, and a poster underneath is bytes fetched for
    // something nobody can see.
    const wanted = video && !screenHasSomething(track);
    if (!wanted) {
      poster.hidden = true;
      poster.removeAttribute("src");
      return;
    }
    const want = "https://img.youtube.com/vi/" + video + "/hqdefault.jpg";
    if (poster.getAttribute("src") !== want) poster.src = want;
    poster.hidden = false;
  }

  /**
   * Whether the screen has anything in it worth covering the stage with.
   *
   * An engine that has never been asked for anything is an empty black box.
   */
  function screenHasSomething(track) {
    if (!track) return false;
    if (youtubeId(track.src)) return !!tubePlayer;
    if (vimeoId(track.src)) return !!vimeoPlayer;
    return !!(videoBox && videoBox.src);
  }

  /** Every media window: shape its hole, then put the screen over it. */
  function fitScreens() {
    for (const panel of document.querySelectorAll(".detail-sound")) fitStage(panel);
    placeScreen();
  }

  /** Back to the invisible corner. Still rendered — see index.html. */
  function parkScreen() {
    if (!screenBox) return;
    screenBox.style.left = "0px";
    screenBox.style.top = "auto";
    screenBox.style.bottom = "0px";
    screenBox.style.width = "1px";
    screenBox.style.height = "1px";
    screenBox.style.opacity = "0";
    screenBox.style.zIndex = "-1";
  }

  /** Play something with a picture in our own element. */
  function followVideo(track, should) {
    const want = new URL(track.src, location.href).href;
    // A live stream is a playlist of pieces rather than a file, and how it is
    // handed to the element depends on the browser — so that path says whether
    // it is ready rather than assuming it.
    if (isHls(want)) {
      if (!followHls(want)) return;
    } else {
      stopHls();
      if (videoBox.src !== want) {
        videoBox.src = want;
        videoBox.currentTime = 0;
      }
    }
    if (Math.abs(videoBox.currentTime - should) > 0.5) {
      try {
        videoBox.currentTime = Math.max(0, should);
      } catch (e) {
        // Not seekable yet. The next tick of `keepInStep` will try again.
      }
    }
    if (videoBox.paused) {
      const started = videoBox.play();
      if (started && started.catch) {
        started.catch(function () {
          needsAClick = true;
          drawSound();
        });
      }
    }
  }

  /**
   * Start whatever is playing, now, while a click is being handled.
   *
   * A browser will not start a video except inside the gesture that asked for
   * it, and a report from the server arrives long after that gesture is over.
   * So the door is opened here and the room is told separately; whichever
   * arrives second finds the other has already happened, which is harmless —
   * `followSound` is written to be run over and over.
   */
  function startWhereWeStand() {
    const track = playingTrack();
    if (!track) return;
    if (youtubeId(track.src)) {
      if (tubePlayer && tubeReady && tubePlayer.playVideo) tubePlayer.playVideo();
      return;
    }
    if (vimeoId(track.src)) {
      if (vimeoPlayer && vimeoReady && vimeoPlayer.play) {
        vimeoPlayer.play().catch(function () {});
      }
      return;
    }
    const ours = ourPlayer();
    if (ours && ours.paused && ours.src) {
      const started = ours.play();
      if (started && started.catch) started.catch(function () {});
    }
  }

  /**
   * Put a frame on the screen for something that is not playing.
   *
   * Only for what this server is serving, and only as far as pointing the
   * element at it: `preload="metadata"` is what draws the first frame, and it
   * fetches a header rather than a film.
   *
   * Nothing is asked of YouTube or Vimeo here. Their thumbnails come from
   * their own player, and loading it would mean fetching their script for
   * somebody who has merely opened a window — which is exactly the bargain
   * those players are lazy for. One that has been playing already has its
   * player, and pausing leaves the frame where it is.
   */
  function showAStill(track) {
    if (!track || !videoBox) return;
    if (youtubeId(track.src) || vimeoId(track.src)) return;
    if (!watchable(track) || isHls(track.src)) return;
    const want = new URL(track.src, location.href).href;
    if (videoBox.src !== want) videoBox.src = want;
  }

  function stopVideo() {
    if (videoBox && !videoBox.paused) videoBox.pause();
  }



  /** Put their player where the room says the track should be. */
  function followTube(id, should) {
    if (!tubePlayer) {
      loadYouTube();
      return;
    }
    if (!tubeReady || !tubePlayer.getPlayerState) return;
    const showing = tubePlayer.getVideoData ? tubePlayer.getVideoData() : null;
    if (!showing || showing.video_id !== id) {
      tubeRefused = "";
      tubePlayer.loadVideoById({ videoId: id, startSeconds: Math.max(0, should) });
      // A new video brings its own captions with it.
      hushCaptions();
      watchTubeStart();
      return;
    }
    if (Math.abs(tubePlayer.getCurrentTime() - should) > 0.5) {
      tubePlayer.seekTo(Math.max(0, should), true);
    }
    tubePlayer.playVideo();
    watchTubeStart();
  }

  /**
   * Find out whether it really started, and say so if it did not.
   *
   * The audio element rejects a promise when a browser will not play to
   * somebody who has not asked; their player says nothing at all, it simply
   * sits there. So the only way to tell is to look a moment later — and the
   * distinction matters, because everybody in the room *except* the person who
   * pressed the button is in exactly that position, and silence with no
   * explanation reads as a jukebox that does not work.
   */
  function watchTubeStart() {
    if (tubeWatch) stop(tubeWatch);
    tubeWatch = after(1500, function () {
      tubeWatch = null;
      if (!heard || !heard.playing || !tubeNow()) return;
      if (!tubePlayer || !tubePlayer.getPlayerState) return;
      // 1 is playing and 3 is buffering. Anything else, this long after being
      // asked, is a browser declining.
      const state = tubePlayer.getPlayerState();
      if (state !== 1 && state !== 3) {
        needsAClick = true;
        drawSound();
      }
    });
  }

  /** What the room last said it was playing. */
  let heard = null;
  /** When that arrived, on the clock that does not step. */
  let heardAt = 0;
  /** Set once a browser has refused to play to somebody who has not asked. */
  let needsAClick = false;
  /** True while somebody is dragging the handle, so drawing leaves it alone. */
  let scrubbing = false;

  function hearSound(view) {
    const before = heard;
    heard = view;
    heardAt = performance.now();
    // Something started in this room. Whoever is standing here did not
    // necessarily ask for it, and a noise with no visible way to stop it is
    // worse than no noise — so the controls are put in front of them.
    if (view.began) offerTheControls(view, before);
    followSound();
    drawSound();
    // After drawing, so the hole is measured at the size it has just been
    // given rather than the one it had a moment ago.
    fitScreens();
  }

  /**
   * Which players somebody has closed the window on, and on which track.
   *
   * Closing it is an answer, and it is remembered until the track changes:
   * somebody who has seen what is playing and put the window away should not
   * have it opened again by the same thing. The next track is a new question.
   */
  const shushed = new Map();

  function offerTheControls(view, before) {
    const key = "object:sound:" + view.dbref;
    // Already looking at it. Raising a window somebody is using would take the
    // focus off whatever they were doing in it.
    if (windows.has(key)) return;
    // A different track from the one they dismissed, so ask again.
    if (shushed.get(view.dbref) === view.track) return;
    shushed.delete(view.dbref);
    const _ = before;
    // `open`, not `properties`: this wants the media window, and a player is a
    // player because of its `VIEW`, so a double-click reaches it without
    // running any script on the way.
    send({ type: "open", dbref: view.dbref });
  }

  /** Which entry is playing, if any. */
  function playingTrack() {
    if (!heard || heard.track === null || heard.track === undefined) return null;
    return (heard.tracks || [])[heard.track] || null;
  }

  /**
   * The track this window is about, whether or not anything has started.
   *
   * Whatever is playing, and failing that the first thing `play` would reach
   * for — so a window opened on a playlist nobody has touched yet has
   * something to show a picture of. An approval queue is left out: it is a
   * list of things to judge one at a time, not a playlist with a next.
   */
  function trackOnDeck() {
    const playing = playingTrack();
    if (playing) return playing;
    if (!heard || heard.review) return null;
    for (const one of heard.tracks || []) {
      if (!one.waiting) return one;
    }
    return null;
  }

  /** Where the track should be by now, in seconds. */
  function soundShouldBe() {
    if (!heard) return 0;
    if (!heard.playing) return heard.at || 0;
    return (heard.at || 0) + (performance.now() - heardAt) / 1000;
  }

  /** Whether what is playing is a YouTube link, and which video. */
  function tubeNow() {
    const track = playingTrack();
    return track ? youtubeId(track.src) : "";
  }

  /** How long the track is, once whoever is playing it has found out. */
  function soundLength() {
    const ours = ourPlayer();
    const length = tubeNow() && tubePlayer && tubeReady && tubePlayer.getDuration
      ? tubePlayer.getDuration()
      : ours && ours.duration;
    // A live stream has no length: it is going on now and will go on after.
    // Reported as none, which is what leaves the handle alone.
    return isFinite(length) && length > 0 ? length : 0;
  }

  /** Make whichever player is right agree with what the room says. */
  function followSound() {
    const track = playingTrack();
    if (!track || !heard.playing) {
      if (!jukebox.paused) jukebox.pause();
      stopVideo();
      stopVimeo();
      stopTube();
      // Stopped, not blanked. A picture that has been paused keeps its frame,
      // and one that has not been started yet is given enough of the file to
      // show its first — so a media window with something waiting in it looks
      // like what is waiting rather than like a black rectangle.
      showAStill(trackOnDeck());
      placeScreen();
      return;
    }
    // Something with a picture that a browser will play for us: our own
    // element, which plays the sound along with it. Before the YouTube check
    // because it is a different kind of source, not a different provider.
    if (!youtubeId(track.src) && !vimeoId(track.src) && watchable(track)) {
      if (!jukebox.paused) jukebox.pause();
      stopTube();
      stopVimeo();
      followVideo(track, soundShouldBe());
      placeScreen();
      return;
    }
    stopVideo();
    const onVimeo = vimeoId(track.src);
    if (onVimeo) {
      if (!jukebox.paused) jukebox.pause();
      stopTube();
      followVimeo(onVimeo, soundShouldBe());
      placeScreen();
      return;
    }
    stopVimeo();
    // One at a time, whichever it is. Two players both believing they are the
    // one playing is two songs at once.
    const video = youtubeId(track.src);
    if (video) {
      if (!jukebox.paused) jukebox.pause();
      followTube(video, soundShouldBe());
      placeScreen();
      return;
    }
    stopTube();
    // Nothing to look at, so nothing on screen.
    placeScreen();
    // Compared as the browser resolves it, or a relative `/sound/5` would never
    // equal the absolute address the element reports back.
    const want = new URL(track.src, location.href).href;
    if (jukebox.src !== want) {
      jukebox.src = want;
      seekTo(0);
    }
    const should = soundShouldBe();
    if (Math.abs(jukebox.currentTime - should) > 0.5) seekTo(should);
    if (jukebox.paused) {
      const started = jukebox.play();
      if (started && started.catch) {
        started.catch(function () {
          // Not a failure. A browser will not play sound at somebody who has
          // not touched the page yet, and one click is the whole cure.
          needsAClick = true;
          drawSound();
        });
      }
    }
  }

  /** Seek, and survive a browser that is not ready to be seeked yet. */
  function seekTo(seconds) {
    const playing = ourPlayer();
    if (!playing) return;
    try {
      playing.currentTime = Math.max(0, seconds);
    } catch (e) {
      // Nothing loaded far enough to seek into. The next report will try again.
    }
  }

  /**
   * Keep this listener with the rest of the room.
   *
   * A hard seek is audible, so it is kept for real divergence — a tab that was
   * in the background with its timers throttled, or a stall while something
   * buffered. Anything smaller is nudged by running one per cent fast or slow
   * until it has caught up, which nobody can hear.
   */
  function keepInStep() {
    if (!heard || !heard.playing) return;
    // Their player answers in promises, so where it is has to be kept as it is
    // reported rather than asked for when it is wanted. Corrected by seeking,
    // like YouTube and for the same reason.
    const track = playingTrack();
    if (track && vimeoId(track.src)) {
      if (!vimeoPlayer || !vimeoReady) return;
      if (Math.abs(vimeoAt - soundShouldBe()) > 1.5) {
        vimeoPlayer.setCurrentTime(Math.max(0, soundShouldBe())).catch(function () {});
      }
      return;
    }
    if (tubeNow()) {
      // Their player takes a rate, but not reliably and not quietly, so a
      // YouTube track is only ever corrected by seeking — and only when it has
      // drifted far enough that a seek is the lesser noise.
      if (!tubePlayer || !tubeReady || !tubePlayer.getCurrentTime) return;
      if (Math.abs(tubePlayer.getCurrentTime() - soundShouldBe()) > 1.5) {
        tubePlayer.seekTo(Math.max(0, soundShouldBe()), true);
      }
      return;
    }
    // Whichever of ours is carrying the track. A video plays its own sound, so
    // it is kept in step exactly as the audio element is — the correction is
    // about the clock, not about whether there is a picture.
    const playing = ourPlayer();
    if (!playing || playing.paused) return;
    const drift = playing.currentTime - soundShouldBe();
    if (Math.abs(drift) > 0.5) {
      seekTo(soundShouldBe());
      playing.playbackRate = 1;
      return;
    }
    playing.playbackRate = Math.abs(drift) > 0.1 ? (drift > 0 ? 0.99 : 1.01) : 1;
  }

  /**
   * Which of our two elements is carrying the track, if either.
   *
   * The audio element and the video element are the same thing as far as
   * everything above is concerned — a position, a rate, a length — and picking
   * between them here is what keeps the rest from having to ask twice.
   */
  function ourPlayer() {
    const track = playingTrack();
    if (!track || youtubeId(track.src) || vimeoId(track.src)) return null;
    return watchable(track) ? videoBox : jukebox;
  }

  every(4000, keepInStep);

  bind(jukebox, "ended", function () {
    if (!heard) return;
    // Said rather than decided. The server ignores a report about a track that
    // is no longer the one playing, so two people finishing together cannot
    // skip two.
    send({
      type: "sound",
      dbref: heard.dbref,
      action: "ended",
      track: heard.track,
    });
  });

  /** Once the length is known the bar can be drawn against something. */
  bind(jukebox, "loadedmetadata", drawSound);

  // Our own element only knows the shape of a picture once it has read enough
  // of the file, so the hole is measured again when it does.
  bind(videoBox, "loadedmetadata", function () {
    drawSound();
    fitScreens();
  });
  bind(videoBox, "ended", function () {
    if (!heard) return;
    send({ type: "sound", dbref: heard.dbref, action: "ended", track: heard.track });
  });

  function tellJukebox(action, extra) {
    if (!heard) return;
    const message = { type: "sound", dbref: heard.dbref, action: action };
    if (extra) {
      for (const key of Object.keys(extra)) message[key] = extra[key];
    }
    send(message);
  }

  // ---- The window onto it ----

  function soundPanel(dbref) {
    const wrap = document.createElement("div");
    wrap.className = "sound";
    wrap.dataset.dbref = dbref;

    // The hole the picture is shown through. Always built, never always shown:
    // a stage that appeared when a video started would shift everything under
    // it, so it is here from the start and given a height only when there is
    // something to look at.
    const stage = document.createElement("div");
    stage.className = "media-stage";
    stage.hidden = true;
    // What is behind the picture until there is a picture. An `img` rather
    // than a background, because it is the content of the stage rather than a
    // decoration of it — and because every background this page paints goes
    // through one of two places, which is a rule worth not bending for a
    // poster.
    const poster = document.createElement("img");
    poster.className = "media-poster";
    poster.alt = "";
    poster.hidden = true;
    stage.appendChild(poster);
    wrap.appendChild(stage);

    const now = document.createElement("p");
    now.className = "sound-now";
    wrap.appendChild(now);

    const slider = document.createElement("input");
    slider.type = "range";
    slider.className = "sound-bar";
    slider.min = "0";
    slider.max = "1000";
    slider.value = "0";
    slider.setAttribute("aria-label", "Position in the track");
    wrap.appendChild(slider);

    const times = document.createElement("p");
    times.className = "sound-times";
    wrap.appendChild(times);

    const controls = document.createElement("div");
    controls.className = "sound-controls";
    for (const [action, label, title] of [
      ["prev", "\u23ee", "Previous"],
      ["play", "\u25b6", "Play"],
      ["pause", "\u23f8", "Pause"],
      ["stop", "\u23f9", "Stop"],
      ["next", "\u23ed", "Next"],
    ]) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "sound-key";
      button.dataset.action = action;
      button.textContent = label;
      button.title = title;
      button.setAttribute("aria-label", title);
      button.addEventListener("click", function () {
        // The one gesture that also counts as being asked: a browser that
        // refused to play unprompted will play after this.
        needsAClick = false;
        // Started *here*, inside the click, and not only when the room reports
        // back. A browser will not start a video except while it is handling
        // something somebody did, and a round trip to the server is long past
        // that — so pressing play told the room, the room told everybody, and
        // the picture sat there. Telling the room is still what decides where
        // the track is; this only opens the door while it is being held.
        if (action === "play") startWhereWeStand();
        tellJukebox(action);
      });
      controls.appendChild(button);
    }
    wrap.appendChild(controls);

    const list = document.createElement("div");
    list.className = "sound-list";
    wrap.appendChild(list);

    // Dragged locally, sent on release. A message per pixel would be a message
    // per pixel for everybody else in the room as well.
    slider.addEventListener("input", function () {
      scrubbing = true;
      drawSound();
    });
    slider.addEventListener("change", function () {
      scrubbing = false;
      const length = soundLength();
      if (!length) return;
      tellJukebox("seek", { at: (Number(slider.value) / 1000) * length });
    });

    return wrap;
  }

  /** Redraw whichever sound windows are open. */
  function drawSound() {
    const panels = document.querySelectorAll(".sound");
    if (!panels.length) return;
    const track = playingTrack();
    const length = soundLength();
    const at = soundShouldBe();

    panels.forEach(function (wrap) {
      const mine = heard && String(heard.dbref) === wrap.dataset.dbref;
      const now = wrap.querySelector(".sound-now");
      const bar = wrap.querySelector(".sound-bar");
      const times = wrap.querySelector(".sound-times");
      const list = wrap.querySelector(".sound-list");

      if (mine && tubeRefused && tubeNow()) {
        now.textContent = tubeRefused;
      } else if (mine && heard.review) {
        const count = (heard.tracks || []).length;
        now.textContent = count
          ? count + (count === 1 ? " sound is" : " sounds are") + " waiting to be approved."
          : "Nothing is waiting to be approved.";
      } else if (needsAClick && mine && heard.playing) {
        now.textContent =
          "Press play to listen — your browser will not start sound on its own.";
      } else if (mine && track) {
        // The name is gone from here too. It was the same worthless word — the
        // tail of the address — and "Playing watch" said less than nothing.
        // The line itself stays, because everything above it is a message
        // somebody has to see: a video that refuses to be embedded, a queue's
        // count, and the one telling you to press play because the browser
        // will not start on its own.
        now.textContent = heard.playing ? "" : "Paused.";
      } else {
        now.textContent = "Nothing playing.";
      }

      if (!scrubbing) {
        bar.value = mine && length ? String(Math.round((at / length) * 1000)) : "0";
      }
      bar.disabled = !mine || !length;
      times.textContent = length
        ? clock((Number(bar.value) / 1000) * length) + " / " + clock(length)
        : "";

      drawTracks(list, mine ? heard : null);
    });
  }

  /**
   * Listen, allow, or destroy — the three things a queue is for.
   *
   * Delete is asked about first. Approving something by mistake can be undone
   * by rejecting it afterwards; rejecting destroys the bytes, and nothing gets
   * them back.
   */
  function judgeButtons(index, name) {
    const keys = document.createElement("span");
    keys.className = "sound-judge";

    const hear = document.createElement("button");
    hear.type = "button";
    hear.className = "sound-key sound-small";
    hear.textContent = "Listen";
    hear.addEventListener("click", function (event) {
      event.stopPropagation();
      needsAClick = false;
      tellJukebox("play", { track: index });
    });

    const allow = document.createElement("button");
    allow.type = "button";
    allow.className = "sound-key sound-small";
    allow.textContent = "Approve";
    allow.addEventListener("click", function (event) {
      event.stopPropagation();
      tellJukebox("approve", { track: index });
    });

    const drop = document.createElement("button");
    drop.type = "button";
    drop.className = "sound-key sound-small sound-danger";
    drop.textContent = "Delete";
    drop.addEventListener("click", function (event) {
      event.stopPropagation();
      if (!confirm('Delete "' + name + '"? The sound itself is destroyed.')) return;
      tellJukebox("reject", { track: index });
    });

    keys.append(hear, allow, drop);
    return keys;
  }

  /** Seconds as minutes and seconds, which is how anybody reads a song. */
  function clock(seconds) {
    const whole = Math.max(0, Math.floor(seconds));
    const minutes = Math.floor(whole / 60);
    const rest = whole % 60;
    return minutes + ":" + (rest < 10 ? "0" : "") + rest;
  }

  function drawTracks(list, view) {
    list.textContent = "";
    const tracks = (view && view.tracks) || [];
    if (!tracks.length) {
      const empty = document.createElement("p");
      empty.className = "sound-empty";
      empty.textContent =
        "Nothing in the playlist. Write web addresses into this object's text, " +
        "or drop a sound file onto it.";
      list.appendChild(empty);
      return;
    }
    tracks.forEach(function (track, index) {
      const row = document.createElement("div");
      row.className = "sound-track";
      if (index === view.track) row.classList.add("sound-playing");
      if (track.waiting) row.classList.add("sound-waiting");
      row.tabIndex = 0;
      row.setAttribute("role", "button");

      // No name on the row. The names came from the address — the last part
      // of the path — and for a YouTube link that part is the word "watch",
      // which told nobody anything. Taken out rather than mended, which was
      // asked for knowing what it costs: one row now looks much like another
      // until it is playing, and the one playing is marked.
      //
      // The approval queue keeps its names below, because a moderator being
      // asked to allow or destroy a file has to be told which file.
      if (track.waiting) {
        const note = document.createElement("span");
        note.className = "sound-note";
        note.textContent = "waiting for approval";
        row.appendChild(note);
      }

      const start = function () {
        // In the queue everything is waiting — that is what a queue is — and
        // hearing it is the entire job. Anywhere else, a track nobody has
        // approved is not music yet.
        if (track.waiting && !view.review) return;
        needsAClick = false;
        tellJukebox("play", { track: index });
      };
      row.addEventListener("dblclick", start);
      row.addEventListener("keydown", function (event) {
        if (event.key === "Enter") start();
      });

      if (view.review) {
        row.classList.remove("sound-waiting");
        // Named here and only here: deciding whether a file may stay on this
        // server without being told which file is not a decision anybody can
        // make.
        const named = document.createElement("span");
        named.className = "sound-name";
        named.textContent = track.name;
        row.insertBefore(named, row.firstChild);
        row.appendChild(judgeButtons(index, track.name));
      }
      list.appendChild(row);
    });
  }

  // The bar has to move while a track plays, and nothing else would move it:
  // the server says where things are when they *change*, not four times a
  // second for ever.
  every(250, function () {
    if (heard && heard.playing) drawSound();
  });

  /**
   * One attribute, in a window of its own.
   *
   * The same editor for every kind — a line, a paragraph, a number, a choice —
   * because what differs between them is the shape of the box, and the registry
   * already says which shape that is. `editorFor` builds it, so a value edited
   * here and a value edited in the settings table are edited by the same code
   * and validated by the same rules.
   *
   * Save and Cancel rather than saving as you type. A window somebody opened on
   * purpose is a window they mean to finish, and a paragraph half rewritten is
   * not a paragraph anybody wanted saved.
   */
  function valueEditor(view, close) {
    const wrap = document.createElement("div");
    wrap.className = "value-editor";
    const attribute = view.attribute || {};

    const about = document.createElement("p");
    about.className = "value-about";
    about.textContent = attribute.about || "An attribute this world does not describe.";
    wrap.appendChild(about);

    // Built by the same function the settings table uses, then taken off its
    // own leash: this window saves when it is told to, not on every change.
    const field = editorFor(view.dbref, attribute, { quiet: true });
    field.classList.add("value-field");
    if (field.tagName === "TEXTAREA") field.rows = 12;
    if (!attribute.editable) field.disabled = true;
    wrap.appendChild(field);

    const keys = document.createElement("div");
    keys.className = "value-keys";

    if (attribute.editable) {
      const save = document.createElement("button");
      save.type = "button";
      save.className = "value-key value-go";
      save.textContent = "Save";
      save.addEventListener("click", function () {
        field.save();
        close();
      });
      const drop = document.createElement("button");
      drop.type = "button";
      drop.className = "value-key";
      drop.textContent = "Cancel";
      drop.addEventListener("click", close);
      keys.append(drop, save);
    } else {
      const note = document.createElement("span");
      note.className = "value-about";
      note.textContent = "You cannot change this.";
      keys.appendChild(note);
    }
    wrap.appendChild(keys);

    after(0, function () {
      field.focus();
    });
    return wrap;
  }

  function openPanel(view) {
    const chosen = new Set();

    const made = makeWindow({
      key: "panel:" + view.id,
      title: view.title,
      className: "panel-window",
      // Closing by the corner cross is backing out, exactly like Cancel.
      onClose: function () {
        send({ type: "panel_action", id: view.id, button: "cancel", selection: [] });
      },
    });

    opening.set(made.key, view);

    const items = document.createElement("div");
    items.className =
      view.layout === "thumbnails" ? "panel-thumbnails" : "panel-list";
    // A fixed number to a row, when the script asked for one. A gallery wants
    // as many as fit; a board is eight columns however wide the window is, or
    // it is not a board.
    if (view.columns) {
      items.classList.add("panel-grid");
      items.style.gridTemplateColumns = "repeat(" + view.columns + ", 1fr)";
    }

    for (const entry of view.items || []) {
      const cell = document.createElement("div");
      cell.className = "panel-item";
      cell.dataset.key = entry.key;
      cell.tabIndex = 0;

      if (entry.image) {
        const art = document.createElement("span");
        art.className = "panel-art";
        paint(art, entry.image, entry);
        cell.appendChild(art);
      }
      if (entry.mark) cell.classList.add("marked");
      const label = document.createElement("span");
      label.className = "panel-label";
      label.textContent = entry.label;
      cell.appendChild(label);
      if (entry.sub) {
        const sub = document.createElement("span");
        sub.className = "panel-sub";
        sub.textContent = entry.sub;
        cell.appendChild(sub);
      }

      if (view.select === "none") {
        // Nothing to choose, so a click has only one thing it could mean.
        // Opening leaves the panel where it is, which is what makes a panel
        // usable as a board: you press a square and the square is still there.
        //
        // A single click rather than a double, because on a thing you are
        // meant to press, a double-click is a click that did not work the
        // first time. Before this, such a panel ate clicks entirely and the
        // only way to act on it was the row of buttons underneath — which on a
        // board is a row of buttons that has to line up with the columns, and
        // did not.
        cell.addEventListener("click", function () {
          send({ type: "panel_open", id: view.id, item: entry.key });
        });
      } else {
        cell.addEventListener("click", function () {
          if (view.select === "one") {
            chosen.clear();
            for (const other of items.children) {
              other.classList.remove("chosen");
            }
          }
          if (chosen.has(entry.key)) {
            chosen.delete(entry.key);
            cell.classList.remove("chosen");
          } else {
            chosen.add(entry.key);
            cell.classList.add("chosen");
          }
        });
        // Opening one leaves the panel where it is, so looking at a picture
        // does not throw away the list you were working through.
        cell.addEventListener("dblclick", function () {
          send({ type: "panel_open", id: view.id, item: entry.key });
        });
      }

      items.appendChild(cell);
    }
    made.body.appendChild(items);

    const buttons = document.createElement("div");
    buttons.className = "panel-buttons";
    for (const entry of view.buttons || []) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "panel-button";
      if (entry.danger) button.classList.add("panel-danger");
      if (entry.cancel) button.classList.add("panel-cancel");
      button.textContent = entry.label;
      button.addEventListener("click", function () {
        send({
          type: "panel_action",
          id: view.id,
          button: entry.key,
          selection: Array.from(chosen),
        });
        // The server closes it at its end; closing here without telling it
        // again is what keeps the corner cross from sending a second cancel.
        windows.delete(made.key);
        made.panel.remove();
      });
      buttons.appendChild(button);
    }
    made.body.appendChild(buttons);
  }

  function describe(view) {
    const wrap = document.createElement("div");

    // A picture first, and the words beside it. For anything you recognise by
    // sight — a person, a portrait, a room — the name and the stats are not
    // what identifies it, and putting them first buried the thing that does.
    //
    // Beside on a wide window and underneath on a narrow one, which is one
    // flex container with wrapping: no breakpoint to keep in step with the
    // window sizes people actually drag to.
    const art = view.picture || view.icon;
    const header = document.createElement("div");
    header.className = art ? "detail-header has-art" : "detail-header";
    if (art) {
      // A picture, and nothing else — it used to be a button with a second
      // button under it saying what pressing it did, which was two controls for
      // one job.
      //
      // It answers the same right-click every attribute does, and it has to:
      // PICTURE, ICON, ZOOM and the two focus numbers are all set by dragging
      // rather than typing, so the settings table below deliberately does not
      // list them. Without this there would be no row to right-click and no way
      // to reach the picture editor at all.
      const shown = document.createElement("div");
      shown.className = "detail-portrait";
      shown.setAttribute("role", "img");
      shown.setAttribute("aria-label", view.name);
      shown.dataset.attribute = "PICTURE";
      shown.dataset.dbref = view.dbref;
      if (view.mine) {
        shown.dataset.editable = "1";
        shown.tabIndex = 0;
        shown.title = "Right-click to adjust the zoom and centring";
      }
      paint(shown, art, view);

      const column = document.createElement("div");
      column.className = "detail-portrait-column";
      column.appendChild(shown);
      header.appendChild(column);
    }
    const words = document.createElement("div");
    words.className = "detail-words";
    header.appendChild(words);
    wrap.appendChild(header);

    // The name, where the name belongs: at the top, next to the picture, as
    // the first thing about a thing. Only when it is yours to change — the
    // title bar already says what this is, and a second copy of it that
    // cannot be edited would be a label pretending to be a field.
    if (view.mine) words.appendChild(nameField(view));

    const heading = document.createElement("p");
    heading.className = "detail-what";
    heading.textContent =
      view.what + (view.owner ? ", belonging to " + view.owner : "");
    if (view.what === "player") {
      heading.textContent +=
        " — " + (view.connected ? "here, idle " + view.idle : "asleep");
    }
    words.appendChild(heading);

    if (view.desc) {
      const desc = document.createElement("p");
      desc.className = "detail-desc";
      desc.textContent = view.desc;
      words.appendChild(desc);
    }

    // What this person is allowed to do, named rather than described. Sent
    // only to the person themselves and to anybody who may look at profiles at
    // all, so an empty list here means "not your business" as often as it means
    // "none" — which is why nothing is drawn rather than an empty heading.
    if (view.profiles && view.profiles.length) {
      wrap.appendChild(heading2("Profiles"));
      const held = document.createElement("ul");
      held.className = "detail-list detail-profiles-list";
      for (const name of view.profiles) {
        const row = document.createElement("li");
        row.textContent = name;
        row.tabIndex = 0;
        row.setAttribute("role", "button");
        row.title = "Open the profile editor on " + name;
        const open = function () {
          askProfiles(name);
        };
        row.addEventListener("dblclick", open);
        row.addEventListener("keydown", function (event) {
          if (event.key === "Enter") open();
        });
        held.appendChild(row);
      }
      wrap.appendChild(held);
    }

    if (view.contents && view.contents.length) {
      wrap.appendChild(heading2("Holding"));
      const list = document.createElement("ul");
      list.className = "detail-list";
      for (const entry of view.contents) {
        const item = document.createElement("li");
        item.textContent = entry.name;
        item.dataset.dbref = entry.dbref;
        // Openable in turn, so a box's contents can be looked into.
        item.addEventListener("dblclick", function () {
          send({ type: "open", dbref: entry.dbref });
        });
        list.appendChild(item);
      }
      wrap.appendChild(list);
    }

    if (view.may_change_password) {
      wrap.appendChild(heading2("Password"));
      wrap.appendChild(passwordForm());
    }

    if (view.attributes && view.attributes.length) {
      wrap.appendChild(heading2(view.mine ? "Settings" : "Details"));
      const table = document.createElement("dl");
      table.className = "detail-attrs";
      for (const attribute of view.attributes) {
        const name = document.createElement("dt");
        name.textContent = attribute.name;
        if (attribute.about) name.title = attribute.about;

        const value = document.createElement("dd");
        // What a right-click needs to know, on the row rather than in a
        // closure: which attribute, on what, and whether this person may
        // change it — which the server has already decided.
        value.dataset.attribute = attribute.name;
        value.dataset.dbref = view.dbref;
        if (attribute.editable) {
          value.dataset.editable = "1";
          value.appendChild(editorFor(view.dbref, attribute));
          // No button. A script wants colour and line numbers, a picture wants
          // a zoom and a crosshair, and a paragraph wants more than two lines —
          // and all three used to be a button of their own beside the box.
          // Right-click the field instead: one gesture, every attribute, and
          // the window is chosen from what the attribute *is*.
        } else {
          value.textContent = attribute.value || "—";
          value.classList.add("detail-fixed");
        }
        table.append(name, value);
      }
      wrap.appendChild(table);
    }

    return wrap;
  }

  /**
   * The name of a thing, and a way to change it.
   *
   * Sends `@name`, which is what a person would type — the same path, the same
   * permission check, the same refusals. Two things it has to get right that
   * are not obvious:
   *
   * The **aliases go with it.** `@name` takes a name and its aliases together
   * and omitting the aliases clears them, which is the only way to clear them
   * and must stay so. Sending the name alone would take a lamp that answered
   * to `lantern` and leave it answering to nothing, silently, as a side effect
   * of correcting a typo.
   *
   * And a name **may contain a semicolon**, which `@name` reads as the start
   * of the aliases. There is no way to escape one, so a name with a semicolon
   * in it cannot be sent through this command — refused here, where the reason
   * can be given, rather than sent and quietly cut in half.
   */
  function nameField(view) {
    const row = document.createElement("div");
    row.className = "detail-name";

    const label = document.createElement("label");
    label.className = "detail-name-label";
    label.textContent = "Name";

    const field = document.createElement("input");
    field.type = "text";
    field.className = "detail-edit";
    field.value = view.name;
    field.title = "What this is called";
    label.appendChild(field);
    row.appendChild(label);

    let last = view.name;
    const save = function () {
      const wanted = field.value.trim();
      if (wanted === last) return;
      if (!wanted) {
        write("Everything needs a name.", "error");
        field.value = last;
        return;
      }
      if (wanted.indexOf(";") !== -1) {
        write("A name cannot contain a semicolon.", "error");
        field.value = last;
        return;
      }
      last = wanted;
      const spec = (view.aliases || []).length
        ? wanted + ";" + view.aliases.join(";")
        : wanted;
      send({ type: "cmd", quiet: true, line: "@name #" + view.dbref + "=" + spec });
      // Asked for again, so the window shows the name the world actually took
      // — which is not always the one that was typed at it. A player name
      // already in use is refused, and the field must not go on showing it.
      after(120, function () {
        send({ type: "open", dbref: view.dbref });
      });
    };

    field.addEventListener("change", save);
    field.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        save();
      }
    });
    return row;
  }

  /**
   * Changing your own password, from your own window.
   *
   * Sends the command a person would type, like every other change the page
   * asks for. Two things are deliberately different from the attribute editor
   * beside it: nothing is kept in a closure between edits, and the fields are
   * emptied the moment they are sent, because what is in them is not an
   * attribute value and should not sit around being one.
   */
  function passwordForm() {
    const sheet = document.createElement("form");
    sheet.className = "detail-password";

    const fields = {};
    for (const [key, label, hint] of [
      ["old", "Current", "current-password"],
      ["fresh", "New", "new-password"],
      ["again", "New again", "new-password"],
    ]) {
      const row = document.createElement("label");
      row.textContent = label;
      const field = document.createElement("input");
      field.type = "password";
      field.autocomplete = hint;
      field.className = "detail-edit";
      row.appendChild(field);
      sheet.appendChild(row);
      fields[key] = field;
    }

    const button = document.createElement("button");
    button.type = "submit";
    button.className = "detail-button";
    button.textContent = "Change password";
    sheet.appendChild(button);

    sheet.addEventListener("submit", function (event) {
      event.preventDefault();
      const old = fields.old.value;
      const fresh = fields.fresh.value;

      // `@password old=new` is split on the first = and both halves are
      // trimmed, so a password holding either would be silently changed into a
      // different one — which is a lockout, not a cosmetic problem. Refused
      // here, with the reason, rather than discovered at the next login.
      if (fresh !== fields.again.value) {
        write("Those two are not the same password.", "error");
        return;
      }
      if (fresh.length < passwordMin) {
        write("A password must be at least " + passwordMin + " characters.", "error");
        return;
      }
      if (old.indexOf("=") !== -1 || fresh.indexOf("=") !== -1) {
        write("A password cannot contain an = sign.", "error");
        return;
      }
      if (fresh !== fresh.trim() || old !== old.trim()) {
        write("A password cannot begin or end with a space.", "error");
        return;
      }

      send({ type: "cmd", line: "@password " + old + "=" + fresh });
      // Emptied at once. The world window will say whether it worked.
      fields.old.value = "";
      fields.fresh.value = "";
      fields.again.value = "";
    });

    return sheet;
  }

  /** The right control for one attribute, from what the registry said it is. */
  function editorFor(dbref, attribute, how) {
    let field;
    switch (attribute.editor) {
      case "text":
        field = document.createElement("textarea");
        field.rows = Math.min(6, Math.max(2, (attribute.value.match(/\n/g) || []).length + 2));
        break;
      case "number":
        field = document.createElement("input");
        field.type = "number";
        if (attribute.least !== null) field.min = attribute.least;
        if (attribute.most !== null) field.max = attribute.most;
        break;
      case "yesno":
      case "choice":
        field = document.createElement("select");
        for (const choice of attribute.choices) {
          const option = document.createElement("option");
          option.value = choice;
          option.textContent = choice;
          field.appendChild(option);
        }
        break;
      default:
        field = document.createElement("input");
        field.type = "text";
    }

    field.className = "detail-edit";
    field.value = attribute.value;
    if (attribute.about) field.title = attribute.about;

    // Saved by sending the very command a person would type. One path for
    // validation and permission, whichever way a change was asked for.
    let last = attribute.value;
    const save = function () {
      if (field.value === last) return;
      last = field.value;
      send({
        type: "cmd",
        quiet: true,
        line: "@set #" + dbref + "/" + attribute.name + "=" + field.value,
      });
      // Asked for again, so the window shows what the world actually accepted
      // rather than what was typed at it.
      after(120, function () {
        send({ type: "open", dbref: dbref });
      });
    };

    // A field in the settings table saves as soon as you leave it, which is
    // right for a row in a list. A field that is a whole window does not: it
    // has a Save button, and it hands the same function over for that button
    // to call, so both save the same way and one of them cannot drift.
    field.save = save;
    if (how && how.quiet) return field;

    field.addEventListener("change", save);
    field.addEventListener("keydown", function (event) {
      // Enter saves a single-line field; a textarea keeps it for new lines.
      if (event.key === "Enter" && field.tagName !== "TEXTAREA") {
        event.preventDefault();
        save();
      }
    });
    return field;
  }

  function heading2(text) {
    const h = document.createElement("h2");
    h.textContent = text;
    return h;
  }

  /** Let a panel be dragged by its bar. */
  /**
   * Make a window draggable by its own surfaces.
   *
   * Not only the title bar: click and hold anywhere on the window that is not
   * a control or a piece of text and it moves, which is what a hand expects
   * when it grabs a window. The distinction is the element under the pointer —
   * the panel, its bar, or the padding of its body will drag it, while a
   * paragraph, a list item or a button will not, so text stays selectable and
   * everything that can be clicked still can be.
   */
  const DRAG_SURFACES = ".detail, .detail-bar, .detail-title, .detail-controls, .detail-body";

  /**
   * @param handle    what is listened to
   * @param panel     what moves
   * @param surfaces  a selector the pointer's target must match, or null for
   *                  "anything that is not a control"
   * @param onMoved   told where it ended up, for panels whose position is
   *                  remembered on the character
   */
  function dragBy(handle, panel, surfaces, onMoved, onGrab, refuse) {
    let from = null;
    handle.addEventListener("pointerdown", function (event) {
      if (event.target.closest("button, input, select, textarea, a, label")) return;
      if (surfaces && !event.target.matches(surfaces)) return;
      // Asked before anything is grabbed rather than after something has been
      // moved: this function moves the panel itself, so a refusal that came
      // back from `onMoved` would arrive after the window had already gone.
      if (refuse && refuse()) return;
      if (onGrab) onGrab();
      // The resize handle lives in the bottom-right corner and is drawn by the
      // browser rather than by us, so it has to be kept out of the way here.
      const box = panel.getBoundingClientRect();
      if (
        event.clientX > box.right - 18 &&
        event.clientY > box.bottom - 18
      ) {
        return;
      }
      event.preventDefault();
      from = { x: event.clientX - box.left, y: event.clientY - box.top };
      handle.setPointerCapture(event.pointerId);
    });
    handle.addEventListener("pointermove", function (event) {
      if (!from) return;
      // Kept on screen, and all of it. This used to leave eighty pixels
      // showing, which is enough to find a window by and not enough to read
      // one — and the part hanging past the edge is the part that makes a page
      // grow scrollbars to reach it.
      const box = panel.getBoundingClientRect();
      const at = onScreenAt(
        { x: event.clientX - from.x, y: event.clientY - from.y },
        box.width,
        box.height
      );
      const x = at.x;
      const y = at.y;
      panel.classList.add("floating");
      panel.style.left = x + "px";
      panel.style.top = y + "px";
      if (onMoved) onMoved({ x: x, y: y });
    });
    const stop = function (event) {
      if (!from) return;
      from = null;
      if (event.pointerId !== undefined && handle.hasPointerCapture(event.pointerId)) {
        handle.releasePointerCapture(event.pointerId);
      }
      if (onMoved) saveGeometry();
    };
    handle.addEventListener("pointerup", stop);
    handle.addEventListener("pointercancel", stop);
  }

  // ---- Input ----

  bind(form, "submit", function (event) {
    event.preventDefault();
    const typed = input.value;
    if (!typed.trim()) return;

    // Sent a line at a time. The box holds two of them now, so somebody can
    // paste four commands into it or write one with Shift+Enter — and the
    // world takes a line at a time, exactly as a terminal hands it one.
    const lines = typed.split("\n").filter(function (line) {
      return line.trim() !== "";
    });
    for (const line of lines) {
      if (!send({ type: "cmd", line: line })) {
        write("Not connected.", "error");
        return;
      }
    }

    history.push(typed);
    historyAt = history.length;
    input.value = "";
    growInput();
  });

  bind(input, "keydown", function (event) {
    // Enter sends and Shift+Enter makes a line, which is what every chat
    // window does and the opposite of what a textarea does left alone.
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      form.requestSubmit ? form.requestSubmit() : form.dispatchEvent(new Event("submit"));
      return;
    }
    // The arrows belong to the text first and to the history second. In a box
    // that holds two lines, Up means "the line above" whenever there is one —
    // so history is only reached from the top of what has been typed, which is
    // where somebody pressing Up for an old command already is.
    if (event.key === "ArrowUp" && historyAt > 0 && atEdge(input, "start")) {
      event.preventDefault();
      historyAt -= 1;
      input.value = history[historyAt];
      growInput();
    } else if (event.key === "ArrowDown" && atEdge(input, "end")) {
      event.preventDefault();
      historyAt = Math.min(historyAt + 1, history.length);
      input.value = historyAt === history.length ? "" : history[historyAt];
      growInput();
    }
  });

  /** Whether the caret is at one end of the box, with nothing selected. */
  function atEdge(field, which) {
    if (field.selectionStart !== field.selectionEnd) return false;
    const at = field.selectionStart;
    if (which === "start") return at === 0;
    return at === field.value.length;
  }

  /**
   * Let the box grow past its two lines, up to a point.
   *
   * Two lines is what it is for; four is where it stops, because the input
   * growing without limit would eat the log above it — and the log is the
   * thing somebody is reading while they type.
   */
  const MOST_INPUT_LINES = 4;
  function growInput() {
    const lines = Math.min(
      MOST_INPUT_LINES,
      Math.max(2, input.value.split("\n").length)
    );
    if (Number(input.rows) !== lines) {
      input.rows = lines;
      measureInput();
    }
  }

  bind(input, "input", growInput);

  // Clicking the desktop puts the cursor back in the command line, so typing
  // works without hunting for the box.
  //
  // Two things it must not do. It must not take the cursor out of anything
  // that takes text — the list here was "button, input, a", and a `textarea`
  // was not on it, so clicking into a script editor put the cursor straight
  // back in the command line and made the editor impossible to type in. And it
  // must not reach inside a window at all: a click on a window is never
  // somebody asking for the command line, whatever it landed on.
  bind(document, "click", function (event) {
    const at = event.target;
    if (at.closest("button, input, textarea, select, a, [contenteditable]")) return;
    if (at.closest(".detail, #textwindow-bar")) return;
    if (window.getSelection().toString()) return;
    input.focus();
  });

  // ---- Leaving, and being handed what was left ----

  /** Every field in a window, in the order the same message would build them. */
  function fieldsIn(panel) {
    return panel.querySelectorAll("textarea, input");
  }

  /**
   * What has been typed into a window and not sent anywhere yet.
   *
   * By position rather than by name, because the same message builds the same
   * window in the same order — and half of these fields have no name to go by.
   */
  function typedIn(panel) {
    const typed = [];
    fieldsIn(panel).forEach(function (field, at) {
      // A file input cannot be given a value back, and should not be: a page
      // that could put a filename into one would be a page that could read any
      // file it liked. A password is left out because "it cleared, type it
      // again" is what anybody expects of one, and carrying it buys nothing.
      if (field.type === "file" || field.type === "password") return;
      const held = field.type === "checkbox" || field.type === "radio"
        ? field.checked
        : field.value;
      typed.push([at, held]);
    });
    return typed;
  }

  /** Put back what somebody had typed, into the window that has just reopened. */
  function typeInto(panel, typed) {
    if (!typed || !typed.length) return;
    const fields = fieldsIn(panel);
    typed.forEach(function (one) {
      const field = fields[one[0]];
      if (!field) return;
      if (field.type === "checkbox" || field.type === "radio") {
        field.checked = one[1];
      } else {
        field.value = one[1];
      }
      // Setting a value fires nothing, and a script editor colours what it is
      // told has changed — so a restored script would show its text over an
      // empty colour layer until the next keystroke.
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  /**
   * Take this desktop off the page and say what it was looking at.
   *
   * Everything undone here is something that would otherwise outlive the
   * closure it belongs to: listeners on the page's own elements, timers, and
   * the windows that were appended to the body. What is *not* undone is the
   * scrollback — the same element goes on holding it, so a swap keeps every
   * line that has been said, which is more than a reload manages.
   */
  function detach() {
    bindings.forEach(function (one) {
      one[0].removeEventListener(one[1], one[2], one[3]);
    });
    bindings.length = 0;
    timers.forEach(function (id) {
      clearTimeout(id);
      clearInterval(id);
    });
    timers.length = 0;

    // Gathered before anything is taken down, because taking it down is what
    // makes it unreadable. In the order they were opened, which is the order
    // `windows` holds them in and the order they go back up in.
    const open = [];
    windows.forEach(function (panel, key) {
      const message = opening.get(key);
      if (!message) return;
      const body = panel.querySelector(".detail-body");
      open.push({
        message: message,
        typed: typedIn(panel),
        scrolled: body ? body.scrollTop : 0,
        front: panel.classList.contains("window-active"),
      });
    });

    // Windows live on the body rather than inside anything this desktop owns,
    // so they have to be taken down by name. Removed rather than closed: a
    // panel a script is waiting on answers "cancel" when it is closed, and a
    // desktop being replaced has not cancelled anything.
    windows.forEach(function (panel) {
      panel.remove();
    });
    windows.clear();
    opening.clear();
    // A new desktop did not open these, so it does not get to close them by
    // double-click until it has opened one itself.
    openedByClick.clear();
    // The window the picture was sitting on is about to be removed. The track
    // goes on playing — that is the whole reason the screen lives outside the
    // desktop — but it is put away rather than left hanging over nothing, and
    // the desktop that comes next puts it back when the room tells it what is
    // playing.
    parkScreen();
    // A new desktop has not been told anything yet, so it has nothing to
    // remember about which media windows somebody had put away.
    shushed.clear();
    // Which pane each person's window was showing, and what its audit was
    // filtered to. Both are rebuilt from the windows that come back up, and a
    // map that outlived every window it described would only ever grow.
    personPane.clear();
    personAsk.clear();
    closeMenu();
    if (snapHint) snapHint.remove();

    // Emptied rather than left: the desktop replacing this one redraws them
    // from what it is handed, and a half-drawn room in the gap between the two
    // would be the only thing anybody actually saw go wrong.
    icons.textContent = "";
    mapPanel.textContent = "";
    shortcutBar.textContent = "";

    return { last: last, open: open };
  }

  /** Draw what a desktop before this one was looking at. */
  function restore(state) {
    if (!state) return;
    if (state.last) {
      CARRIED.forEach(function (kind) {
        if (state.last[kind]) receive(state.last[kind]);
      });
    }
    if (!state.open) return;
    // Each message goes back through `receive`, so a window reopens by exactly
    // the path that opened it the first time and there is no second way to
    // build one that could drift from the first.
    let front = null;
    state.open.forEach(function (one) {
      receive(one.message);
      const panel = windows.get(lastOpened);
      if (!panel) return;
      typeInto(panel, one.typed);
      const body = panel.querySelector(".detail-body");
      if (body && one.scrolled) body.scrollTop = one.scrolled;
      if (one.front) front = panel;
    });
    // Whatever was on top goes back on top, after everything else is up.
    if (front) raise(front);
  }

  restore(saved);

  return {
    receive: receive,
    opened: opened,
    closed: closed,
    note: sayLine,
    offerReload: offerReload,
    detach: detach,
  };
}

// ---- What the shell talks to ----
//
// A module, not an object, because that is what `import` hands back — and the
// import is the whole point: a new desktop can be fetched into a page that is
// already running, which a reload cannot do without taking the socket with it.
//
// One desktop at a time. `attach` builds it, `detach` takes it away and hands
// back what it was looking at, and the shell gives that to the next one.

let live = null;

export function attach(ctx, saved) {
  live = makeApp(ctx, saved);
}

export function detach() {
  if (!live) return null;
  const saved = live.detach();
  live = null;
  return saved;
}

export function receive(message) {
  if (live) live.receive(message);
}

export function opened() {
  if (live) live.opened();
}

export function closed() {
  if (live) live.closed();
}

export function note(text) {
  if (live) live.note(text);
}

export function offerReload() {
  if (live) live.offerReload();
}

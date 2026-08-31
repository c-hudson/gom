// The GOM desktop.
//
// Everything typed here goes to the same dispatcher a telnet client uses, so
// the world behaves identically whichever way you reach it. What the browser
// gets extra is structured state: the room, the map, the contents of a window.
// Those arrive as their own message types and are filled in by later steps.

(function () {
  "use strict";

  const output = document.getElementById("output");
  const form = document.getElementById("inputbar");
  const input = document.getElementById("input");
  const desktop = document.getElementById("desktop");
  const textwindow = document.getElementById("textwindow");
  const minimize = document.getElementById("textwindow-minimize");
  const grip = document.getElementById("textwindow-grip");
  const bar = document.getElementById("textwindow-bar");
  const icons = document.getElementById("icons");
  const title = document.getElementById("textwindow-title");
  const mapPanel = document.getElementById("map");
  const shortcutBar = document.getElementById("shortcuts");
  const themeChoice = document.getElementById("theme-choice");

  let socket = null;
  let me = null;
  /** Backoff between reconnection attempts, in milliseconds. */
  let retryIn = 500;
  const RETRY_CEILING = 15000;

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

  const geometry = { height: null, width: null, minimized: false, theme: null };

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
    if (typeof saved.theme === "string") geometry.theme = saved.theme;
    geometry.minimized = !!saved.minimized;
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
    if (rememberSoon) clearTimeout(rememberSoon);
    rememberSoon = setTimeout(function () {
      rememberSoon = null;
      send({ type: "prefs", ui: geometry });
    }, 400);
  }

  /** Apply a layout the server remembered for this character. */
  /**
   * Fill the theme control from what the server said it has.
   *
   * Rebuilt rather than patched, because the list arrives once and the choice
   * can change at any time — including from a terminal, by somebody typing
   * `@theme` on the other side of the world.
   */
  function drawThemeChoices() {
    if (!themeChoice) return;
    themeChoice.replaceChildren();
    for (const name of themes) {
      const option = document.createElement("option");
      option.value = name;
      option.textContent = name;
      option.selected = name === (geometry.theme || themes[0]);
      themeChoice.appendChild(option);
    }
    themeChoice.hidden = themes.length === 0;
  }

  if (themeChoice) {
    // Through the command table, like every other change the page can ask for.
    // One path for the change, whether it was chosen here or typed.
    themeChoice.addEventListener("change", function () {
      send({ type: "cmd", line: "@theme " + themeChoice.value });
    });
  }

  function applyTheme(name) {
    if (typeof name !== "string" || themes.indexOf(name) === -1) return;
    geometry.theme = name;
    applyGeometry();
    try {
      localStorage.setItem(STORE, JSON.stringify(geometry));
    } catch (e) {
      // Nothing to do.
    }
    drawThemeChoices();
  }

  function applySavedPrefs(ui) {
    if (!ui || typeof ui !== "object") return;
    if (typeof ui.height === "number") geometry.height = ui.height;
    if (typeof ui.width === "number") geometry.width = ui.width;
    if (typeof ui.minimized === "boolean") geometry.minimized = ui.minimized;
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
    }
    if (geometry.width !== null) {
      style.setProperty("--text-width", geometry.width + "px");
    }
    textwindow.classList.toggle("minimized", geometry.minimized);
    desktop.classList.toggle("text-minimized", geometry.minimized);
    minimize.textContent = geometry.minimized ? "+" : "–";
    minimize.title = geometry.minimized ? "Restore" : "Minimize";
    minimize.setAttribute(
      "aria-label",
      (geometry.minimized ? "Restore" : "Minimize") + " the world window"
    );
  }

  function setMinimized(value) {
    geometry.minimized = value;
    applyGeometry();
    saveGeometry();
    if (!value) output.scrollTop = output.scrollHeight;
  }

  minimize.addEventListener("click", function () {
    setMinimized(!geometry.minimized);
  });

  // Double-clicking the title bar is the other way everyone expects to do it.
  bar.addEventListener("dblclick", function (event) {
    if (event.target.closest("button")) return;
    setMinimized(!geometry.minimized);
  });

  // ---- Resizing ----
  //
  // The window's bottom and right edges are pinned by the layout, so it grows
  // upward and to the left. That is why the grip is at the top-left corner:
  // dragging it away from the corner makes the window bigger.

  let drag = null;

  grip.addEventListener("pointerdown", function (event) {
    if (geometry.minimized) return;
    event.preventDefault();
    const box = textwindow.getBoundingClientRect();
    drag = { x: event.clientX, y: event.clientY, height: box.height, width: box.width };
    grip.setPointerCapture(event.pointerId);
    desktop.classList.add("resizing");
  });

  grip.addEventListener("pointermove", function (event) {
    if (!drag) return;
    // Up and left are negative, and both should grow the window.
    const height = drag.height - (event.clientY - drag.y);
    const width = drag.width - (event.clientX - drag.x);
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;

    geometry.height = Math.round(Math.max(MIN_HEIGHT, Math.min(height, ceiling)));
    geometry.width = Math.round(Math.max(MIN_WIDTH, width));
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

  grip.addEventListener("pointerup", endDrag);
  grip.addEventListener("pointercancel", endDrag);

  // The grip is focusable, so the keyboard can resize too.
  grip.addEventListener("keydown", function (event) {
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

  // A window sized on a large screen must not swallow a small one.
  window.addEventListener("resize", function () {
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;
    if (geometry.height !== null && geometry.height > ceiling) {
      geometry.height = Math.round(ceiling);
      applyGeometry();
    }
  });

  loadGeometry();
  applyGeometry();

  // ---- The socket ----

  function connect() {
    const scheme = location.protocol === "https:" ? "wss:" : "ws:";
    socket = new WebSocket(scheme + "//" + location.host + "/ws");

    socket.addEventListener("open", function () {
      retryIn = 500;
      input.disabled = false;
      input.focus();
    });

    socket.addEventListener("message", function (event) {
      let message;
      try {
        message = JSON.parse(event.data);
      } catch (e) {
        return;
      }
      receive(message);
    });

    socket.addEventListener("close", function () {
      input.disabled = true;
      write("Connection lost. Reconnecting…", "system");
      // Backing off keeps a server that is down from being hammered by every
      // tab someone left open.
      setTimeout(connect, retryIn);
      retryIn = Math.min(retryIn * 2, RETRY_CEILING);
    });

    // An error is always followed by a close, which is where reconnection is
    // handled; nothing to do here but stay quiet.
    socket.addEventListener("error", function () {});
  }

  function send(message) {
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify(message));
      return true;
    }
    return false;
  }

  function receive(message) {
    switch (message.type) {
      case "text":
        write(message.text);
        break;
      case "error":
        write(message.text, "error");
        break;
      case "hello":
        me = { dbref: message.dbref, name: message.name };
        document.title = message.name + " — GOM";
        if (Array.isArray(message.themes) && message.themes.length) {
          themes = message.themes;
          drawThemeChoices();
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

    // The background is cropped from the centre: the text window covers the
    // middle, and the detail that matters is at the edges.
    desktop.style.backgroundImage = view.background
      ? "url(" + CSS.escape(view.background) + ")"
      : "";

    drawIcons(view.contents);
    if (view.crowd) icons.appendChild(makeCrowd(view.crowd));
  }

  /** The one icon that stands for everyone the room did not show separately. */
  function makeCrowd(crowd) {
    const cell = document.createElement("div");
    cell.className = "icon icon-crowd";
    cell.tabIndex = 0;
    cell.title = crowd.count + " more here";
    cell.dataset.crowd = "1";

    const art = document.createElement("div");
    art.className = "icon-art crowd-art";
    // Four faces on the icon, the most recent arrivals among those folded in,
    // which is what makes it worth glancing at rather than merely counting.
    for (const face of crowd.faces) {
      const mini = document.createElement("span");
      mini.className = "crowd-face";
      if (face.icon) {
        mini.style.backgroundImage = "url(" + CSS.escape(face.icon) + ")";
      } else {
        mini.textContent = initial(face.name);
      }
      mini.title = face.name;
      art.appendChild(mini);
    }

    const count = document.createElement("span");
    count.className = "crowd-count";
    count.textContent = "+" + crowd.count;
    art.appendChild(count);

    const label = document.createElement("span");
    label.className = "icon-label";
    label.textContent = crowd.count + (crowd.count === 1 ? " other" : " others");

    cell.append(art, label);
    // Kept on the element, so opening it needs nothing from the server.
    cell.crowd = crowd;
    return cell;
  }

  /** The window that opens on the crowd icon: everyone folded into it. */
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

  function drawIcons(contents) {
    icons.replaceChildren();
    for (const entry of contents) {
      icons.appendChild(makeIcon(entry));
    }
  }

  function makeIcon(entry) {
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
    }
    if (entry.icon) {
      art.style.backgroundImage = "url(" + CSS.escape(entry.icon) + ")";
      art.classList.add("has-image");
    } else {
      art.textContent = initial(entry.name);
    }

    const label = document.createElement("span");
    label.className = "icon-label";
    label.textContent = entry.name;

    cell.append(art, label);
    return cell;
  }

  /** Double-clicking an object opens it, as on a desktop. */
  icons.addEventListener("dblclick", function (event) {
    const cell = event.target.closest(".icon");
    if (!cell) return;
    if (cell.dataset.crowd) {
      openCrowd(cell.crowd);
      return;
    }
    send({ type: "open", dbref: Number(cell.dataset.dbref) });
  });

  // The keyboard equivalent of a double-click.
  icons.addEventListener("keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    const cell = event.target.closest(".icon");
    if (!cell) return;
    event.preventDefault();
    if (cell.dataset.crowd) {
      openCrowd(cell.crowd);
      return;
    }
    send({ type: "open", dbref: Number(cell.dataset.dbref) });
  });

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

  /** The object underneath the pointer, if a picture can be dropped on it. */
  function dropTargetAt(target) {
    const cell = target.closest(".icon");
    if (cell && !cell.dataset.crowd) return cell;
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

  document.addEventListener("dragover", function (event) {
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

  document.addEventListener("dragleave", function (event) {
    // Only when the pointer has actually left the window, not merely crossed
    // between an icon and its own label.
    if (event.relatedTarget === null) highlight(null);
  });

  document.addEventListener("drop", function (event) {
    if (!draggingFiles(event)) return;
    const target = dropTargetAt(event.target);
    highlight(null);
    if (!target) return;
    event.preventDefault();

    const file = event.dataTransfer.files && event.dataTransfer.files[0];
    if (!file) return;
    if (event.dataTransfer.files.length > 1) {
      write("One picture at a time. Sending the first.", "error");
    }
    sendPicture(file, Number(target.dataset.dbref), target);
  });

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
        return { blob: file, scaled: false };
      }

      const canvas = document.createElement("canvas");
      const context = canvas.getContext("2d");

      // Quality first, then size: a slightly softer picture at full size beats
      // a crisp one that has been shrunk further than it needed to be.
      const qualities = [0.82, 0.7, 0.6];
      let edge = Math.min(longest, limits.largestEdge);
      // …unless there are simply too many pixels, in which case the size has
      // to come down whatever the quality.
      if (pixels > limits.maxPixels) {
        edge = Math.min(edge, Math.floor(longest * Math.sqrt(limits.maxPixels / pixels)));
      }

      function attempt(step) {
        const scale = edge / Math.max(bitmap.width, bitmap.height);
        canvas.width = Math.max(1, Math.round(bitmap.width * scale));
        canvas.height = Math.max(1, Math.round(bitmap.height * scale));
        context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);

        return new Promise(function (resolve) {
          canvas.toBlob(resolve, "image/jpeg", qualities[step]);
        }).then(function (blob) {
          if (blob && blob.size <= most) {
            bitmap.close && bitmap.close();
            return { blob: blob, scaled: true, width: canvas.width };
          }
          if (step + 1 < qualities.length) return attempt(step + 1);
          // Out of quality to give up, so give up size — but never below a
          // point where the picture would be visibly poor.
          if (edge > 320) {
            edge = Math.max(320, Math.round(edge * 0.75));
            return attempt(0);
          }
          bitmap.close && bitmap.close();
          return { blob: blob, scaled: true, width: canvas.width, stubborn: true };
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
          headers: { "Content-Type": made.scaled ? "image/jpeg" : file.type },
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

  function drawMap(view) {
    mapPanel.replaceChildren();

    // Said in words as well as drawn. A grid of squares is only obviously a map
    // once you already know it is one.
    const heading = document.createElement("div");
    heading.className = "map-title";
    heading.textContent = "Map";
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
      button.textContent = point.side.toUpperCase();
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
          if (cell.here) square.classList.add("map-here");
          for (const dir of cell.exits) {
            square.classList.add("map-link-" + dir);
          }
        }
        grid.appendChild(square);
      }
    }

    frame.appendChild(grid);
    mapPanel.appendChild(frame);
  }

  mapPanel.addEventListener("click", function (event) {
    const button = event.target.closest(".map-go");
    if (!button) return;
    send({ type: "cmd", line: button.dataset.dir });
  });

  // Double-clicking a room on the map opens it, the same way double-clicking
  // anything else does. That is also how a room gets a background picture:
  // the window that opens is a drop target like any other.
  mapPanel.addEventListener("dblclick", function (event) {
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    send({ type: "open", dbref: Number(square.dataset.dbref) });
  });

  mapPanel.addEventListener("keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    event.preventDefault();
    send({ type: "open", dbref: Number(square.dataset.dbref) });
  });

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
        art.style.backgroundImage = "url(" + CSS.escape(entry.icon) + ")";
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

  // One click, not two: a shortcut is a button on a bar rather than an icon on
  // a desktop, and buttons are pressed once.
  shortcutBar.addEventListener("click", function (event) {
    const button = event.target.closest(".shortcut");
    if (!button) return;
    send({ type: "open", dbref: Number(button.dataset.dbref) });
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
    }

    const panel = document.createElement("section");
    panel.className = "detail";
    if (options.className) panel.classList.add(options.className);
    panel.style.zIndex = String(++topmost);
    // Staggered, so a second window does not land exactly on the first.
    const offset = (windows.size % 6) * 18;
    panel.style.top = 60 + offset + "px";
    panel.style.left = 120 + offset + "px";

    const bar = document.createElement("div");
    bar.className = "detail-bar";
    const title = document.createElement("span");
    title.className = "detail-title";
    title.textContent = options.title;

    // The controls sit in a group of their own so a theme can put them where
    // its operating system puts them — after the title, or before it.
    const controls = document.createElement("span");
    controls.className = "detail-controls";

    // Rolls the window up to its bar, the way a windowshade does. Not the same
    // as closing: what you were looking at is still there when you come back.
    const roll = document.createElement("button");
    roll.type = "button";
    roll.className = "detail-min";
    roll.title = "Minimise";
    roll.setAttribute("aria-label", "Minimise " + options.title);
    roll.textContent = "–";
    roll.addEventListener("click", function () {
      const rolled = panel.classList.toggle("collapsed");
      roll.textContent = rolled ? "+" : "–";
      roll.title = rolled ? "Restore" : "Minimise";
      roll.setAttribute(
        "aria-label",
        (rolled ? "Restore " : "Minimise ") + options.title
      );
    });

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
    controls.append(roll, close);
    bar.append(title, controls);

    const body = document.createElement("div");
    body.className = "detail-body";
    panel.append(bar, body);
    document.body.appendChild(panel);
    windows.set(key, panel);
    raise(panel);

    dragBy(panel, panel);
    panel.addEventListener("pointerdown", function () {
      raise(panel);
    });

    return { panel: panel, body: body, key: key };
  }

  function closeWindow(key) {
    const panel = windows.get(key);
    if (panel) panel.remove();
    windows.delete(key);
    // Whatever is on top now should look like it.
    let front = null;
    windows.forEach(function (other) {
      if (!front || Number(other.style.zIndex) > Number(front.style.zIndex)) {
        front = other;
      }
    });
    if (front) raise(front);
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
  }

  function openWindow(view) {
    const made = makeWindow({
      key: "object:" + view.dbref,
      title: view.name,
      className: view.is_picture ? "detail-picture" : null,
    });
    // Named here so a picture can be dropped on a window you already have open
    // rather than hunted for in the icon column again.
    made.panel.dataset.dbref = view.dbref;
    made.panel.dataset.name = view.name;

    if (view.is_picture && view.picture) {
      // A picture object is its picture. Nothing else belongs in the window.
      const image = document.createElement("img");
      image.src = view.picture;
      image.alt = view.name;
      made.body.appendChild(image);
    } else {
      made.body.appendChild(describe(view));
    }
  }

  // ---- Panels ----
  //
  // A window a script asked for. The server sends what is in it — a title, some
  // items, some buttons, and how many may be picked — and this decides what
  // that looks like. Neither end knows anything about the other's business,
  // which is what makes the Approval Gallery a script rather than a feature.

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

    const items = document.createElement("div");
    items.className =
      view.layout === "thumbnails" ? "panel-thumbnails" : "panel-list";

    for (const entry of view.items || []) {
      const cell = document.createElement("div");
      cell.className = "panel-item";
      cell.dataset.key = entry.key;
      cell.tabIndex = 0;

      if (entry.image) {
        const art = document.createElement("span");
        art.className = "panel-art";
        art.style.backgroundImage = "url(" + CSS.escape(entry.image) + ")";
        cell.appendChild(art);
      }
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

      if (view.select !== "none") {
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
      }
      // Opening one leaves the panel where it is, so looking at a picture does
      // not throw away the list you were working through.
      cell.addEventListener("dblclick", function () {
        send({ type: "panel_open", id: view.id, item: entry.key });
      });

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

    const heading = document.createElement("p");
    heading.className = "detail-what";
    heading.textContent =
      view.what + (view.owner ? ", belonging to " + view.owner : "");
    if (view.what === "player") {
      heading.textContent +=
        " — " + (view.connected ? "here, idle " + view.idle : "asleep");
    }
    wrap.appendChild(heading);

    if (view.desc) {
      const desc = document.createElement("p");
      desc.className = "detail-desc";
      desc.textContent = view.desc;
      wrap.appendChild(desc);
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

    if (view.attributes && view.attributes.length) {
      wrap.appendChild(heading2(view.mine ? "Settings" : "Details"));
      const table = document.createElement("dl");
      table.className = "detail-attrs";
      for (const attribute of view.attributes) {
        const name = document.createElement("dt");
        name.textContent = attribute.name;
        if (attribute.about) name.title = attribute.about;

        const value = document.createElement("dd");
        if (attribute.editable) {
          value.appendChild(editorFor(view.dbref, attribute));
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

  /** The right control for one attribute, from what the registry said it is. */
  function editorFor(dbref, attribute) {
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
        line: "@set #" + dbref + "/" + attribute.name + "=" + field.value,
      });
      // Asked for again, so the window shows what the world actually accepted
      // rather than what was typed at it.
      setTimeout(function () {
        send({ type: "open", dbref: dbref });
      }, 120);
    };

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

  function dragBy(handle, panel) {
    let from = null;
    handle.addEventListener("pointerdown", function (event) {
      if (event.target.closest("button, input, select, textarea, a, label")) return;
      if (!event.target.matches(DRAG_SURFACES)) return;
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
      // Kept on screen: a window dragged off the edge is a window lost.
      const x = Math.max(0, Math.min(event.clientX - from.x, window.innerWidth - 80));
      const y = Math.max(0, Math.min(event.clientY - from.y, window.innerHeight - 40));
      panel.style.left = x + "px";
      panel.style.top = y + "px";
    });
    const stop = function (event) {
      if (!from) return;
      from = null;
      if (event.pointerId !== undefined && handle.hasPointerCapture(event.pointerId)) {
        handle.releasePointerCapture(event.pointerId);
      }
    };
    handle.addEventListener("pointerup", stop);
    handle.addEventListener("pointercancel", stop);
  }

  // ---- Input ----

  form.addEventListener("submit", function (event) {
    event.preventDefault();
    const line = input.value;
    if (!line.trim()) return;

    if (!send({ type: "cmd", line: line })) {
      write("Not connected.", "error");
      return;
    }

    history.push(line);
    historyAt = history.length;
    input.value = "";
  });

  input.addEventListener("keydown", function (event) {
    if (event.key === "ArrowUp" && historyAt > 0) {
      event.preventDefault();
      historyAt -= 1;
      input.value = history[historyAt];
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      historyAt = Math.min(historyAt + 1, history.length);
      input.value = historyAt === history.length ? "" : history[historyAt];
    }
  });

  // Clicking anywhere that is not a control puts the cursor back in the input,
  // so typing works without hunting for the box.
  document.addEventListener("click", function (event) {
    if (event.target.closest("button, input, a")) return;
    if (window.getSelection().toString()) return;
    input.focus();
  });

  connect();
})();

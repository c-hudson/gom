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
  // Geometry is kept in localStorage for now, which makes it per browser.
  // Step 7.7 moves it onto the character so it follows a player between
  // machines, and this becomes the fallback for a viewer with no character.

  const STORE = "gom.textwindow";
  const MIN_HEIGHT = 90;
  const MIN_WIDTH = 220;

  /** Fraction of the viewport the window may not exceed. */
  const MAX_HEIGHT_FRACTION = 0.85;

  const geometry = { height: null, width: null, minimized: false };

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
    geometry.minimized = !!saved.minimized;
  }

  function saveGeometry() {
    try {
      localStorage.setItem(STORE, JSON.stringify(geometry));
    } catch (e) {
      // Private windows and blocked storage both land here. Nothing to do.
    }
  }

  function applyGeometry() {
    const style = desktop.style;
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
        break;
      case "room":
        drawRoom(message);
        break;
      case "map":
        drawMap(message);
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
    send({ type: "open", dbref: Number(cell.dataset.dbref) });
  });

  // The keyboard equivalent of a double-click.
  icons.addEventListener("keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    const cell = event.target.closest(".icon");
    if (!cell) return;
    event.preventDefault();
    send({ type: "open", dbref: Number(cell.dataset.dbref) });
  });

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

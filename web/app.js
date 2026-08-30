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
  const textwindow = document.getElementById("textwindow");
  const minimize = document.getElementById("textwindow-minimize");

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

  // The text window may be made small but never closed: it is how the world
  // speaks to you. Step 7.7 remembers this choice on the character.
  minimize.addEventListener("click", function () {
    const hidden = textwindow.classList.toggle("minimized");
    minimize.textContent = hidden ? "+" : "–";
    minimize.title = hidden ? "Restore" : "Minimize";
  });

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
      case "pong":
        break;
      // room, icons and map arrive in steps 3.6 and 3.7. Unknown types are
      // ignored so an older page never breaks against a newer server.
      default:
        break;
    }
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

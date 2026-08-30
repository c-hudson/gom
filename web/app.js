// The GOM desktop.
//
// Step 3.3 gives this only what it needs to prove the browser is logged in.
// The WebSocket arrives in 3.4, the icon column in 3.6 and the map in 3.7.

(function () {
  "use strict";

  const output = document.getElementById("output");
  const form = document.getElementById("inputbar");
  const input = document.getElementById("input");
  const textwindow = document.getElementById("textwindow");
  const minimize = document.getElementById("textwindow-minimize");

  /** Add one line to the text window, keeping it scrolled to the newest. */
  function write(text, kind) {
    const line = document.createElement("div");
    if (kind) line.className = "line-" + kind;
    line.textContent = text;
    output.appendChild(line);
    output.scrollTop = output.scrollHeight;
  }

  // The text window can be made small but never closed: it is how the world
  // speaks to you. Step 7.7 remembers this choice on the character.
  minimize.addEventListener("click", function () {
    const hidden = textwindow.classList.toggle("minimized");
    minimize.textContent = hidden ? "+" : "–";
    minimize.title = hidden ? "Restore" : "Minimize";
  });

  form.addEventListener("submit", function (event) {
    event.preventDefault();
    const line = input.value;
    if (!line.trim()) return;
    input.value = "";
    write("> " + line);
    // Step 3.4 sends this to the server.
    write("Not connected to the world yet — the socket arrives in step 3.4.", "system");
  });

  write("Welcome to GOM.", "system");
  input.focus();
})();

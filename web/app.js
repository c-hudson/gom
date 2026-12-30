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
  const moreBar = document.getElementById("more");
  const form = document.getElementById("inputbar");
  const input = document.getElementById("input");
  const emojiButton = document.getElementById("emoji");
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

  // ---- On a phone: the state ----
  //
  // Up here rather than with the rest of the phone's code at the end, because
  // `write` and `applyGeometry` ask about it during start-up, long before the
  // end of this function is reached — and a `let` further down is a `let`
  // that does not exist yet. See "On a phone" near the end for the rest.

  /** Whether the page is laid out for a phone: tabs, one section at a time. */
  let phone = false;
  /** Which of the four sections is showing. */
  let phoneTab = "text";
  /** "dark" or "light", once somebody has chosen; null follows the phone. */
  let phoneLook = null;
  /** The tab row and what hangs off it, once built. */
  let tabRow = null;
  /** Where the last thing somebody asked to open was asked from, and when. */
  let askedFrom = null;
  let askedAt = 0;
  /** While a swapped-in desktop reopens its windows, nobody asked for them. */
  let restoring = false;
  /**
   * How big the log's text is on a phone, in pixels. Smaller than a
   * computer's, because a phone's problem is how little of the log it can
   * show; a pinch makes it bigger for anybody who wants it bigger.
   */
  const PHONE_TEXT_DEFAULT = 10;
  let phoneTextSize = PHONE_TEXT_DEFAULT;
  /** Whether the tabs have been folded away with the ☰. Remembered. */
  let phoneFolded = false;
  /** Whether the keyboard is up, which folds them too, for as long as it is. */
  let keyboardUp = false;
  /** Opened out with the ☰ while the keyboard has them folded, until it goes. */
  let tabsOpen = false;

  /** Commands already typed, newest last, walked with the arrow keys. */
  const history = [];
  let historyAt = 0;
  /**
   * What was in the box when somebody started walking back through the
   * history, handed back when they walk forward off the newest command. A
   * shell keeps the line being written the same way, and Ctrl+P is pressed in
   * the middle of a sentence as often as at the start of an empty box.
   */
  let draft = "";

  // ---- The text window ----
  //
  // ## Not being dragged along
  //
  // A terminal's "more" holds output back until somebody has read what is
  // already there. That is the right answer on a screen with no memory and the
  // wrong one here: a browser keeps every line, so nothing is ever lost by
  // scrolling past, and a room where people are talking is a room where
  // holding their words for a keypress means answering a question a minute
  // after it was asked.
  //
  // So nothing is ever withheld. What stops is the *following* — the window's
  // habit of staying stuck to the newest line. Once a screenful has gone by
  // faster than anybody could have read it, the view stays where it is and a
  // bar appears saying how many lines are waiting below. The text is all
  // there, in order, the moment it arrives; what the bar buys is that the
  // sentence somebody was halfway through reading does not leave.
  //
  // Following resumes the moment the bar is pressed, or the moment somebody
  // scrolls back to the bottom themselves, because arriving at the end is the
  // same statement as pressing it.

  /** Near enough to the bottom to count as being at it. */
  const AT_BOTTOM = 40;

  /**
   * Lines that may arrive at once before the window stops following.
   *
   * A screenful, worked out from the window's own height rather than fixed,
   * because the window is resizable and a number that suited it at one size
   * would be either meaningless or maddening at another. Never fewer than
   * eight: a window dragged down to two lines tall should not stop following
   * every time somebody speaks twice.
   */
  function screenful() {
    const line = parseFloat(getComputedStyle(output).lineHeight) || 18;
    return Math.max(8, Math.floor(output.clientHeight / line));
  }

  /** Whether the window is still stuck to the newest line. */
  let following = true;
  /** Lines that have arrived since it stopped, or since the last catch-up. */
  let waiting = 0;

  /**
   * Add one line, keeping the view pinned to the newest unless scrolled up.
   *
   * `said` is the rest of the message when the line is something somebody
   * said: its id, so it can be found again if it is changed, and — on the
   * speaker's own screen — the words as typed and how long they may still be
   * changed for.
   */
  function write(text, kind, said) {
    // Someone reading back through the log should not be yanked to the bottom
    // every time somebody else speaks.
    const atBottom =
      output.scrollHeight - output.scrollTop - output.clientHeight < AT_BOTTOM;

    const line = document.createElement("div");
    if (kind) line.className = "line-" + kind;
    if (said && said.said != null) {
      dressSaid(line, text, said);
    } else {
      paintAnsi(line, text);
    }
    output.appendChild(line);
    // Somebody looking at another section of a phone would not see it arrive.
    if (phone && phoneTab !== "text") phoneNewText(line.textContent);

    // Scrolled away by hand: that is a decision, and it is the same one the
    // bar is for, so it counts the same way.
    if (!atBottom) following = false;

    if (following) {
      waiting += 1;
      if (waiting >= screenful()) {
        // A burst. Stop where the eye is rather than at the end of it.
        following = false;
      } else {
        output.scrollTop = output.scrollHeight;
        waiting = 0;
      }
    } else {
      waiting += 1;
    }
    showWaiting();
  }

  /** Put the id, and for the speaker the words and the deadline, on a line. */
  function markSaid(line, said) {
    line.dataset.said = String(said.said);
    if (typeof said.raw === "string") {
      line.dataset.raw = said.raw;
      line.dataset.until = String(Date.now() + (Number(said.left_ms) || 0));
    }
  }

  /**
   * A line somebody said.
   *
   * The words go in a span of their own, so that a correction, the tally of
   * reactions under them, and the controls a hover shows can each be put
   * beside them without repainting the rest. Above the words, what they
   * answered, if they answered anything.
   */
  function dressSaid(line, text, said) {
    markSaid(line, said);
    if (said.reply && said.reply.said != null) line.appendChild(replyMark(said.reply));
    const words = document.createElement("span");
    words.className = "line-text";
    paintAnsi(words, text);
    line.appendChild(words);
    line.appendChild(lineTools(line));
  }

  /** The thread marker: who is being answered, and the start of what they said. */
  function replyMark(reply) {
    const mark = document.createElement("button");
    mark.type = "button";
    mark.className = "line-reply";
    mark.title = "Show the line this answers";
    const who = document.createElement("span");
    who.className = "line-reply-who";
    who.textContent = String(reply.name || "") + ": ";
    mark.appendChild(who);
    mark.appendChild(document.createTextNode(String(reply.excerpt || "")));
    mark.addEventListener("click", function () {
      showOriginal(String(Number(reply.said)));
    });
    return mark;
  }

  /** Scroll to a line still on the screen, and light it for a moment. */
  function showOriginal(id) {
    const line = output.querySelector('[data-said="' + id + '"]');
    if (!line) return;
    line.scrollIntoView({ block: "center" });
    line.classList.remove("line-flash");
    void line.offsetWidth;
    line.classList.add("line-flash");
    // Taken off by the clock rather than by `animationend`: somebody who has
    // asked for less motion gets no animation, and so no event.
    after(1500, function () {
      line.classList.remove("line-flash");
    });
  }

  /**
   * The two things a hover offers on a line: a reaction and a reply. Out of
   * the tab order, because the log would otherwise be two stops per line;
   * the context menu offers the same.
   */
  function lineTools(line) {
    const tools = document.createElement("span");
    tools.className = "line-tools";
    const reactTool = document.createElement("button");
    reactTool.type = "button";
    reactTool.className = "line-tool line-tool-react";
    reactTool.title = "React";
    reactTool.setAttribute("aria-label", "React to this");
    reactTool.tabIndex = -1;
    reactTool.addEventListener("click", function (event) {
      event.stopPropagation();
      offerReactions(line, reactTool, event.clientX, event.clientY);
    });
    const replyTool = document.createElement("button");
    replyTool.type = "button";
    replyTool.className = "line-tool line-tool-reply";
    replyTool.title = "Reply";
    replyTool.setAttribute("aria-label", "Reply to this");
    replyTool.tabIndex = -1;
    replyTool.addEventListener("click", function (event) {
      event.stopPropagation();
      armReply(line);
    });
    tools.appendChild(reactTool);
    tools.appendChild(replyTool);
    return tools;
  }

  /** The tally of reactions on a line, drawn again under every copy of it. */
  function reacted(message) {
    const id = String(Number(message.said));
    const lines = output.querySelectorAll('[data-said="' + id + '"]');
    const tally = Array.isArray(message.reactions) ? message.reactions : [];
    for (const line of lines) {
      let row = line.querySelector(".line-reactions");
      if (!tally.length) {
        if (row) row.remove();
        continue;
      }
      if (!row) {
        row = document.createElement("span");
        row.className = "line-reactions";
        // Right after the words, before the hover controls, so the chips sit
        // on the line and the controls appearing do not shove them about.
        line.insertBefore(row, line.querySelector(".line-tools"));
      }
      row.textContent = "";
      for (const one of tally) row.appendChild(reactionChip(id, one));
    }
  }

  /** One emoji and its count; pressing it gives or takes back your own. */
  function reactionChip(id, one) {
    const chip = document.createElement("button");
    chip.type = "button";
    chip.className = "line-chip" + (one.mine ? " line-chip-mine" : "");
    const glyph = String(one.emoji || "");
    chip.textContent = glyph + " " + String(one.count || 0);
    const names = Array.isArray(one.names) ? one.names.join(", ") : "";
    chip.title = names;
    chip.setAttribute("aria-label", names + " reacted " + glyph);
    chip.addEventListener("click", function () {
      send({ type: "react", said: Number(id), emoji: glyph });
    });
    return chip;
  }

  const QUICK_REACTIONS = ["👍", "❤️", "😂", "😮", "😢", "🎉"];

  /**
   * The quick row of reactions for a line, with a way into the full picker.
   * It wears `.menu`, so the page already knows how to shut it.
   */
  function offerReactions(line, anchor, x, y) {
    closeMenu();
    const id = Number(line.dataset.said);
    const panel = document.createElement("div");
    panel.className = "menu quick-react";
    panel.setAttribute("role", "dialog");
    panel.setAttribute("aria-label", "React");
    function give(glyph) {
      send({ type: "react", said: id, emoji: glyph });
    }
    for (const glyph of QUICK_REACTIONS) {
      const cell = document.createElement("button");
      cell.type = "button";
      cell.className = "quick-cell";
      cell.textContent = glyph;
      cell.title = glyph;
      cell.addEventListener("click", function () {
        give(glyph);
        closeMenu();
      });
      panel.appendChild(cell);
    }
    const more = document.createElement("button");
    more.type = "button";
    more.className = "quick-more";
    more.textContent = "…";
    more.title = "More";
    more.setAttribute("aria-label", "More emoji");
    more.addEventListener("click", function () {
      openPicker(function (glyph) {
        give(glyph);
        closeMenu();
      }, { x: x, y: y });
    });
    panel.appendChild(more);
    if (anchor) {
      const box = anchor.getBoundingClientRect();
      x = box.left;
      y = box.bottom + 4;
    }
    floatAt(panel, x, y, false);
  }

  // ---- Replying ----

  /** The id of the line the next thing said will answer, while one is chosen. */
  let replyTo = null;
  const replying = document.getElementById("replying");
  const replyingTo = document.getElementById("replying-to");

  /** Choose a line to answer: shown above the box until the answer is sent. */
  function armReply(line) {
    const words = line.querySelector(".line-text") || line;
    replyTo = Number(line.dataset.said);
    replyingTo.textContent = words.textContent.replace(/\s*\(edited\)$/, "").slice(0, 80);
    replying.hidden = false;
    measureInput();
    input.focus();
  }

  function disarmReply() {
    if (replyTo === null && replying.hidden) return;
    replyTo = null;
    replying.hidden = true;
    measureInput();
  }

  bind(document.getElementById("replying-drop"), "click", function () {
    disarmReply();
    input.focus();
  });

  /**
   * New words for something already on the screen.
   *
   * Rewritten where it is, not moved to the bottom: it is a correction to a
   * line people have read, and the conversation after it still follows it.
   * Every copy, since a page that was swapped can hold one twice; and none at
   * all is fine, since this page may not have been open when it was said.
   */
  function saidEdited(message) {
    const lines = output.querySelectorAll('[data-said="' + String(Number(message.said)) + '"]');
    for (const line of lines) {
      // Only the words: the marks around them are still right.
      const words = line.querySelector(".line-text") || line;
      words.textContent = "";
      paintAnsi(words, message.text || "");
      const mark = document.createElement("span");
      mark.className = "line-edited";
      mark.textContent = " (edited)";
      words.appendChild(mark);
      if (typeof message.raw === "string") markSaid(line, message);
    }
  }

  /** Whether a line is the viewer's own and may still be changed. */
  function editable(line) {
    return !!line && typeof line.dataset.raw === "string" && Number(line.dataset.until) > Date.now();
  }

  /**
   * A window to change something said.
   *
   * One line, as it was typed, so Enter saves and there is no newline to
   * refuse. The server decides whether it is too late; checking here as well
   * only saves sending something certain to be turned down.
   */
  function editSaid(line) {
    const id = Number(line.dataset.said);
    const made = makeWindow({ key: "edit-said", title: "Edit message", className: "detail-edit-said" });
    const wrap = document.createElement("div");
    wrap.className = "value-editor";

    const field = document.createElement("textarea");
    field.className = "value-field";
    field.rows = 3;
    field.value = line.dataset.raw || "";
    field.setAttribute("aria-label", "New words");
    wrap.appendChild(field);

    const keys = document.createElement("div");
    keys.className = "value-keys";
    const drop = document.createElement("button");
    drop.type = "button";
    drop.className = "value-key";
    drop.textContent = "Cancel";
    drop.addEventListener("click", made.close);
    const save = document.createElement("button");
    save.type = "button";
    save.className = "value-key value-go";
    save.textContent = "Save";
    function go() {
      const text = field.value.replace(/[\r\n]+/g, " ").trim();
      if (!text) return;
      made.close();
      if (!editable(line)) {
        showDialog({ text: "It is too late to change that." });
        return;
      }
      if (text === line.dataset.raw) return;
      send({ type: "edit_said", said: id, text: text });
    }
    save.addEventListener("click", go);
    field.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        if (!event.shiftKey) go();
      } else if (event.key === "Escape") {
        event.preventDefault();
        made.close();
      }
    });
    keys.append(drop, save);
    wrap.appendChild(keys);
    made.body.appendChild(wrap);

    raise(made.panel);
    after(0, function () {
      field.focus();
      field.select();
    });
  }

  /** Say how many lines are below, or take the bar away. */
  function showWaiting() {
    if (!moreBar) return;
    if (following || waiting === 0) {
      moreBar.hidden = true;
      return;
    }
    moreBar.hidden = false;
    moreBar.textContent =
      waiting === 1 ? "1 new line below" : waiting + " new lines below";
  }

  /** Follow the newest line again, and go to it. */
  function catchUp() {
    following = true;
    waiting = 0;
    output.scrollTop = output.scrollHeight;
    showWaiting();
  }

  if (moreBar) bind(moreBar, "click", catchUp);

  // Scrolling back to the bottom by hand says the same thing as pressing the
  // bar, so it does the same thing. Without this the bar would sit there
  // claiming lines were waiting while somebody looked straight at them.
  bind(output, "scroll", function () {
    const atBottom =
      output.scrollHeight - output.scrollTop - output.clientHeight < AT_BOTTOM;
    if (atBottom && !following) catchUp();
  });

  // ---- Colour, as a terminal means it ----
  //
  // A line arrives as the world wrote it, which may carry the escape sequences
  // every MUD has used for colour since before any of this was a web page. The
  // page draws them rather than printing them, because `[1;31m` in the middle
  // of a sentence is not a colour, it is a fault.
  //
  // **Built out of nodes, not out of markup.** Every other renderer of this
  // sort turns a line into a string of `<span>`s and hands it to `innerHTML`,
  // and then needs a sanitiser standing behind it for ever. What is being
  // rendered here is *what one player typed at another* — the least trustworthy
  // text on the server — so there is nothing to sanitise: `createElement` and
  // `textContent` cannot express a tag however the text is spelled. This is
  // also the rule the rest of this file already keeps.
  //
  // **Colours are CSS variables, not fixed values.** A palette entry is emitted
  // as `var(--ansi-9)` rather than as the red it currently resolves to, so the
  // five themes can each say what red means on their own ground — which they
  // must, because four of the five are light and ANSI was designed for a black
  // screen. See the palettes in the stylesheet.
  //
  // What is understood: bold, faint, italic, underline, blink and their four
  // "off" partners; reverse video; the eight standard and eight bright colours
  // in both foreground and background; 256-colour (`38;5;N`); and true colour
  // (`38;2;R;G;B`). Every other CSI sequence — cursor moves, screen clears — is
  // dropped, because there is no cursor here to move and no screen to clear.

  /** Any CSI sequence: `ESC [` parameters, then one letter that names it. */
  const CSI = /\x1b\[([0-9;?]*)([\x40-\x7e])/g;

  /** The eight levels an xterm 256-colour cube is built from. */
  const CUBE = [0, 95, 135, 175, 215, 255];

  /** A fresh, unstyled state. */
  function plainInk() {
    return {
      fg: null,
      bg: null,
      bold: false,
      faint: false,
      italic: false,
      underline: false,
      blink: false,
      reverse: false,
    };
  }

  /**
   * A web address in a line of text.
   *
   * `http://` and `https://` and nothing else. Not because other schemes do not
   * exist, but because this text is written by whoever is in the room: a
   * pattern loose enough to catch `www.` and bare hostnames is a pattern that
   * turns somebody's sentence into a link they did not write, and one that
   * took any scheme would take `javascript:`, which is a link that runs code
   * in the reader's page. Two schemes, both spelled out, and a person who
   * wants a third can say it in full and be read.
   *
   * The run stops at whitespace and at the handful of characters that end a
   * sentence rather than an address — see [`trimTail`], which has the harder
   * half of the job.
   */
  const WEB_ADDRESS = /https?:\/\/[^\s<>"'`\u0000-\u001f]+/g;

  /**
   * How much of a matched address is really the address.
   *
   * "Look at https://example.com/page." ends in a full stop that belongs to
   * the sentence, and "(see https://example.com/a_(b))" ends in a bracket that
   * belongs to the address. So closing brackets are counted rather than
   * trimmed: one is dropped only when there is no opener inside the address to
   * match it, which is the rule every other linkifier arrived at too.
   *
   * Everything else in the trailing set is punctuation that ends prose and
   * never ends a URL anybody meant to type.
   */
  function trimTail(url) {
    let end = url.length;
    while (end > 0) {
      const ch = url[end - 1];
      if (".,;:!?'\"".indexOf(ch) !== -1) {
        end -= 1;
        continue;
      }
      if (ch === ")" || ch === "]" || ch === "}") {
        const open = { ")": "(", "]": "[", "}": "{" }[ch];
        const inside = url.slice(0, end);
        let depth = 0;
        for (const c of inside) {
          if (c === open) depth += 1;
          else if (c === ch) depth -= 1;
        }
        // Balanced, so the bracket is part of the address: Wikipedia and
        // Microsoft both publish URLs like that.
        if (depth >= 0) break;
        end -= 1;
        continue;
      }
      break;
    }
    return url.slice(0, end);
  }

  /**
   * Put `text` into `target`, with any web addresses in it made clickable.
   *
   * The link's address is built from the text it shows, which is the property
   * worth stating: they cannot disagree, so a line can never show one place
   * and lead somewhere else. Nothing here ever takes an address from anywhere
   * but the characters on the screen.
   *
   * `noopener` because a page opened from here must not get a handle on this
   * one, and a new tab because losing the room you are standing in to a link
   * somebody else typed would be the worst possible answer to a click.
   */
  function withLinks(target, text) {
    if (!text) return;
    // The overwhelmingly common case: no address, one text node, exactly what
    // this cost before links existed.
    if (text.indexOf("://") === -1) {
      target.appendChild(document.createTextNode(text));
      return;
    }
    let at = 0;
    let found;
    WEB_ADDRESS.lastIndex = 0;
    while ((found = WEB_ADDRESS.exec(text)) !== null) {
      const whole = found[0];
      const url = trimTail(whole);
      // A scheme with nothing behind it — somebody typing `http://` in a
      // sentence about addresses. Left as the text it is.
      if (url.indexOf("://") + 3 >= url.length) continue;
      if (found.index > at) {
        target.appendChild(document.createTextNode(text.slice(at, found.index)));
      }
      const link = document.createElement("a");
      link.href = url;
      link.textContent = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.className = "line-link";
      target.appendChild(link);
      at = found.index + url.length;
      // The pattern ran past the end of the address, so the next match has to
      // start where the address actually stopped rather than where it matched.
      WEB_ADDRESS.lastIndex = at;
    }
    if (at < text.length) {
      target.appendChild(document.createTextNode(text.slice(at)));
    }
  }

  /**
   * Draw `text` into `line`, obeying the colour codes in it.
   *
   * One pass: walk the escape sequences, and everything between two of them is
   * a run drawn in whatever state the last one left behind.
   */
  function paintAnsi(line, text) {
    // The overwhelmingly common case, and worth its own exit: a line with no
    // escape in it is one run, exactly as before any of this existed.
    if (text.indexOf("\x1b") === -1) {
      withLinks(line, text);
      return;
    }

    const ink = plainInk();
    let at = 0;
    let found;
    CSI.lastIndex = 0;
    while ((found = CSI.exec(text)) !== null) {
      if (found.index > at) {
        paintRun(line, text.slice(at, found.index), ink);
      }
      // `m` is the one that means colour. Everything else addresses a screen
      // this is not, so it is swallowed rather than shown.
      if (found[2] === "m") {
        applySgr(ink, found[1]);
      }
      at = found.index + found[0].length;
    }
    if (at < text.length) {
      paintRun(line, text.slice(at), ink);
    }
  }

  /**
   * One run of text in one state.
   *
   * Text with nothing on it is a bare text node rather than an empty span, so
   * an ordinary line costs exactly what it used to and a page full of them is
   * not a page full of wrappers.
   */
  function paintRun(line, text, ink) {
    if (!text) return;
    const dressed =
      ink.fg !== null ||
      ink.bg !== null ||
      ink.bold ||
      ink.faint ||
      ink.italic ||
      ink.underline ||
      ink.blink ||
      ink.reverse;
    if (!dressed) {
      withLinks(line, text);
      return;
    }

    const span = document.createElement("span");
    // Inside the run, so an address the world coloured keeps the colour it was
    // given. A link split down the middle by a colour code is not found, which
    // is the price of painting a run at a time and is not worth a second pass
    // over the whole line to fix.
    withLinks(span, text);

    // Reverse video swaps the two colours, and it has to be done here rather
    // than when the code arrives: either side may still be "whatever the
    // window uses", and what that is cannot be known until it is drawn. Not a
    // CSS `filter: invert()`, which inverts each channel separately — that is
    // a different operation and it is only right when the ground is black.
    let fg = ink.fg === null ? null : colourOf(ink.fg);
    let bg = ink.bg === null ? null : colourOf(ink.bg);
    if (ink.reverse) {
      const wasFg = fg === null ? "var(--ink)" : fg;
      const wasBg = bg === null ? "var(--ansi-ground)" : bg;
      fg = wasBg;
      bg = wasFg;
    }
    if (fg !== null) span.style.color = fg;
    if (bg !== null) span.style.backgroundColor = bg;

    const marks = [];
    if (ink.bold) marks.push("ansi-bold");
    if (ink.faint) marks.push("ansi-faint");
    if (ink.italic) marks.push("ansi-italic");
    if (ink.underline) marks.push("ansi-underline");
    if (ink.blink) marks.push("ansi-blink");
    if (marks.length) span.className = marks.join(" ");

    line.appendChild(span);
  }

  /** A colour held in the state, as CSS. */
  function colourOf(colour) {
    if (typeof colour === "number") return "var(--ansi-" + colour + ")";
    return "rgb(" + colour[0] + "," + colour[1] + "," + colour[2] + ")";
  }

  /** The RGB an xterm 256-colour number means, for the 240 above the palette. */
  function colour256(n) {
    // The first sixteen are the palette itself, so they stay palette entries
    // and keep following the theme.
    if (n < 16) return n;
    if (n < 232) {
      const at = n - 16;
      return [
        CUBE[Math.floor(at / 36)],
        CUBE[Math.floor((at % 36) / 6)],
        CUBE[at % 6],
      ];
    }
    // Twenty-four greys, starting at 8 and climbing by 10.
    const grey = (n - 232) * 10 + 8;
    return [grey, grey, grey];
  }

  /**
   * Apply one `m` sequence to the state.
   *
   * `ESC[m` with nothing in it means `ESC[0m`; a terminal reads a missing
   * number as a zero, and a world that writes the short form means the reset.
   */
  function applySgr(ink, params) {
    const codes = (params === "" ? "0" : params)
      .split(";")
      .map(function (part) {
        return part === "" ? 0 : parseInt(part, 10);
      });

    for (let i = 0; i < codes.length; i++) {
      const code = codes[i];
      if (Number.isNaN(code)) continue;

      if (code === 0) {
        Object.assign(ink, plainInk());
      } else if (code === 1) {
        ink.bold = true;
        // Bold has meant "brighter" since terminals had eight colours and no
        // bold font to give it, and MUDs have written it that way ever since:
        // `1;31` is how a world asks for bright red. So bold lifts a standard
        // colour to its bright partner, and leaves everything else alone.
        if (typeof ink.fg === "number" && ink.fg < 8) ink.fg += 8;
      } else if (code === 2) {
        ink.faint = true;
      } else if (code === 3) {
        ink.italic = true;
      } else if (code === 4) {
        ink.underline = true;
      } else if (code === 5 || code === 6) {
        ink.blink = true;
      } else if (code === 7) {
        ink.reverse = true;
      } else if (code === 22) {
        // The partner of 1 and 2 together, which is what the standard says it
        // is. Without these four a world that turns bold off goes on shouting
        // to the end of the line.
        ink.bold = false;
        ink.faint = false;
      } else if (code === 23) {
        ink.italic = false;
      } else if (code === 24) {
        ink.underline = false;
      } else if (code === 25) {
        ink.blink = false;
      } else if (code === 27) {
        ink.reverse = false;
      } else if (code >= 30 && code <= 37) {
        ink.fg = ink.bold ? code - 30 + 8 : code - 30;
      } else if (code === 38 || code === 48) {
        const extended = readExtended(codes, i);
        if (extended) {
          if (code === 38) ink.fg = extended.colour;
          else ink.bg = extended.colour;
          i = extended.at;
        }
      } else if (code === 39) {
        ink.fg = null;
      } else if (code >= 40 && code <= 47) {
        ink.bg = code - 40;
      } else if (code === 49) {
        ink.bg = null;
      } else if (code >= 90 && code <= 97) {
        ink.fg = code - 90 + 8;
      } else if (code >= 100 && code <= 107) {
        ink.bg = code - 100 + 8;
      }
    }
  }

  /**
   * The colour a `38`/`48` introduces, and the last index it used.
   *
   * Returns nothing when the numbers that should follow are not there, which
   * leaves the colour alone rather than guessing at one: a truncated sequence
   * is a line that was cut short, and inventing a colour for it would paint
   * the rest of the line something nobody asked for.
   */
  function readExtended(codes, i) {
    if (codes[i + 1] === 5 && codes.length > i + 2) {
      return { colour: colour256(codes[i + 2]), at: i + 2 };
    }
    if (codes[i + 1] === 2 && codes.length > i + 4) {
      return {
        colour: [codes[i + 2], codes[i + 3], codes[i + 4]],
        at: i + 4,
      };
    }
    return null;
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
   * How far below the map's bottom edge the pinned window starts.
   *
   * Seven, which is what was asked for. It was seventeen, set by eye; before
   * that ten, which was a guess.
   *
   * The pinned window's other three edges are the stylesheet's: the icon
   * column on the left, the screen's edge on the right, the input below. This
   * is the one the stylesheet cannot place, because the map's height is not
   * a number it knows — see `pinnedHeight`.
   */
  const BELOW_MAP = 7;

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
  /**
   * How tall the pinned window is: from `BELOW_MAP` under the map to the input.
   *
   * Measured rather than written down, because the map's height is not a
   * number anybody controls — it follows its own width, and that follows the
   * panel. A fraction of the screen was what this used to be, which on a short
   * screen ran up behind the map and on a tall one left a band of room nobody
   * asked for.
   *
   * The whole of the pinned height, too. It is not a default that a dragged
   * height overrides: a pinned window is the one size for everybody, and the
   * height somebody dragged it to is kept for when they unpin it. A height
   * carried from one screen to another is how a pinned window was found
   * lying over half the map.
   *
   * Only while the map is in its corner. Carried off somewhere else it is no
   * longer the thing the window has to stay clear of, and the old fraction is
   * the better answer.
   */
  function pinnedHeight() {
    const fallback = "38vh";
    if (geometry.mapAt) return fallback;
    const map = mapPanel.getBoundingClientRect();
    if (map.height <= 0) return fallback;
    // Down to where the input starts, which is where the pinned log stops.
    // Measured rather than taken from the screen's height, because the input
    // hangs a `--gap` above the bottom and the screen's height does not know
    // that: worked out from the screen, the window came out that gap too
    // tall and ran up over the map by it, which is what the old seventeen
    // was quietly making up for.
    const input = form.getBoundingClientRect();
    const floor = input.height > 0 ? input.top : window.innerHeight;
    const tall = floor - map.bottom - BELOW_MAP;
    // Never so short that there is nowhere to read. No ceiling any more: the
    // fraction of the screen this was held under was written for a window
    // that filled the screen, and on a tall one it moved the top away from
    // the map, which is the one edge this exists to place.
    return Math.round(Math.max(MIN_HEIGHT, tall)) + "px";
  }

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
  // How far a picture may be zoomed. Overwritten by the `hello` that arrives
  // a moment later: the registry is what refuses a number outside the range,
  // so it is what says where the slider ends. These two are what a wheel does
  // before the world has said hello, and nothing else.
  let zoomLeast = 25;
  let zoomMost = 400;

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
    /// `height` and `width` are the floating window's. Pinned, the window has
    /// no size of its own to keep: it is the one size for everybody, and the
    /// two numbers wait here for it to be unpinned. There was a `pinnedWidth`
    /// once, which the grip wrote while pinned; a layout that still carries
    /// one is read past.
    // Where the world window and the map have been dragged to, if they have.
    // Null means "wherever the layout puts you", which is where they start.
    textAt: null,
    mapAt: null,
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
    if (typeof saved.theme === "string") geometry.theme = saved.theme;
    if (isPoint(saved.textAt)) geometry.textAt = saved.textAt;
    if (isPoint(saved.mapAt)) geometry.mapAt = saved.mapAt;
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

  /**
   * The order the server is laying the room's things out in.
   *
   * Held only so the Arrange menu can tick the one in force. The sorting
   * itself is the server's: it knows the names, the arrival times and this
   * preference, and it was sending a list for the page to reorder.
   */
  function applyArrange(how) {
    if (typeof how !== "string") return;
    arrange = how;
  }

  /**
   * Which key does what, as the server last said.
   *
   * Filled in from the prefs message, and holding the defaults until one
   * arrives so that a page which has only just opened still answers to the
   * arrow keys. The server sends the whole set rather than the changes, so
   * there is no merging to do and no second copy of the defaults to drift.
   */
  const keys = {
    "history-back": "ArrowUp",
    "history-forward": "ArrowDown",
    "catch-up": "End",
    "focus-input": "Escape",
  };

  /** Whether this keystroke is the one bound to `action`. */
  function bound(event, action) {
    // Plain keys only. A binding is one key's name, so a keystroke carrying a
    // modifier is not that key however much the letter matches — otherwise
    // Ctrl+E would be End, and every editing shortcut the browser has would
    // start doing something else as well.
    if (event.ctrlKey || event.metaKey || event.altKey) return false;
    return event.key === keys[action];
  }

  function applyKeys(bindings) {
    if (!bindings || typeof bindings !== "object") return;
    for (const action of Object.keys(keys)) {
      if (typeof bindings[action] === "string" && bindings[action]) {
        keys[action] = bindings[action];
      }
    }
  }

  function applySavedPrefs(ui) {
    if (!ui || typeof ui !== "object") return;
    if (typeof ui.height === "number") geometry.height = ui.height;
    if (typeof ui.width === "number") geometry.width = ui.width;
    if (typeof ui.pinned === "boolean") geometry.pinned = ui.pinned;
    if (typeof ui.minimized === "boolean") geometry.minimized = ui.minimized;
    if (isPoint(ui.textAt) || ui.textAt === null) geometry.textAt = ui.textAt;
    if (isPoint(ui.mapAt) || ui.mapAt === null) geometry.mapAt = ui.mapAt;
    // An unpinned window with no position saved is a layout from before
    // unpinning started handing one over. There is no third arrangement now:
    // the grid puts the input in the row *below*, a `--gap` away, and that gap
    // is the two coming apart. So it goes back to being pinned, which is where
    // it started and is well defined.
    if (!geometry.pinned && !geometry.textAt) geometry.pinned = true;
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
    // A phone has one arrangement, and none of the three below is it.
    if (phone) {
      phoneLayout();
      return;
    }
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
    // used to set this to nine tenths of the screen; unpinning without taking
    // it back left a docked window nine tenths of the *screen* wide inside a
    // column that is narrower than that, which is a page with scrollbars on
    // it to reach a window it put there itself. Pinned, the stylesheet holds
    // the window by its edges and this is not read at all.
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
      // Left to the stylesheet, which holds it between the icon column and
      // the screen's edge and hangs it off the bottom — so a browser being
      // resized needs nothing from here. Only the two measurements the
      // stylesheet cannot know are set: how tall the input turned out to be,
      // which decides where the log stops, and how tall the log is, which is
      // measured down from the map.
      //
      // Nothing that was saved is read. A pinned window is the one size for
      // everybody; `geometry.height` and `geometry.width` are the floating
      // window's and wait for it to be unpinned. It used to take a dragged
      // height here, and a height dragged on one screen and carried to
      // another put the window over half the map.
      textwindow.style.width = "";
      textwindow.style.height = "";
      place(form, null);
      form.style.width = "";
      measureInput();
      style.setProperty("--text-height", pinnedHeight());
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
    // A folder's icon first — in the room, on the shortcut bar, or inside an
    // open window, where it means that folder and not the window around it.
    // Found by what is under the pointer, skipping the thing being dragged,
    // which is under the pointer too.
    for (const element of document.elementsFromPoint(x, y)) {
      const icon = element.closest && element.closest(".icon[data-folder], .shortcut[data-folder]");
      if (!icon || icon.classList.contains("dragging")) continue;
      if (String(icon.dataset.dbref) === String(dragging)) continue;
      return icon;
    }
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
    for (const panel of document.querySelectorAll(".drop-into")) {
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
        if (event.button !== 0 || phone) return;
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
    // Pinned, the window is not anybody's to size — the stylesheet hides the
    // grip, and this is the same answer for anything that reaches it anyway.
    if (geometry.minimized || geometry.pinned) return;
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
    geometry.width = Math.round(Math.max(MIN_WIDTH, width));
    if (geometry.textAt) {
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
    // Only a floating window has corners to drag: pinned, the size is the
    // layout's and these grips are not shown.
    if (geometry.pinned) return;
    const ceiling = window.innerHeight * MAX_HEIGHT_FRACTION;
    geometry.width = Math.round(Math.max(MIN_WIDTH, width));
    geometry.height = Math.round(Math.max(MIN_HEIGHT, Math.min(height, ceiling)));
    if (geometry.textAt) geometry.textAt = { x: left, y: top };
    applyGeometry();
  };
  worldSize.finished = saveGeometry;
  resizeByCorners(textwindow, { width: MIN_WIDTH, height: MIN_HEIGHT }, worldSize);

  // The grip is focusable, so the keyboard can resize too.
  bind(grip, "keydown", function (event) {
    if (geometry.pinned) return;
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
  /**
   * Tell the server how big this window is.
   *
   * The one thing the browser knows that the world cannot: where a newly
   * arrived icon goes is worked out where the arrangement lives, and the
   * lattice it is worked out on is as wide as the screen it is drawn on.
   *
   * Debounced like a layout, and for the same reason: dragging a window edge
   * fires this on every frame, and a message per pixel would be a message per
   * pixel for a number that matters to nobody until something new arrives.
   */
  let screenSoon = null;
  let screenSaid = "";
  function tellScreen() {
    // Not from a phone. The room's icons are laid out on the biggest screen
    // in it, and a phone saying it was the only one would lay them out for
    // a phone — crammed into a corner for everybody at a computer. A phone
    // does not use the positions anyway: it shows the room as a grid.
    if (phone) return;
    if (screenSoon) stop(screenSoon);
    screenSoon = after(400, function () {
      screenSoon = null;
      const said = window.innerWidth + "x" + window.innerHeight;
      if (said === screenSaid) return;
      screenSaid = said;
      send({ type: "screen", w: window.innerWidth, h: window.innerHeight });
    });
  }

  bind(window, "resize", function () {
    tellScreen();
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

  /** Whether this desktop has been connected before, so that coming back is
      not treated as arriving. */
  let everOpened = false;

  /** The socket is on a connection: the world is reachable.

      The input is given the focus the first time only. Coming back from a
      lost socket used to take the focus from wherever somebody was typing —
      a note, a letter — and put it in the box at the bottom. And a connection
      that is a new one rather than this page's own, given back, has been told
      nothing about this screen yet, so its size is said again. */
  function opened(how) {
    input.disabled = false;
    if (!everOpened && !(how && how.swapped)) input.focus();
    everOpened = true;
    if (!how || !how.resumed) screenSaid = "";
    progress("Entering the world…", 0.5);
  }

  /** The socket has gone. */
  function closed() {
    // Nothing to do here, on purpose. The shell gets the socket back, and keeps
    // what is typed meanwhile to send once it has; the box stays usable, and a
    // phone's keyboard stays up. What has happened is said by the shell, in a
    // strip of its own, if it goes on long enough to be worth saying — a line
    // here would be a line in the window the *world* speaks through.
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
  // The shell asks `/version` and decides what to do with the answer: a
  // stylesheet it swaps by itself, a new desktop it imports and hands the
  // connection to, and a new shell or page it reloads for by itself, carrying
  // the open windows across (see `snapshot`). This is what is left: the
  // reload could not be done that way, or was done and the browser handed
  // back the old page anyway. So it is put to the person — across the top of
  // the screen, where it is seen on a phone as well, and not as a line in a
  // log that scrolls away.

  /** The bar, once it is up, so it is not put up twice. */
  let offered = null;

  /**
   * Say the page has moved on, and give a way to catch up with it.
   *
   * `stubborn` when a reload has already been tried and the browser kept the
   * old page: the plain reload is still offered, and the forceful one named.
   */
  function offerReload(stubborn) {
    if (offered) {
      if (stubborn) offered.classList.add("stubborn");
      return;
    }
    const bar = document.createElement("div");
    bar.id = "updated";
    bar.setAttribute("role", "status");
    if (stubborn) bar.classList.add("stubborn");
    const said = document.createElement("span");
    said.className = "updated-text";
    said.textContent = "GOM has been updated.";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "updated-reload";
    button.textContent = "Reload";
    button.title = "Fetch the new version. Open windows come back as they were.";
    button.addEventListener("click", function () {
      // Through the shell, which carries the windows across; a shell from
      // before it could do that reloads plainly.
      if (ctx.reloadNow) ctx.reloadNow();
      else location.reload();
    });
    const hint = document.createElement("span");
    hint.className = "updated-hint";
    hint.textContent = "If this comes back, reload with Ctrl+Shift+R (⌘⇧R on a Mac).";
    bar.append(said, button, hint);
    document.body.appendChild(bar);
    offered = bar;
  }

  // The last message of each kind that shapes what is on screen, kept so that
  // a desktop replacing this one can be handed what this one was looking at
  // and draw it without asking the world for any of it again. The order is the
  // order they are replayed in: who you are, then how you like it, then where
  // you are.
  const CARRIED = ["hello", "prefs", "room", "map", "shortcuts", "notifications"];
  const last = {};

  function receive(message) {
    if (CARRIED.indexOf(message.type) !== -1) last[message.type] = message;
    switch (message.type) {
      case "text":
        write(message.text, undefined, message);
        break;
      case "said_edited":
        saidEdited(message);
        break;
      case "reacted":
        reacted(message);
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
        if (message.zoom) {
          zoomLeast = message.zoom.least;
          zoomMost = message.zoom.most;
        }
        if (message.grid) GRID = message.grid;
        // How big this window is, so the server can work out where something
        // newly arrived belongs. Sent again whenever it changes.
        tellScreen();
        if (message.upload) {
          // Taken from the server rather than assumed, so the size this page
          // shrinks a picture to fit is the size the server will actually take.
          limits.maxBytes = message.upload.max_bytes;
          limits.maxPixels = message.upload.max_pixels;
          limits.largestEdge = message.upload.largest_edge;
          if (message.upload.max_animation_bytes) {
            limits.maxAnimationBytes = message.upload.max_animation_bytes;
          }
        }
        if (message.mail) {
          mailLimits.files = !!message.mail.files;
          mailLimits.maxAttachmentBytes = message.mail.max_attachment_bytes;
          mailLimits.maxAttachments = message.mail.max_attachments;
          mailLimits.maxLetterBytes = message.mail.max_letter_bytes;
        }
        // Whether a face takes a file, which is whether anything on the
        // server is there to check one for viruses.
        transferLimits.enabled = !!(message.transfer && message.transfer.enabled);
        transferLimits.maxBytes = (message.transfer && message.transfer.max_bytes) || 0;
        // Whether a media player can be asked for a copy of what YouTube
        // refuses to play here.
        downloads.enabled = !!(message.download && message.download.enabled);
        // A world that has taken this connection over knows nothing of what
        // it has open, and a board on every bar is drawn only to windows that
        // asked for it — so each open board asks again, and is redrawn whole.
        reaskBoards();
        break;
      case "transfer":
        transferEvent(message);
        break;
      case "room":
        drawRoom(message);
        boardsRoomIs(message.dbref);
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
      case "caption":
        showCaption(message);
        break;
      case "explorer":
        showExplorer(message);
        break;
      case "sound":
        hearSound(message);
        break;
      case "note":
        hearNote(message);
        break;
      case "sound_rights":
        soundRights.set(String(message.dbref), {
          add: !!message.may_add,
          change: !!message.may_change,
        });
        drawSound();
        break;
      case "radio":
        showStations(message);
        break;
      case "download":
        hearOfCopy(message);
        break;
      case "doom":
        showDoom(message);
        break;
      case "doom_sound":
        hearDoom(message);
        break;
      case "mail":
        showMail(message);
        break;
      case "mail_attachment": {
        const upload = mailUploads.get(message.token);
        if (upload) upload.settle(message.state, message.reason);
        break;
      }
      case "mail_arrived":
        // Kept up to date while it is open; the badge takes care of itself.
        if (windows.has(MAIL)) {
          mailAsk("list", { folder: (mailState && mailState.folder) || "inbox" });
        }
        break;
      case "profiles":
        showProfiles(message);
        break;
      case "settings":
        showSettings(message);
        break;
      case "bans":
        showBans(message);
        break;
      case "calendar":
        showCalendar(message);
        break;
      case "board":
        hearBoard(message);
        break;
      case "history":
        drawPersonHistory(message);
        break;
      case "shortcuts":
        drawShortcuts(message.shortcuts);
        break;
      case "notifications":
        showNotifications(message);
        break;
      case "prefs":
        applySavedPrefs(message.ui);
        applyTheme(message.theme);
        applyArrange(message.arrange);
        applyKeys(message.keys);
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
    // What a phone's Desktop section says above the grid.
    const many = (view.things || []).length;
    icons.dataset.where = view.name + " · " + many + (many === 1 ? " thing" : " things");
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

    drawIcons(view.things);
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

  /**
   * Everyone standing here, newest arrival first.
   *
   * As the server sent them. This used to be assembled here — the players
   * picked out of one list, plus the ones the crowd had folded away, sorted by
   * a comparator that also had to agree with the icon column's. A room arrives
   * as two lists now, people and things, because they are drawn in two places.
   */
  function whoIsHere(view) {
    return (view && view.people) || [];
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
    // `name` is taken below, for how long the name is.
    face.dataset.who = entry.name;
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

  // ---- Where things sit, for everybody ----
  //
  // A desktop position used to be yours alone, kept in your own layout. It is
  // the room's now: it lives on the object, arrives with the room, and moving
  // something moves it on every screen in that room. Arranging a room is
  // arranging it for whoever is standing in it, which is the point and also
  // the thing to remember.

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
      const pulled = onGrid(entry.at, entry.size);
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
  // The lattice icons snap to, as the server draws it. Overwritten by the
  // `hello` that arrives before any room does: where a *newly arrived* icon
  // goes is decided there now, and two halves working from two copies of these
  // numbers would put things in two different places. These are what the
  // spacing is before the world has said, and nothing else.
  let GRID = { step: 96, top: 15, left: 20, bottom: 140 };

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

  /**
   * The nearest place on the lattice to where something was dropped.
   *
   * Every icon lands on the grid, whether it was put there by the Arrange menu
   * or by hand. Dropped where the pointer stopped, two icons side by side sat
   * a few pixels out from each other and the desktop looked like a shelf
   * somebody had knocked — and the nudge needed to straighten one was smaller
   * than the drag that starts a move.
   *
   * Clamped to the first slot rather than allowed to go negative: the column
   * of icons starts where it starts, and behind it is the edge of the screen.
   */
  function nearestSlot(x, y) {
    const across = Math.max(0, Math.round((x - GRID.left) / GRID.step));
    const down = Math.max(0, Math.round((y - GRID.top) / GRID.step));
    return {
      x: GRID.left + across * GRID.step,
      y: GRID.top + down * GRID.step,
    };
  }

  /**
   * The space an icon takes up, as a box at a position.
   *
   * Never narrower than the step it snaps to: two icons a grid step apart do
   * not touch, and it is that gap which makes an arrangement look deliberate
   * rather than merely non-overlapping.
   */
  function iconBox(at, size) {
    // Coerced, because a size read back off an element is a string and
    // "64" + 12 is "6412" — a box that would cover the whole desktop.
    const edge = Math.max(GRID.step, (Number(size) || 64) + 12);
    return { x: at.x, y: at.y, w: edge, h: edge };
  }

  function boxesOverlap(a, b) {
    return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
  }

  /**
   * The last slot an icon of this size fits in on this screen.
   *
   * Positions are shared and screens are not: a thing put down at the edge of
   * a wide window is off the side of a narrow one, and an icon nobody can see
   * is an icon nobody can drag back. So the lattice stops a whole step short
   * of the edge rather than an icon being pulled in to sit off it.
   */
  function lastSlot(size) {
    // Coerced, for the same reason as `iconBox`.
    const edge = (Number(size) || 64) + 28;
    return {
      x: GRID.left + Math.max(0, Math.floor((window.innerWidth - edge - GRID.left) / GRID.step)) * GRID.step,
      y: GRID.top + Math.max(0, Math.floor((window.innerHeight - edge - GRID.top) / GRID.step)) * GRID.step,
    };
  }

  /** A position on the lattice, and on this screen. */
  function onGrid(at, size) {
    const slot = nearestSlot(at.x, at.y);
    const last = lastSlot(size);
    return { x: Math.min(slot.x, last.x), y: Math.min(slot.y, last.y) };
  }

  /**
   * The nearest slot to a position that nothing in `taken` covers.
   *
   * Looked for in rings around the slot asked for, so something put down on
   * another icon lands beside it rather than back in the first column.
   * Bounded by the screen: on a desktop with no room left anywhere, it goes
   * where it was asked for, which is the one thing left to do.
   */
  function freeSpotNear(at, size, taken) {
    const want = onGrid(at, size);
    const last = lastSlot(size);
    const free = function (spot) {
      const box = iconBox(spot, size);
      return !taken.some(function (other) {
        return boxesOverlap(box, other);
      });
    };
    if (free(want)) return want;
    const reach = Math.max(last.x - GRID.left, last.y - GRID.top) / GRID.step + 1;
    for (let ring = 1; ring <= reach; ring++) {
      let best = null;
      let nearest = Infinity;
      for (let across = -ring; across <= ring; across++) {
        for (let down = -ring; down <= ring; down++) {
          if (Math.max(Math.abs(across), Math.abs(down)) !== ring) continue;
          const spot = { x: want.x + across * GRID.step, y: want.y + down * GRID.step };
          if (spot.x < GRID.left || spot.y < GRID.top || spot.x > last.x || spot.y > last.y) continue;
          const distance = across * across + down * down;
          if (distance < nearest && free(spot)) {
            best = spot;
            nearest = distance;
          }
        }
      }
      if (best) return best;
    }
    return want;
  }

  /**
   * The space every other icon on the desktop takes up: its own square, where
   * it sits and as big as its picture — the same square the world measures
   * by. Not its name. A long name counted as part of an icon kept the slot
   * beside it empty, and a placed icon is one slot wide whatever it is
   * called, its name wrapping inside it (see `.icon.placed`).
   */
  function spaceTaken(except) {
    const taken = [];
    for (const other of icons.querySelectorAll(".icon")) {
      if (other === except) continue;
      const box = other.getBoundingClientRect();
      if (!box.width && !box.height) continue;
      taken.push(iconBox({ x: box.left, y: box.top }, other.dataset.size));
    }
    // And what is fixed across the top of the screen: the shortcuts and the
    // map. The top row is a row like any other now, and an icon put down on
    // the shortcut bar would be drawn on top of somebody's Messages.
    for (const fixed of document.querySelectorAll("#shortcuts .shortcut, #map")) {
      const box = fixed.getBoundingClientRect();
      if (!box.width && !box.height) continue;
      taken.push({ x: box.left, y: box.top, w: box.width, h: box.height });
    }
    return taken;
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
   * The things in the room, in the order the server put them in.
   *
   * Things only, and already sorted: who is standing here is drawn on the
   * world window's title bar, and which order a room reads in is a preference
   * the server holds and can therefore apply on the way out. The page used to
   * filter the people out of one list and sort what was left.
   */
  function drawIcons(things) {
    lastContents = things || [];
    // Nothing is placed here any more. Where something newly arrived belongs
    // is the room's business and is settled before the room is sent, so an
    // icon arrives with its position rather than being drawn in the column,
    // moved by a message this page sent itself, and drawn again.
    spreadOut(lastContents);
    icons.replaceChildren();
    for (const entry of lastContents) {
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
    for (const entry of entries) {
      if (!entry.at) continue;
      const size = entry.size || 64;
      const at = freeSpotNear(entry.at, size, boxes);
      if (at.x !== entry.at.x || at.y !== entry.at.y) entry.at = { x: at.x, y: at.y };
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
    // Something can be dropped on it and go inside, as on its open window.
    if (entry.folder) cell.dataset.folder = "1";
    // This person may destroy it, as the world worked out.
    if (entry.deletable) cell.dataset.deletable = "1";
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
    // The width of the square it takes on the grid, for when it is placed:
    // its picture is then centred in its own slot, however long its name.
    cell.style.setProperty("--slot", iconBox({ x: 0, y: 0 }, entry.size).w + "px");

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
      const at = onGrid(entry.at, entry.size);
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
      // A finger moving over the grid on a phone is scrolling it, or swiping
      // to the next section, never carrying an icon.
      if (event.button !== 0 || phone) return;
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
        // Measured once it has left the column, which closes up behind it;
        // nothing else moves while it is carried.
        from.taken = spaceTaken(cell);
      }
      event.preventDefault();
      // From slot to slot, never between them, and never onto another icon:
      // what is seen while carrying it is where it will be put down.
      const spot = freeSpotNear(
        { x: event.clientX - from.dx, y: event.clientY - from.dy },
        cell.dataset.size,
        from.taken
      );
      cell.style.left = spot.x + "px";
      cell.style.top = spot.y + "px";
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
      // Told to the room, so it lands in the same place on every screen in it:
      // the slot it is already sitting in, which is on the lattice, on this
      // screen and clear of every other icon. And kept there now, rather than
      // left where it is until the room comes back — which it does not, when
      // a small nudge put it back in the slot it came from.
      const slot = {
        x: parseFloat(cell.style.left) || GRID.left,
        y: parseFloat(cell.style.top) || GRID.top,
      };
      const entry = (lastContents || []).find(function (one) {
        return Number(one.dbref) === Number(dbref);
      });
      if (entry) entry.at = { x: slot.x, y: slot.y };
      reportPlaces([{ dbref: Number(dbref), x: slot.x, y: slot.y }]);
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
      if (event.button !== 0 || phone) return;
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

  /**
   * The order the server is laying this room's things out in.
   *
   * Only so the menu can tick the one in force — the sorting is done before
   * the room is sent. It arrives with the rest of the preferences, and is a
   * choice from a list the server keeps rather than part of the layout blob,
   * which the server stores and never reads.
   */
  let arrange = "default";

  const ARRANGEMENTS = [
    { key: "name", label: "Sort alphabetically" },
    { key: "arrival", label: "Sort by arrival time" },
    { key: "grid", label: "Snap to grid" },
    { key: "default", label: "Default order" },
  ];

  let openMenu = null;
  /** What to run when whatever is open closes. Set beside it, cleared with it. */
  let menuClosed = null;

  function closeMenu() {
    if (!openMenu) return;
    const gone = openMenu;
    const then = menuClosed;
    openMenu = null;
    menuClosed = null;
    // Run while it is still on the page. Once it has been removed,
    // `document.activeElement` is the body, and "did this have the cursor?" is
    // a question that can no longer be answered — which is the question the
    // emoji picker asks to decide whether to give the cursor back.
    if (then) then(gone);
    gone.remove();
  }

  /**
   * Put a floating thing on the page, above everything, inside the viewport.
   *
   * Lifted out of `showMenu` when the emoji picker wanted the same placement
   * and a different set of insides. `lift` is for a panel whose anchor is near
   * the bottom of the screen: it hangs *above* the point it was given rather
   * than below it, which the picker needs because the box it belongs to is the
   * last thing before the bottom edge. Its own size is not known until it is on
   * the page, so the lift happens here rather than at the call.
   */
  function floatAt(node, x, y, lift) {
    // Above everything, and taken from the same counter the windows use rather
    // than guessed at in the stylesheet. A fixed number worked until twenty
    // windows had been opened or raised — after which right-clicking an icon
    // *inside* a window put the menu behind it, which is exactly the case the
    // menu was extended to cover.
    node.style.zIndex = String(++topmost);
    document.body.appendChild(node);
    const box = node.getBoundingClientRect();
    if (lift) {
      x -= box.width;
      y -= box.height + 6;
    }
    // Both ends, not only the far one. `Math.min` alone was enough while every
    // menu opened at a pointer, which is never off the top or the left; a
    // panel placed from an element's corner *minus its own width* can be.
    node.style.left =
      Math.max(6, Math.min(x, window.innerWidth - box.width - 6)) + "px";
    node.style.top =
      Math.max(6, Math.min(y, window.innerHeight - box.height - 6)) + "px";
    openMenu = node;
  }

  function arrangeIcons(how) {
    if (how === "grid") {
      // Positions of its own, so it stays put rather than reflowing.
      if (lastContents) snapToGrid(lastContents);
    } else {
      // Written to the character, the way the theme is: the server sorts the
      // room on the way out, so the order it should use is something it has to
      // know. The room comes back sorted a moment later and redraws itself.
      arrange = how;
      send({ type: "cmd", line: "@set me/ARRANGE=" + how, quiet: true });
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
    // Nothing can climb over it while it is open: a menu closes on the next
    // click anywhere, and raising a window takes a click.
    floatAt(menu, x, y, false);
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
        current: item.key === arrange && item.key !== "grid",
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

  /**
   * Destroy something from its icon, once its owner has said yes.
   *
   * What somebody would type, by number, so there is no doubt which thing it
   * is and every rule `@destroy` keeps is kept: the world asks again whether
   * this person may, does it, and says so in the log. Asked about first,
   * because it cannot be undone.
   */
  function deleteThing(dbref, name, holds) {
    const asked =
      'Delete "' + name + '"? It cannot be brought back.' +
      (holds ? " Whatever is in it is put down where it was." : "");
    if (!confirm(asked)) return;
    send({ type: "cmd", line: "@destroy #" + dbref });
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
      const items = objectMenu(Number(thing.dataset.dbref), thing.dataset.name || "it");
      // A person can be written to, here or not.
      if (thing.classList.contains("icon-player") && me && Number(thing.dataset.dbref) !== me.dbref) {
        const name = thing.dataset.name;
        items.push({
          label: "Send a message",
          run: function () {
            composeMail({ to: name });
          },
        });
      }
      // Only for something this person may destroy, which the world has
      // already said; the world asks again when it is done, all the same.
      if (thing.dataset.deletable === "1") {
        const dbref = Number(thing.dataset.dbref);
        const name = thing.dataset.name || "it";
        const holds = thing.dataset.folder === "1";
        items.push({
          label: "Delete " + name,
          run: function () {
            deleteThing(dbref, name, holds);
          },
        });
      }
      showMenu(event.clientX, event.clientY, items);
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

    // Something somebody said: it can be answered or reacted to, and — the
    // viewer's own, while it can still be changed — edited. Anything else in
    // the log keeps the browser's menu.
    const spoken = event.target.closest("#output > [data-said]");
    if (spoken) {
      event.preventDefault();
      const x = event.clientX;
      const y = event.clientY;
      const items = [
        { label: "Reply", run: function () { armReply(spoken); } },
        { label: "React…", run: function () { offerReactions(spoken, null, x, y); } },
      ];
      if (editable(spoken)) {
        items.push({ label: "Edit", run: function () { editSaid(spoken); } });
      }
      showMenu(x, y, items);
      return;
    }

    // Inside a window or the text log, the browser's own menu is the right
    // one: that is where copy and paste live.
    if (event.target.closest(".detail, #textwindow, #inputbar, #map")) return;
    if (!event.target.closest("#desktop")) return;

    event.preventDefault();
    showMenu(event.clientX, event.clientY, desktopMenu());
  });

  bind(window, "pointerdown", function (event) {
    // `#emoji` as well, because the button that opens the picker is outside
    // the picker. Without it named here the press that opens it is the same
    // press that shuts it again, and the panel never appears at all. The
    // bell for the same reason: its click toggles, and a press that had
    // already shut the list would have the click open it again.
    if (openMenu && !event.target.closest('.menu, #emoji, .shortcut[data-opens="notifications"]')) {
      closeMenu();
    }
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
    // Which window it opens in comes with the attribute. The page used to
    // decide, from its own list of which attributes describe a picture — a
    // list that had to be kept in step with the registry by hand.
    const opens = field.dataset.opens || "value";
    const items = [
      {
        label: "Edit " + name,
        run: function () {
          send({ type: "edit", dbref: dbref, kind: opens, what: name });
        },
      },
    ];
    // Only on a picture, and only on one there is something to look at. The
    // command is what does the work, so a terminal can ask for this too — the
    // menu item is a way of typing it, not a second way of doing it.
    if (opens === "picture" && field.dataset.described) {
      items.push({
        label: "Generate description",
        run: function () {
          send({ type: "cmd", line: "@caption #" + dbref, quiet: true });
          // Said in the window at once, and replaced in the window when the
          // words arrive. Nothing is asked for again and nothing is rebuilt:
          // a window that tore itself down every few seconds while somebody
          // waited was the whole of what was wrong with the first version.
          sayCaptionIsComing(dbref);
        },
      });
    }
    return items;
  }


  /**
   * Whether any window is open on this object.
   *
   * A window's key carries the view it was opened as — `object:picture:7`,
   * `object:properties:7` — and the caller here does not know which of those
   * it is looking at, only which object. Asked by the dbref on the end rather
   * than by building a key, because the alternative is knowing what the server
   * decided to open it as.
   */
  function windowOpenFor(dbref) {
    const tail = ":" + dbref;
    for (const key of windows.keys()) {
      if (typeof key === "string" && key.startsWith("object:") && key.endsWith(tail)) {
        return true;
      }
    }
    return false;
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
    phoneAsked();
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
    maxAnimationBytes: 8 * 1024 * 1024,
  };

  /** A size a person would recognise. */
  function inWords(bytes) {
    // In bytes under a kilobyte, where "0 KB" would say it was empty.
    if (bytes < 1024) return bytes + " bytes";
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
   * Is it a link — which is what a picture dragged out of another web page
   * usually is? Firefox never offers such a picture as a file, and Chrome
   * does not always; unhandled, the browser opens it in a tab of its own.
   */
  function draggingLink(event) {
    const types = event.dataTransfer && event.dataTransfer.types;
    return !!types && Array.prototype.indexOf.call(types, "text/uri-list") !== -1;
  }

  /**
   * The picture a dragged link points at, as a file — or null, with the
   * reason already written, when it cannot be had.
   *
   * Read out of the drop straight away, since a drop's data is gone once the
   * event is over. The `<img>` in the dragged HTML is preferred to the link,
   * because a picture that is itself a link drags the page it leads to as its
   * address. Fetched by the page, so a site that does not share its pictures
   * with other sites cannot be read, and the only honest answer is to say so.
   */
  function pictureFromLink(dataTransfer) {
    const html = dataTransfer.getData("text/html") || "";
    const img = /<img[^>]+src\s*=\s*["']([^"']+)["']/i.exec(html);
    const listed = (dataTransfer.getData("text/uri-list") || "")
      .split(/\r?\n/)
      .filter(function (line) {
        return line && line.charAt(0) !== "#";
      })[0];
    const url = img ? img[1].replace(/&amp;/g, "&") : listed;
    const cannot = function () {
      write(
        "That picture belongs to another website, which will not hand it " +
          "over. Save it to your computer first, then drag the saved file here.",
        "error"
      );
      return null;
    };
    if (!url) return Promise.resolve(cannot());
    return fetch(url, { mode: "cors", credentials: "omit" })
      .then(function (response) {
        if (!response.ok) return null;
        return response.blob();
      })
      .then(function (blob) {
        if (!blob || !blob.type.startsWith("image/")) return cannot();
        const name = decodeURIComponent(url.split(/[?#]/)[0].split("/").pop() || "") || "picture";
        return new File([blob], name, { type: blob.type });
      })
      .catch(cannot);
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
    // A face in the title bar: a file for that person, not a picture for
    // anything. Asked first, because a face is never anything else. Not your
    // own, and not the `+N` chip, which is a crowd and not a person.
    const face = target.closest(".bar-face");
    if (face) {
      if (!transferLimits.enabled) return null;
      if (me && Number(face.dataset.dbref) === me.dbref) return null;
      return face;
    }
    const cell = target.closest(".icon");
    if (cell) return cell;
    // An open window is a target too, so a picture can be dropped on something
    // you are already looking at rather than hunted for in the column again.
    const panel = target.closest(".detail");
    if (panel && panel.dataset.dbref) return panel;
    // The text window: a picture for everybody in the room, on their bells.
    const text = target.closest("#textwindow");
    if (text && room && room.dbref !== undefined) return text;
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
    const files = draggingFiles(event);
    if (!files && !draggingLink(event)) return;
    // A link dropped where you type is a link typed; that is the browser's.
    if (!files && event.target.closest("#inputbar")) return;
    const target = dropTargetAt(event.target);
    if (!target) {
      highlight(null);
      // Not somewhere that takes it — but not a reason for the browser to
      // leave the desktop and open the picture instead.
      event.preventDefault();
      event.dataTransfer.dropEffect = "none";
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
    const files = draggingFiles(event);
    if (!files && !draggingLink(event)) return;
    if (!files && event.target.closest("#inputbar")) return;
    event.preventDefault();
    const target = dropTargetAt(event.target);
    highlight(null);
    if (!target) return;

    const file = files && event.dataTransfer.files[0];
    if (!file) {
      // A picture dragged out of another page: fetched, then sent as if it
      // had been a file all along. Never offered to a person's face — that
      // is for files from your own computer.
      if (target.classList.contains("bar-face")) return;
      pictureFromLink(event.dataTransfer).then(function (made) {
        if (made) delivered(made, target);
      });
      return;
    }
    if (event.dataTransfer.files.length > 1) {
      write("One file at a time. Sending the first.", "error");
    }
    delivered(file, target);
  });

  /** A file dropped on something that takes it, sent where it belongs. */
  function delivered(file, target) {
    if (target.classList.contains("bar-face")) {
      sendTransfer(file, Number(target.dataset.dbref), target);
      return;
    }
    if (target.id === "textwindow") {
      sharePicture(file, target);
      return;
    }
    sendFile(file, Number(target.dataset.dbref), target);
  }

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
    // A GIF is never drawn onto a canvas here: that keeps one frame and
    // throws the rest away. It goes as it is, and the server — which rebuilds
    // it frame by frame anyway — makes it smaller. One too large to send is
    // refused now, with a reason, rather than flattened without one.
    if (file.type === "image/gif" || /\.gif$/i.test(file.name || "")) {
      if (file.size <= limits.maxAnimationBytes) {
        return Promise.resolve({ blob: file, scaled: false, type: "image/gif" });
      }
      return Promise.resolve({
        refused:
          '"' + file.name + '" is ' + inWords(file.size) + ", and the most a GIF may be is " +
          inWords(limits.maxAnimationBytes) + ". Save it smaller or shorter first.",
      });
    }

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
  const SOUND_ENDINGS = ["mp3", "ogg", "oga", "flac", "wav", "m4a"];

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

  // ---- Files sent from one person to another ----
  //
  // Dropped on a face, checked for viruses by the server, and only then
  // offered to the person whose face it was. Everything about who may send
  // what is the server's; this sends the bytes and draws what it is told.

  const transferLimits = { enabled: false, maxBytes: 0 };

  /** Outgoing transfers, by id, for the Sending window. */
  const sending = new Map();
  /** Offers this page said yes to, so their download starts once and here. */
  const accepting = new Set();

  const SENDING = "transfers-out";

  function sendTransfer(file, dbref, face) {
    const to = face.dataset.who || "them";
    if (transferLimits.maxBytes && file.size > transferLimits.maxBytes) {
      showDialog({
        text:
          '"' + file.name + '" is ' + inWords(file.size) + ", and the most that " +
          "can be sent is " + inWords(transferLimits.maxBytes) + ".",
      });
      return;
    }
    face.classList.add("uploading");
    write("Sending " + file.name + " to " + to + "…");
    fetch("/transfer/to/" + dbref + "?name=" + encodeURIComponent(file.name), {
      method: "POST",
      body: file,
      credentials: "same-origin",
      headers: { "Content-Type": "application/octet-stream" },
    })
      .then(function (response) {
        return response.json().then(function (body) {
          return { ok: response.ok, body: body };
        });
      })
      .then(function (result) {
        if (!result.ok) showDialog({ text: result.body.error || "That file was refused." });
      })
      .catch(function () {
        showDialog({ text: '"' + file.name + '" could not be sent.' });
      })
      .finally(function () {
        face.classList.remove("uploading");
      });
  }

  function transferEvent(message) {
    if (message.role === "sender") {
      sending.set(message.id, message);
      drawSending();
    } else {
      drawOffer(message);
    }
  }

  /** Where a file on its way from here has got to, in words. */
  function sentState(t) {
    switch (t.state) {
      case "scanning":
        return "Checking it for viruses…";
      case "offered":
        return "Waiting for " + t.to + " to take it.";
      case "accepted":
        return t.to + " took it.";
      case "declined":
        return t.to + " said no.";
      case "withdrawn":
        return "Taken back.";
      case "infected":
        return "Refused: " + (t.reason || "the virus checker found something") + ".";
      case "failed":
        return "Refused: " + (t.reason || "it could not be checked") + ".";
      case "expired":
        return "Nobody took it in time.";
      default:
        return t.state;
    }
  }

  function drawSending() {
    const made = makeWindow({
      key: SENDING,
      title: "Sending",
      className: "detail-transfer",
      redraw: true,
    });
    const list = document.createElement("ul");
    list.className = "transfer-list";
    sending.forEach(function (t) {
      const row = document.createElement("li");
      row.className = "transfer-row transfer-" + t.state;
      const name = document.createElement("span");
      name.className = "transfer-name";
      name.textContent = t.name + " → " + t.to;
      const state = document.createElement("span");
      state.className = "transfer-state";
      state.textContent = sentState(t);
      row.append(name, state);
      if (t.state === "scanning" || t.state === "offered") {
        const cancel = document.createElement("button");
        cancel.type = "button";
        cancel.className = "transfer-button";
        cancel.textContent = "Take back";
        cancel.addEventListener("click", function () {
          send({ type: "transfer", id: t.id, action: "cancel" });
        });
        row.appendChild(cancel);
      }
      list.appendChild(row);
    });
    made.body.appendChild(list);
  }

  function forgetFinished() {
    sending.forEach(function (t, id) {
      if (["scanning", "offered", "accepted"].indexOf(t.state) === -1) sending.delete(id);
    });
  }

  /** An offer, from the other end, and what became of it. */
  function drawOffer(t) {
    const key = "transfer-" + t.id;
    const live = t.state === "offered" || t.state === "accepted";
    if (!live && !windows.has(key)) return;
    const made = makeWindow({
      key: key,
      title: "A file from " + t.from,
      className: "detail-transfer",
      redraw: true,
    });
    if (live) opening.set(made.key, t);
    else opening.delete(made.key);

    const name = document.createElement("p");
    name.className = "transfer-file";
    name.textContent = t.name;
    const facts = document.createElement("p");
    facts.className = "transfer-facts";
    const until = new Date(t.expires * 1000);
    facts.textContent =
      inWords(t.size) + " · checked for viruses · until " +
      until.toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" });
    made.body.append(name, facts);

    const shown = document.createElement("div");
    shown.className = "transfer-view";
    made.body.appendChild(shown);

    const row = document.createElement("div");
    row.className = "dialog-buttons transfer-buttons";
    made.body.appendChild(row);

    function button(label, primary, then) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = primary ? "dialog-ok" : "transfer-button";
      b.textContent = label;
      b.addEventListener("click", then);
      row.appendChild(b);
      return b;
    }

    if (!live) {
      const said = {
        declined: "You said no to it.",
        withdrawn: t.from + " took it back.",
        expired: "It was not taken in time, and has gone.",
      }[t.state] || "It is no longer on offer.";
      facts.textContent = said;
      button("OK", true, made.close);
      return;
    }

    if (t.view_url) {
      const view = button("View", false, function () {
        view.disabled = true;
        showTransfer(shown, t);
      });
    }
    if (t.state === "offered") {
      button("Decline", false, function () {
        send({ type: "transfer", id: t.id, action: "decline" });
      });
      button("Accept", true, function () {
        accepting.add(t.id);
        send({ type: "transfer", id: t.id, action: "accept" });
      });
      return;
    }
    // Accepted, so there is a file to fetch. Fetched at once only by the page
    // that said yes; one arriving later is offered it again, not handed it.
    if (t.url) {
      if (accepting.delete(t.id)) download(t.url, t.name);
      button("Download again", true, function () {
        download(t.url, t.name);
      });
    }
  }

  /** Look at a sent picture, sound or video inside its offer. */
  function showTransfer(into, t) {
    into.textContent = "";
    const kind = String(t.kind || "").split("/")[0];
    let element;
    if (kind === "image") {
      element = document.createElement("img");
      element.alt = t.name;
    } else if (kind === "audio" || kind === "video") {
      element = document.createElement(kind);
      element.controls = true;
      element.preload = "metadata";
    } else {
      return;
    }
    element.src = t.view_url;
    into.appendChild(element);
  }

  function download(url, name) {
    const link = document.createElement("a");
    link.href = url;
    link.download = name;
    link.rel = "noopener";
    document.body.appendChild(link);
    link.click();
    link.remove();
  }

  /**
   * A picture dropped on the text window, shown to everybody in the room.
   *
   * The same upload as a picture dropped on a thing, asked to be shared
   * instead. The server says so to the room, and puts it on their bells.
   */
  function sharePicture(file, target) {
    if (!file.type.startsWith("image/")) {
      write("Only pictures can be shared with the room.", "error");
      return;
    }
    sendPicture(file, room.dbref, target, true);
  }

  function sendPicture(file, dbref, target, share) {
    if (!file.type.startsWith("image/")) {
      write('"' + file.name + '" is not a picture.', "error");
      return;
    }

    const name = target.dataset.name || "it";
    if (!share) write("Sending " + file.name + "…");
    if (target.classList) target.classList.add("uploading");

    shrinkToFit(file)
      .catch(function () {
        // Unreadable here — a format the browser does not know, say. Send it
        // as it came and let the server have its own opinion.
        return { blob: file, scaled: false };
      })
      .then(function (made) {
        if (made.refused) {
          write(made.refused, "error");
          return null;
        }
        if (made.scaled) {
          write(
            '"' + file.name + '" was larger than ' + inWords(limits.maxBytes) +
              ", so it was scaled down to " + made.width + " pixels wide " +
              "before sending."
          );
        }
        return fetch("/upload/" + dbref + (share ? "?as=share" : ""), {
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
        if (!response) return null;
        return response.json().then(function (body) {
          return { ok: response.ok, body: body };
        });
      })
      .then(function (result) {
        if (!result) return;
        if (!result.ok) {
          write(result.body.error || "That picture was refused.", "error");
          return;
        }
        // Shared: the server has already said so, in the room's own words.
        if (result.body.shared) {
          if (result.body.state === "pending") {
            write("It is blurred for everyone until an administrator approves it.");
          }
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

  /** How tall the map was when the window was last measured against it. */
  let mapWasTall = -1;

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
    const zoomButton = function (mark, step, title, room) {
      const zoom = document.createElement("button");
      zoom.type = "button";
      zoom.className = "map-zoom";
      zoom.textContent = mark;
      zoom.title = title;
      zoom.setAttribute("aria-label", title);
      const wanted = view.radius + step;
      // Nothing beyond the ends. A control that is there and refuses is a
      // control that has to be explained. How far a map goes is the world's
      // number, and the map says whether there is any left rather than making
      // the page keep both ends of the range to compare against.
      zoom.disabled = !room;
      zoom.addEventListener("click", function () {
        send({ type: "map_zoom", radius: wanted });
      });
      return zoom;
    };

    heading.appendChild(zoomButton("\u2212", 1, "Show more, smaller", view.can_further));
    heading.appendChild(label);
    heading.appendChild(zoomButton("+", -1, "Show less, larger", view.can_closer));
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
    // A pinned window nobody has resized is as tall as the room left under
    // the map, so where the map ends is part of that answer — and the map is
    // only this tall once it has been drawn.
    //
    // Which is why the text window changed size whenever the desktop was
    // replaced. A swap empties the map and then replays what the page was
    // last told, in the order that list happens to be written: the saved
    // layout before the map. So the height was worked out against an empty
    // corner, came out taller than it should be, and nothing measured it
    // again — on a first load the server sends the map before the layout, so
    // the same ordering had never shown.
    //
    // Only when the map's own height has moved, because that is the only
    // thing here the window is measured against, and this runs on every step
    // anybody takes.
    const tall = Math.round(mapPanel.getBoundingClientRect().height);
    if (tall !== mapWasTall) {
      mapWasTall = tall;
      applyGeometry();
    }
  }

  bind(mapPanel, "click", function (event) {
    const button = event.target.closest(".map-go");
    if (!button) return;
    send({ type: "cmd", line: button.dataset.dir });
  });

  // Double-clicking a room on the map walks you there.
  //
  // It used to open the room, which is what double-clicking does everywhere
  // else on this desktop — but a map is not a list of things, it is a picture
  // of where you are, and the thing you want from a place you can see is to
  // go to it. Opening one is still a right-click away, on the same menu every
  // object has, and that is also how a room gets a background picture.
  //
  // The walking is the server's: `goto` works out the way before anybody
  // moves, and refuses rather than getting halfway. The page only asks.
  bind(mapPanel, "dblclick", function (event) {
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    walkTo(Number(square.dataset.dbref));
  });

  bind(mapPanel, "keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    const square = event.target.closest(".map-cell");
    if (!square || !square.dataset.dbref) return;
    event.preventDefault();
    walkTo(Number(square.dataset.dbref));
  });

  /** Ask to be walked to a room. */
  function walkTo(dbref) {
    // Out loud, like the arrow buttons beside it and like typing `north`.
    //
    // It used to go `quiet`, which hushes everything a command says to the
    // person who sent it — right for a line the page sends on its own behalf,
    // such as saving a field, and wrong for this, because arriving somewhere
    // shows you where you are and that is the one thing that was being thrown
    // away. Walking across the map moved the map and said nothing, while the
    // arrow above it described the room. The refusals come back the same way
    // too: "You do not know the way there." belongs where "You cannot go that
    // way." already was.
    send({ type: "cmd", line: "goto #" + dbref });
  }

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
        frame.zoom = clamp(frame.zoom - event.deltaY / 10, zoomLeast, zoomMost);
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
    slider.min = zoomLeast;
    slider.max = zoomMost;
    slider.setAttribute("aria-label", "Zoom");
    slider.addEventListener("input", function () {
      frame.zoom = clamp(slider.value, zoomLeast, zoomMost);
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

  /**
   * A description a machine wrote, and the two answers to it.
   *
   * Paragraphs rather than one block of text: what comes back is prose with
   * blank lines in it, and running that together would make it read worse than
   * it is. Both buttons send the command that does the work, so a terminal has
   * the same two answers by typing them.
   */
  function captionDraft(dbref, said) {
    const block = document.createElement("div");
    block.className = "detail-caption";

    const what = document.createElement("p");
    what.className = "detail-caption-what";
    what.textContent = "Written from the picture:";
    block.appendChild(what);

    for (const paragraph of said.split(/\n\s*\n/)) {
      const text = paragraph.trim();
      if (!text) continue;
      const line = document.createElement("p");
      line.className = "detail-caption-text";
      line.textContent = text;
      block.appendChild(line);
    }

    const answers = document.createElement("div");
    answers.className = "detail-caption-answers";
    const answer = function (label, verb, className) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = className;
      button.textContent = label;
      bind(button, "click", function () {
        send({ type: "cmd", line: "@caption #" + dbref + "=" + verb, quiet: true });
        // Straight back for the window, the way saving an attribute already
        // does: what is drawn next should be what the world actually did.
        after(120, function () {
          send({ type: "open", dbref: dbref });
        });
      });
      return button;
    };
    answers.appendChild(answer("Use this", "accept", "panel-button"));
    answers.appendChild(answer("Discard", "discard", "panel-button panel-cancel"));
    block.appendChild(answers);
    return block;
  }

  /** Every open window's place for a description of this object. */
  function captionSlots(dbref) {
    return document.querySelectorAll('[data-caption-for="' + Number(dbref) + '"]');
  }

  /** Say one is being written, where the answer will appear. */
  function sayCaptionIsComing(dbref) {
    for (const slot of captionSlots(dbref)) {
      slot.replaceChildren();
      const waiting = document.createElement("p");
      waiting.className = "detail-caption-waiting";
      waiting.textContent = "Looking at the picture\u2026";
      slot.appendChild(waiting);
    }
  }

  /**
   * A description has been written, or has failed to be.
   *
   * Put into the window that is already open rather than arriving as a new
   * one. Empty text means it did not work — the reason went to the log — and
   * clears the waiting line, which would otherwise sit there for ever.
   */
  function showCaption(message) {
    const dbref = Number(message.dbref);
    const said = message.text || "";
    for (const slot of captionSlots(dbref)) {
      slot.replaceChildren();
      if (said) slot.appendChild(captionDraft(dbref, said));
    }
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
      if (entry.folder) button.dataset.folder = "1";
      if (entry.deletable) button.dataset.deletable = "1";
      // The bell: one click opens its list, rather than two opening a window.
      if (entry.opens) button.dataset.opens = entry.opens;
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
      // How many are waiting, on Messages. Read aloud with the name.
      if (entry.badge) {
        const badge = document.createElement("span");
        badge.className = "shortcut-badge";
        badge.textContent = entry.badge > 99 ? "99+" : String(entry.badge);
        art.appendChild(badge);
        button.title =
          entry.name + " — " + entry.badge + (entry.opens ? " new" : " unread");
        button.setAttribute("aria-label", button.title);
      }
      if (entry.opens === "notifications") {
        button.setAttribute("aria-haspopup", "dialog");
        button.setAttribute("aria-expanded", bellOpen() ? "true" : "false");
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
    if (!button || button.dataset.opens) return;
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
    if (button.dataset.opens === "notifications") toggleNotifications();
    else openOrClose(Number(button.dataset.dbref));
  });

  // And a single click does nothing, said out loud rather than by omission:
  // a `<button>` fires on click by default and on Enter *and Space*, so both
  // have to be stopped or the bar keeps its old behaviour underneath the new
  // one.
  //
  // Except the bell, which is not a window but a list, and opens the way every
  // notification list does: on one click. `detail` is how many clicks this is
  // in a row, so the second half of a double-click does not shut what the
  // first half opened. Space arrives here too, with a `detail` of 0.
  bind(shortcutBar, "click", function (event) {
    const button = event.target.closest(".shortcut");
    if (!button) return;
    event.preventDefault();
    if (button.dataset.opens === "notifications" && event.detail < 2) {
      toggleNotifications();
    }
  });

  // ---- The bell ----
  //
  // What is waiting: unread letters and news not yet opened, worked out by the
  // server for each person and sent whenever it changes. The count is on the
  // bell; a click on it opens this list under it, and a click on a row opens
  // that thing and takes the row away. The server's next list is the truth —
  // the row goes at once only so that nobody waits to see their click work.

  let notices = { count: 0, items: [] };

  function bellOpen() {
    return !!openMenu && openMenu.classList.contains("notify-bubble");
  }

  function bellButton() {
    return shortcutBar.querySelector('.shortcut[data-opens="notifications"]');
  }

  function showNotifications(message) {
    notices = { count: message.count || 0, items: message.items || [] };
    phoneCount(notices.count);
    if (bellOpen()) {
      openMenu.draw();
      placeBubble(openMenu);
    } else if (message.show) {
      toggleNotifications();
    }
  }

  /** Open the list, or shut it if it is open. */
  function toggleNotifications() {
    if (bellOpen()) {
      closeMenu();
      return;
    }
    closeMenu();
    const panel = buildNotifications();
    const bell = bellButton();
    if (bell) bell.setAttribute("aria-expanded", "true");
    menuClosed = function (gone) {
      const now = bellButton();
      if (now) now.setAttribute("aria-expanded", "false");
      // Back to the bell, if the list had the cursor — somebody who opened it
      // from the keyboard should not be left nowhere.
      if (now && gone.contains(document.activeElement)) now.focus();
    };
    // Filled before it is placed, since placing it measures it.
    panel.draw();
    placeBubble(panel);
  }

  function buildNotifications() {
    const panel = document.createElement("div");
    panel.className = "menu notify-bubble";
    panel.setAttribute("role", "dialog");
    panel.setAttribute("aria-label", "Notifications");
    const head = document.createElement("div");
    head.className = "notify-head";
    const heading = document.createElement("span");
    heading.textContent = "Notifications";
    // An ×, like every window has. A press outside or Escape also shuts it,
    // but a list that looks like a window is expected to close like one.
    const shut = document.createElement("button");
    shut.type = "button";
    // Its own class rather than a window's close button: some themes draw
    // that as a coloured dot, and this is meant to read as an ×.
    shut.className = "notify-close";
    shut.title = "Close";
    shut.setAttribute("aria-label", "Close notifications");
    shut.textContent = "×";
    shut.addEventListener("click", function () {
      closeMenu();
    });
    head.append(heading, shut);
    const list = document.createElement("div");
    list.className = "notify-list";
    const nub = document.createElement("span");
    nub.className = "notify-nub";
    panel.append(nub, head, list);
    panel.nub = nub;

    panel.draw = function () {
      list.replaceChildren();
      if (!notices.items.length) {
        const empty = document.createElement("p");
        empty.className = "notify-empty";
        empty.textContent = "Nothing new";
        list.appendChild(empty);
        return;
      }
      for (const item of notices.items) list.appendChild(noticeRow(item, panel));
      const more = notices.count - notices.items.length;
      if (more > 0) {
        const rest = document.createElement("p");
        rest.className = "notify-empty";
        rest.textContent = "and " + more + " more";
        list.appendChild(rest);
      }
    };
    return panel;
  }

  function noticeRow(item, panel) {
    const row = document.createElement("button");
    row.type = "button";
    row.className = "notify-item notify-" + item.kind;

    const art = document.createElement("span");
    art.className = "notify-art";
    art.setAttribute("aria-hidden", "true");
    if ((item.kind === "news" || item.kind === "picture") && item.icon) {
      paint(art, item.icon);
      art.classList.add("has-image");
    } else {
      art.textContent =
        item.kind === "mail" ? "✉" : item.kind === "event" ? "📅" : initial(item.title || "?");
    }

    const words = document.createElement("span");
    words.className = "notify-words";
    const what = document.createElement("strong");
    what.className = "notify-title";
    what.textContent =
      item.kind === "mail"
        ? item.subject || "(no subject)"
        : item.kind === "picture"
          ? "Picture from " + (item.from || "somebody")
          : item.title;
    const meta = document.createElement("span");
    meta.className = "notify-meta";
    meta.textContent =
      item.kind === "picture"
        ? (item.where ? "In " + item.where : "Shared") +
          (item.at ? " · " + mailWhen(item.at) : "")
        : item.kind === "event"
          ? (item.calendar === "global" ? "Everybody's" : "Yours") +
            (item.where ? ", " + item.where : "") +
            (item.at ? " · " + eventWhen(item.at) : "")
          : (item.kind === "mail" ? "Message from " : "News from ") +
            (item.from || "somebody") +
            (item.at ? " · " + mailWhen(item.at) : "");
    words.append(what, meta);
    row.append(art, words);

    // An event stays on the bell while it is due, so it can be looked at
    // again; opening the Calendar is what stops it counting.
    if (item.kind === "event") {
      if (!item.seen) row.classList.add("unseen");
      row.addEventListener("click", function () {
        if (!item.seen) {
          item.seen = true;
          row.classList.remove("unseen");
          notices = { count: Math.max(0, notices.count - 1), items: notices.items };
          bellBadge(notices.count);
        }
        phoneAsked();
        send({ type: "open", dbref: item.dbref });
      });
      return row;
    }

    // A shared picture stays on the bell until the people it was shown to
    // have all gone, so opening it does not take it away. A double-click
    // opens it, like a picture anywhere else; Enter does too.
    if (item.kind === "picture") {
      if (!item.seen) row.classList.add("unseen");
      row.title = "Double-click to see it larger";
      const open = function () {
        if (!item.seen) {
          item.seen = true;
          row.classList.remove("unseen");
          notices = { count: Math.max(0, notices.count - 1), items: notices.items };
          bellBadge(notices.count);
        }
        watchFor = item.dbref;
        phoneAsked();
        send({ type: "open", dbref: item.dbref });
      };
      row.addEventListener("dblclick", open);
      row.addEventListener("click", function (event) {
        if (event.detail === 0) open();
      });
      return row;
    }

    row.addEventListener("click", function () {
      notices = {
        count: Math.max(0, notices.count - 1),
        items: notices.items.filter(function (other) {
          return other !== item;
        }),
      };
      bellBadge(notices.count);
      panel.draw();
      placeBubble(panel);
      if (item.kind === "mail") {
        mailAsk("read", { folder: "inbox", id: item.id });
      } else {
        watchFor = item.dbref;
        phoneAsked();
        send({ type: "open", dbref: item.dbref });
      }
    });
    return row;
  }

  /** The count on the bell, changed here before the server says so. */
  function bellBadge(count) {
    phoneCount(count);
    const bell = bellButton();
    if (!bell) return;
    const art = bell.querySelector(".shortcut-art");
    let badge = bell.querySelector(".shortcut-badge");
    const name = bell.dataset.name;
    if (!count) {
      if (badge) badge.remove();
      bell.title = name;
      bell.removeAttribute("aria-label");
      return;
    }
    if (!badge) {
      badge = document.createElement("span");
      badge.className = "shortcut-badge";
      art.appendChild(badge);
    }
    badge.textContent = count > 99 ? "99+" : String(count);
    bell.title = name + " — " + count + " new";
    bell.setAttribute("aria-label", bell.title);
  }

  /**
   * Under the bell, its right edge with the bell's, and a nub pointing up at
   * it — or above it, pointing down, if the bar has been put where there is
   * no room below. Anywhere on the screen, always: at phone width the bar and
   * the icon column share the top.
   */
  function placeBubble(panel) {
    // On a phone the list is a sheet over the Applications section.
    if (phone) {
      phoneSheet(panel);
      return;
    }
    const bell = bellButton();
    // Measured where it will be shown, since that is what decides its size.
    floatAt(panel, 0, 0);
    const size = panel.getBoundingClientRect();
    if (!bell || !bell.getClientRects().length) {
      // Double-clicked from somewhere without a bell on the bar.
      panel.classList.remove("notify-above", "notify-below");
      floatAt(panel, (window.innerWidth - size.width) / 2, 60);
      panel.nub.hidden = true;
      return;
    }
    const box = bell.getBoundingClientRect();
    const room = window.innerHeight - box.bottom;
    const above = room < size.height + 14 && box.top > room;
    panel.classList.toggle("notify-above", above);
    panel.classList.toggle("notify-below", !above);
    floatAt(
      panel,
      box.right - size.width,
      above ? box.top - size.height - 10 : box.bottom + 10
    );
    const left = parseFloat(panel.style.left) || 0;
    const nub = Math.max(14, Math.min(size.width - 14, box.left + box.width / 2 - left));
    panel.nub.hidden = false;
    panel.nub.style.left = nub + "px";
  }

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

    // A window being *redrawn* keeps its frame.
    //
    // A script that changes one thing about its panel says so by describing
    // the whole panel again and showing it, because that is the only way
    // GOMTalk has of saying anything about a window. Rebuilding the frame for
    // that meant the element was removed and made again — which replays
    // `window-in`, the fade and scale every window opens with. Pressing a key
    // on the calculator made the calculator disappear and come back, sixteen
    // times a sum.
    //
    // So the frame stays and only the inside is replaced: no animation, no
    // new z-index, nothing to re-place, and whatever the window was —
    // minimised, filled, dragged into a corner — it still is.
    //
    // Deliberately not raised. A redraw is not an opening, and a board that
    // jumped over the window in front of it every time somebody moved would
    // be worse than one that stayed where it was put.
    if (existing && options.redraw) {
      const body = existing.querySelector(".detail-body");
      const title = existing.querySelector(".detail-title");
      if (body && title) {
        body.textContent = "";
        title.textContent = options.title;
        return {
          panel: existing,
          body: body,
          key: key,
          close: function () {
            closeWindow(key);
          },
        };
      }
      // No body to fill: not a window this can be done to, so it is rebuilt
      // below like any other.
    }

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
      // On a narrow screen, against the edge. 120 in is room for the icon
      // column on a desktop; on a phone it pushed the right half of a window
      // off the screen before anybody had touched it.
      panel.style.left = (window.innerWidth < 720 ? 8 : 120 + offset) + "px";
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
    phoneTagWindow(panel);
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
    // Shutting the game's window is an answer too: no more pictures, and a
    // player gives up their seat. Not said for a game that has already ended.
    if (key === DOOM && doomState && doomState.running) {
      doomLetGo();
      doomSend("close");
    }
    if (key === DOOM) {
      for (const number of Array.from(doomChannels.keys())) doomSilence(number);
    }
    // A board on every bar is drawn to whoever has it open, so a window put
    // away says so rather than going on being sent every stroke.
    if (key.startsWith("object:board:")) {
      const dbref = Number(key.slice("object:board:".length));
      boards.delete(dbref);
      send({ type: "board", dbref: dbref, action: "close" });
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
    // What has finished goes with the window that showed it: it has been seen.
    if (key === SENDING) forgetFinished();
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
    // And Server Settings, which belongs to no object: it is the server's.
    if (kind === "settings") {
      askSettings();
      return;
    }
    // Likewise the banned-addresses table.
    if (kind === "bans") {
      askBans();
      return;
    }
    // And the Calendar, which is drawn from what the viewer may see.
    if (kind === "calendar") {
      askCalendar();
      return;
    }
    // Properties asked for again because the page changed what is in them
    // are drawn again inside the same frame, scrolled where they were.
    const redrawn = kind === "properties" && propertiesRedrawn.delete(String(view.dbref));
    const kept = windows.get("object:" + kind + ":" + view.dbref);
    const keptBody = redrawn && kept ? kept.querySelector(".detail-body") : null;
    const scrolled = keptBody ? keptBody.scrollTop : 0;
    const made = makeWindow({
      redraw: redrawn,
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
      // A media window takes its size from whatever is playing in it, and a
      // note from what is written on it, so a size remembered from last time
      // is not worth bringing back — a list that has grown since would open
      // too small to show it.
      fitsContent: kind === "sound" || kind === "note",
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
          image.setAttribute("aria-label", pictureLabel(view));
          // The same right-click the portrait answers. This window is where
          // somebody looking at a picture actually is, so it is the first place
          // they try to ask for anything about it — and until this was here
          // the browser's own menu came up instead.
          image.dataset.dbref = view.dbref;
          image.dataset.attribute = view.picture_attr || "PICTURE";
          image.dataset.opens = "picture";
          if (view.describable) image.dataset.described = "1";
          if (view.mine) {
            image.dataset.editable = "1";
            image.title = "Right-click to adjust the zoom and centring, or to \
have a description written";
          }
          showWhole(image, view.picture);
          sizeToPicture(image, view.picture);
          made.body.appendChild(image);
          // Where a description lands if one is asked for from here. Empty it
          // draws as nothing at all, so the window is still a picture and
          // nothing else until there is something to decide about — and
          // without it the menu item above would be a gesture with no answer
          // anywhere near where it was made.
          const waiting = document.createElement("div");
          waiting.className = "detail-caption-slot";
          waiting.dataset.captionFor = view.dbref;
          if (view.caption) waiting.appendChild(captionDraft(view.dbref, view.caption));
          made.body.appendChild(waiting);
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

      case "note": {
        const wrap = page(view);
        made.body.appendChild(wrap);
        // Now it has a title bar to put the checkmark toggle on.
        const state = noteState.get(wrap);
        if (state && state.note) drawTicksToggle(wrap, state.note);
        break;
      }

      case "board": {
        // Put away for everybody while this page was still asking to open
        // it: it does not open after all.
        if (boardsDropped.delete(view.dbref)) {
          boardsFollowed.delete(view.dbref);
          made.close();
          break;
        }
        made.body.appendChild(boardPanel(view));
        // The drawing is the server's; the window asks for it whole and
        // draws whatever comes back, as the jukebox does. Opening it puts it
        // up for everybody here; a window opened because somebody else put it
        // up, or put back by a desktop being swapped in, only asks.
        const following = boardsFollowed.delete(view.dbref) || restoring;
        send({ type: "board", dbref: view.dbref, action: following ? "ask" : "open" });
        break;
      }

      default:
        made.body.appendChild(describe(view));
    }
    if (keptBody) made.body.scrollTop = scrolled;
  }

  // ---- The live board ----
  //
  // A canvas everybody in the room draws on — or everybody anywhere, for one
  // in the master room, on every bar. The drawing is the server's — a list
  // of strokes — and this window is a view of it that also sends what
  // the hand is doing: the finished stroke, to be kept, and now and then the
  // stroke so far, marked live, so the others see it move. Nothing drawn here
  // is added to the drawing until the server sends it back, so every window
  // holds the strokes in the same order and an undo by number means the same
  // stroke everywhere.

  const BOARD_COLOURS = ["#1b1b1b", "#d1352b", "#e8912d", "#e9c82a", "#3f9d4a", "#2f76d2", "#7b4fc4", "#8a8a8a"];
  const BOARD_ERASER = 8;
  const BOARD_PAPER = "#ffffff";
  const BOARD_WIDTHS = [2, 5, 12];
  /** What the hand does: draw freely, or draw a straight line. */
  const BOARD_TOOLS = [
    { name: "pen", title: "Pen: draw freely", path: "M2 12c2-5 4-7 5.5-5s1 5 3 4 2-5 3.5-7" },
    { name: "line", title: "Line: drag from one end to the other", path: "M2.5 13.5 13.5 2.5" },
  ];
  /** How often, at most, a stroke still being drawn is sent on. */
  const BOARD_LIVE_MS = 125;
  /** The most points one stroke carries; past it, another begins. */
  const BOARD_MOST_POINTS = 500;
  /** How long somebody else's hand in motion is shown without news of it. */
  const BOARD_LIVE_FOR = 3000;
  /** Open boards by dbref. */
  const boards = new Map();
  /**
   * Boards somebody else put up for everybody, which this page has asked to
   * open and not yet been given. Opened that way, a board asks for its
   * drawing without putting it up for anybody in turn.
   */
  const boardsFollowed = new Set();
  /** Of those, the ones put away again before they arrived. */
  const boardsDropped = new Set();

  function boardPanel(view) {
    const wrap = document.createElement("div");
    wrap.className = "board";
    wrap.dataset.name = view.name || "the board";
    const tools = document.createElement("div");
    tools.className = "board-tools";
    const canvas = document.createElement("canvas");
    canvas.className = "board-canvas";
    canvas.width = 1000;
    canvas.height = 700;
    canvas.setAttribute("role", "img");
    canvas.setAttribute("aria-label", "A drawing everybody here can add to");
    const gone = document.createElement("div");
    gone.className = "board-gone";
    gone.textContent = "You have left the room.";
    wrap.append(tools, canvas, gone);
    const state = {
      dbref: view.dbref,
      room: null,
      /** In the master room: on every bar, and drawn on from anywhere. */
      everywhere: false,
      wrap: wrap,
      canvas: canvas,
      ctx: canvas.getContext("2d"),
      tools: tools,
      strokes: [],
      /** Hands in motion, by who, each with when it was last heard of. */
      live: new Map(),
      colour: 0,
      width: 1,
      /** "pen", which follows the hand, or "line", from where it went down to where it is. */
      tool: "pen",
      mayDraw: false,
      mayClear: false,
      maySave: false,
      drawing: null,
      /** The stroke being drawn is a line. */
      lining: false,
      sentAt: 0,
      /** A redraw is asked for and not yet done. */
      redrawing: false,
    };
    boards.set(view.dbref, state);
    drawBoardTools(state);
    bindBoardPointer(state);
    redrawBoard(state);
    return wrap;
  }

  function boardKey(label, title, run) {
    const key = document.createElement("button");
    key.type = "button";
    key.className = "board-key";
    key.textContent = label;
    key.title = title;
    key.addEventListener("click", run);
    return key;
  }

  function drawBoardTools(state) {
    const tools = state.tools;
    tools.textContent = "";
    if (!state.mayDraw) {
      const note = document.createElement("span");
      note.className = "board-note";
      note.textContent = state.room === null ? "" : "You can look, not draw.";
      tools.appendChild(note);
    } else {
      for (let i = 0; i < BOARD_COLOURS.length; i++) {
        const swatch = document.createElement("button");
        swatch.type = "button";
        swatch.className = "board-swatch" + (state.colour === i ? " on" : "");
        swatch.style.background = BOARD_COLOURS[i];
        swatch.title = "Colour " + (i + 1);
        swatch.setAttribute("aria-label", swatch.title);
        swatch.addEventListener("click", function () {
          state.colour = i;
          drawBoardTools(state);
        });
        tools.appendChild(swatch);
      }
      const eraser = document.createElement("button");
      eraser.type = "button";
      eraser.className = "board-swatch board-eraser" + (state.colour === BOARD_ERASER ? " on" : "");
      eraser.title = "Eraser";
      eraser.setAttribute("aria-label", "Eraser");
      eraser.addEventListener("click", function () {
        state.colour = BOARD_ERASER;
        drawBoardTools(state);
      });
      tools.appendChild(eraser);
      BOARD_TOOLS.forEach(function (tool) {
        const pick = document.createElement("button");
        pick.type = "button";
        pick.className = "board-tool" + (state.tool === tool.name ? " on" : "");
        pick.title = tool.title;
        pick.setAttribute("aria-label", tool.title);
        pick.setAttribute("aria-pressed", state.tool === tool.name ? "true" : "false");
        pick.appendChild(boardToolGlyph(tool.path));
        pick.addEventListener("click", function () {
          state.tool = tool.name;
          drawBoardTools(state);
        });
        tools.appendChild(pick);
      });
      BOARD_WIDTHS.forEach(function (width, i) {
        const pick = document.createElement("button");
        pick.type = "button";
        pick.className = "board-width board-width-" + i + (state.width === i ? " on" : "");
        pick.title = ["Thin", "Medium", "Thick"][i];
        pick.setAttribute("aria-label", pick.title);
        pick.addEventListener("click", function () {
          state.width = i;
          drawBoardTools(state);
        });
        tools.appendChild(pick);
      });
      tools.appendChild(boardKey("Undo", "Take back your last stroke", function () {
        send({ type: "board", dbref: state.dbref, action: "undo" });
      }));
    }
    if (state.mayClear) {
      tools.appendChild(boardKey("Erase", "Erase the whole board, for everybody", function () {
        if (!confirm("Erase the whole board? Everybody loses what is drawn.")) return;
        send({ type: "board", dbref: state.dbref, action: "clear" });
      }));
    }
    if (state.maySave) {
      tools.appendChild(boardKey("Save as picture", "Make the drawing the board's picture", function () {
        saveBoard(state);
      }));
    }
  }

  /** A tool's picture on its button, drawn as the pin is. */
  function boardToolGlyph(d) {
    const NS = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("focusable", "false");
    const path = document.createElementNS(NS, "path");
    path.setAttribute("d", d);
    svg.appendChild(path);
    return svg;
  }

  /** Where the pointer is, in the board's own units. */
  function boardPoint(state, event) {
    const box = state.canvas.getBoundingClientRect();
    return [
      Math.round((event.clientX - box.left) * state.canvas.width / box.width),
      Math.round((event.clientY - box.top) * state.canvas.height / box.height),
    ];
  }

  function bindBoardPointer(state) {
    const canvas = state.canvas;
    canvas.addEventListener("pointerdown", function (event) {
      if (event.button !== 0 || !state.mayDraw || state.wrap.classList.contains("board-away")) return;
      event.preventDefault();
      canvas.setPointerCapture(event.pointerId);
      const at = boardPoint(state, event);
      state.drawing = { c: state.colour, w: BOARD_WIDTHS[state.width], p: [at[0], at[1]] };
      // A line is its two ends, the far one wherever the hand is now.
      state.lining = state.tool === "line";
      if (state.lining) state.drawing.p.push(at[0], at[1]);
      state.sentAt = 0;
      // Shown at once, so a tap is a dot before the hand moves or lifts.
      drawStroke(state, state.drawing);
    });
    canvas.addEventListener("pointermove", function (event) {
      const stroke = state.drawing;
      if (!stroke) return;
      const at = boardPoint(state, event);
      const n = stroke.p.length;
      if (stroke.p[n - 2] === at[0] && stroke.p[n - 1] === at[1]) return;
      if (state.lining) {
        // The line moves, so what was under where it lay is drawn again.
        stroke.p[2] = at[0];
        stroke.p[3] = at[1];
        redrawBoardSoon(state);
      } else {
        stroke.p.push(at[0], at[1]);
        drawSegment(state, stroke, n - 2);
        if (stroke.p.length / 2 >= BOARD_MOST_POINTS) {
          finishStroke(state);
          state.drawing = { c: stroke.c, w: stroke.w, p: [at[0], at[1]] };
          return;
        }
      }
      // The hand so far, for the others — held to a few times a second,
      // because the finished stroke is what counts and this is only motion.
      const now = Date.now();
      if (now - state.sentAt >= BOARD_LIVE_MS) {
        state.sentAt = now;
        send({ type: "board", dbref: state.dbref, action: "partial", stroke: stroke });
      }
    });
    const up = function (event) {
      if (!state.drawing) return;
      if (canvas.hasPointerCapture && canvas.hasPointerCapture(event.pointerId)) {
        canvas.releasePointerCapture(event.pointerId);
      }
      finishStroke(state);
      state.drawing = null;
    };
    canvas.addEventListener("pointerup", up);
    canvas.addEventListener("pointercancel", up);
  }

  /** Send the stroke, and keep showing it until the server sends it back. */
  function finishStroke(state) {
    const stroke = state.drawing;
    if (!stroke) return;
    // A tap is a dot: the same point twice, which a round cap draws.
    if (stroke.p.length < 4) stroke.p.push(stroke.p[0], stroke.p[1]);
    state.live.set("me", { stroke: stroke, at: Date.now() });
    send({ type: "board", dbref: state.dbref, action: "stroke", stroke: stroke });
  }

  function boardInk(state, stroke) {
    const ctx = state.ctx;
    ctx.strokeStyle = stroke.c === BOARD_ERASER ? BOARD_PAPER : BOARD_COLOURS[stroke.c] || BOARD_COLOURS[0];
    ctx.lineWidth = stroke.w;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
  }

  function drawStroke(state, stroke) {
    const p = stroke.p;
    if (!Array.isArray(p) || p.length < 2) return;
    const ctx = state.ctx;
    boardInk(state, stroke);
    // A tap is a dot, drawn as one: a line of no length is not something
    // every browser puts a cap on.
    if (p.length === 2 || (p.length === 4 && p[0] === p[2] && p[1] === p[3])) {
      ctx.fillStyle = ctx.strokeStyle;
      ctx.beginPath();
      ctx.arc(p[0], p[1], stroke.w / 2, 0, Math.PI * 2);
      ctx.fill();
      return;
    }
    ctx.beginPath();
    ctx.moveTo(p[0], p[1]);
    if (p.length === 2) ctx.lineTo(p[0], p[1]);
    for (let i = 2; i < p.length; i += 2) ctx.lineTo(p[i], p[i + 1]);
    ctx.stroke();
  }

  function drawSegment(state, stroke, from) {
    const p = stroke.p;
    const ctx = state.ctx;
    boardInk(state, stroke);
    ctx.beginPath();
    ctx.moveTo(p[from], p[from + 1]);
    ctx.lineTo(p[from + 2], p[from + 3]);
    ctx.stroke();
  }

  function redrawBoard(state) {
    const ctx = state.ctx;
    ctx.fillStyle = BOARD_PAPER;
    ctx.fillRect(0, 0, state.canvas.width, state.canvas.height);
    for (const stroke of state.strokes) drawStroke(state, stroke);
    const now = Date.now();
    for (const [who, held] of state.live) {
      if (now - held.at > BOARD_LIVE_FOR) {
        state.live.delete(who);
        continue;
      }
      drawStroke(state, held.stroke);
    }
    if (state.drawing) drawStroke(state, state.drawing);
  }

  /** Redraw before the next frame is shown, however often this is asked. */
  function redrawBoardSoon(state) {
    if (state.redrawing) return;
    state.redrawing = true;
    requestAnimationFrame(function () {
      state.redrawing = false;
      redrawBoard(state);
    });
  }

  function hearBoard(message) {
    if (message.show) {
      followBoard(message.dbref);
      return;
    }
    if (message.hide) {
      dropBoard(message.dbref);
      return;
    }
    const state = boards.get(message.dbref);
    if (!state) return;
    if (!document.body.contains(state.canvas)) {
      boards.delete(message.dbref);
      return;
    }
    if (Array.isArray(message.strokes)) {
      state.strokes = message.strokes;
      state.room = message.room;
      state.everywhere = !!message.everywhere;
      state.mayDraw = !!message.may_draw;
      state.mayClear = !!message.may_clear;
      state.maySave = !!message.may_save;
      state.live.clear();
      drawBoardTools(state);
      boardsRoomIs(room ? room.dbref : null);
      redrawBoard(state);
      return;
    }
    if (message.clear) {
      state.strokes = [];
      state.live.clear();
      redrawBoard(state);
      return;
    }
    if (typeof message.remove === "number") {
      state.strokes.splice(message.remove, 1);
      redrawBoard(state);
      return;
    }
    if (!message.stroke) return;
    const mine = me && message.by === me.dbref;
    if (message.live) {
      // Our own hand is already on the canvas.
      if (mine) return;
      state.live.set(String(message.by), { stroke: message.stroke, at: Date.now() });
      redrawBoard(state);
      return;
    }
    state.strokes.push(message.stroke);
    state.live.delete(mine ? "me" : String(message.by));
    redrawBoard(state);
  }

  /**
   * Somebody put a board up for everybody: open it here, the way a
   * double-click would. Closing it again is this person's own answer, and
   * the server does not ask them twice.
   */
  function followBoard(dbref) {
    if (windows.has("object:board:" + dbref) || boardsFollowed.has(dbref)) return;
    boardsDropped.delete(dbref);
    boardsFollowed.add(dbref);
    send({ type: "open", dbref: dbref });
  }

  /** Whoever put it up has closed it, so it closes here too. */
  function dropBoard(dbref) {
    if (boardsFollowed.has(dbref)) boardsDropped.add(dbref);
    const key = "object:board:" + dbref;
    if (windows.has(key)) closeWindow(key);
  }

  /**
   * The room changed: a board somewhere else is shown as out of reach, and
   * one come back to is asked for again, since what was drawn meanwhile
   * never arrived.
   */
  function boardsRoomIs(roomDbref) {
    for (const state of boards.values()) {
      if (!document.body.contains(state.canvas)) {
        boards.delete(state.dbref);
        continue;
      }
      const away = !state.everywhere && state.room !== null && roomDbref !== null && state.room !== roomDbref;
      const was = state.wrap.classList.contains("board-away");
      state.wrap.classList.toggle("board-away", away);
      if (was && !away) send({ type: "board", dbref: state.dbref, action: "ask" });
    }
  }

  /** Ask for every open board again, whole. */
  function reaskBoards() {
    for (const state of boards.values()) {
      if (!document.body.contains(state.canvas)) {
        boards.delete(state.dbref);
        continue;
      }
      send({ type: "board", dbref: state.dbref, action: "ask" });
    }
  }

  /** The drawing as a picture, sent the way a dropped file is. */
  function saveBoard(state) {
    state.canvas.toBlob(function (blob) {
      if (!blob) return;
      const file = new File([blob], (state.wrap.dataset.name || "board") + ".png", { type: "image/png" });
      sendPicture(file, state.dbref, state.wrap, false);
    }, "image/png");
  }

  // ---- Doom ----
  //
  // The game runs on the server; this is a window onto one player's copy of
  // it. Pictures arrive as bytes — the palette and the picture deflated
  // together — and keys go back as bytes, straight to the game. Everything
  // else (who is in which seat, who is watching whom) arrives as a `doom`
  // message like any other.

  const DOOM = "doom";
  /** The last thing said about the game in this room. */
  let doomState = null;
  /** The canvas and what draws on it, made once and moved between redraws. */
  let doomScreen = null;
  /** A picture is being unpacked; the newest to arrive meanwhile waits here. */
  let doomBusy = false;
  let doomNext = null;
  /** Pictures drawn in the last second, for the title. */
  let doomShown = 0;
  let doomRate = 0;
  /** Keys held down, so they can all be let go when the window loses focus. */
  const doomHeld = new Map();

  // What each key on a keyboard is to Doom. By `code`, so it is the key in
  // that place whatever the layout says is printed on it.
  const DOOM_KEYS = {
    ArrowUp: 0xad, KeyW: 0xad,
    ArrowDown: 0xaf, KeyS: 0xaf,
    ArrowLeft: 0xac,
    ArrowRight: 0xae,
    KeyA: 0xa0, KeyD: 0xa1,
    ControlLeft: 0xa3, ControlRight: 0xa3,
    Space: 0xa2, KeyE: 0xa2,
    ShiftLeft: 0xb6, ShiftRight: 0xb6,
    AltLeft: 0xb8, AltRight: 0xb8,
    Tab: 9, Enter: 13, Escape: 27, Backspace: 0x7f,
  };

  // ---- Doom's sound ----
  //
  // The server sends no audio. Each copy of the game says which of Doom's
  // samples to play, on which of its channels, how loud and how far to one
  // side — worked out from where that player is standing — and the samples are
  // fetched once, by name, and played here.

  const DOOM_MUTED = "gom.doom.muted";
  let doomAudio = null;
  const doomSamples = new Map();
  const doomChannels = new Map();
  let doomMuted = false;
  try {
    doomMuted = localStorage.getItem(DOOM_MUTED) === "1";
  } catch (e) {
    doomMuted = false;
  }

  /**
   * The audio context, made or woken up. Only from something the person did:
   * a browser will not let a page make a sound before that, and a context
   * made earlier sits silent.
   */
  function doomHearing() {
    if (doomMuted) return;
    if (!doomAudio) {
      try {
        doomAudio = new AudioContext();
      } catch (e) {
        return;
      }
    }
    if (doomAudio.state === "suspended") doomAudio.resume();
  }

  function doomSample(name) {
    if (!doomSamples.has(name)) {
      doomSamples.set(
        name,
        fetch("/doom/sfx/" + encodeURIComponent(name), { credentials: "same-origin" })
          .then(function (answer) {
            if (!answer.ok) throw new Error("no such sound");
            return answer.arrayBuffer();
          })
          .then(function (bytes) {
            return doomAudio.decodeAudioData(bytes);
          })
          .catch(function () {
            return null;
          })
      );
    }
    return doomSamples.get(name);
  }

  /** Doom's loudness, 0 to 127, and its separation, 0 left to 254 right. */
  function doomLevel(channel, volume, sep) {
    channel.gain.gain.value = Math.max(0, Math.min(1, volume / 127)) * 0.8;
    channel.pan.pan.value = Math.max(-1, Math.min(1, (sep - 128) / 127));
  }

  function doomSilence(number) {
    const channel = doomChannels.get(number);
    if (!channel) return;
    doomChannels.delete(number);
    channel.stopped = true;
    if (channel.source) {
      try {
        channel.source.stop();
      } catch (e) {
        // Already over.
      }
    }
  }

  function hearDoom(message) {
    if (doomMuted || !doomAudio || doomAudio.state !== "running") return;
    if (!doomState || !windows.has(DOOM)) return;
    for (const heard of message.sounds || []) {
      if (heard.stop) {
        doomSilence(heard.c);
      } else if (heard.n) {
        doomSilence(heard.c);
        // The channel exists at once, so a change of loudness or a stop that
        // arrives before the sample has loaded still has something to act on.
        const channel = {
          source: null,
          stopped: false,
          gain: doomAudio.createGain(),
          pan: doomAudio.createStereoPanner(),
        };
        channel.gain.connect(channel.pan).connect(doomAudio.destination);
        doomLevel(channel, heard.v, heard.s);
        doomChannels.set(heard.c, channel);
        doomSample(heard.n).then(function (buffer) {
          if (!buffer || channel.stopped || !doomAudio) return;
          const source = doomAudio.createBufferSource();
          source.buffer = buffer;
          source.connect(channel.gain);
          source.onended = function () {
            if (doomChannels.get(heard.c) === channel) doomChannels.delete(heard.c);
          };
          channel.source = source;
          source.start();
        });
      } else {
        const channel = doomChannels.get(heard.c);
        if (channel) doomLevel(channel, heard.v, heard.s);
      }
    }
  }

  function doomSetMuted(muted) {
    doomMuted = muted;
    try {
      localStorage.setItem(DOOM_MUTED, muted ? "1" : "0");
    } catch (e) {
      // Kept for this page, then; nothing else is lost.
    }
    if (muted) {
      for (const number of Array.from(doomChannels.keys())) doomSilence(number);
    } else {
      doomHearing();
    }
  }

  /** A game's state, from the server. Opens, redraws or shuts the window. */
  function showDoom(message) {
    doomState = message;
    const open = windows.has(DOOM);
    if (!message.running) {
      // A game ending shuts nothing that is not open, and one asked for with
      // a double-click opens on the way to starting one.
      if (open || message.opened) drawDoom();
      return;
    }
    if (message.closed && !open) return;
    drawDoom();
  }

  function doomSend(act, extra) {
    if (!doomState) return;
    send(Object.assign({ type: "doom", dbref: doomState.dbref, act: act }, extra || {}));
  }

  function doomTitle() {
    const state = doomState || {};
    if (!state.running) return "Doom";
    const kind = state.deathmatch ? "deathmatch" : "co-op";
    return "Doom — " + kind + (doomRate ? " · " + doomRate + " fps" : "");
  }

  function makeDoomScreen() {
    const canvas = document.createElement("canvas");
    canvas.width = 320;
    canvas.height = 200;
    canvas.className = "doom-screen";
    canvas.tabIndex = 0;
    canvas.setAttribute("aria-label", "Doom. Click to play with the mouse.");
    const pen = canvas.getContext("2d");
    const image = pen.createImageData(320, 200);
    const pixels = new Uint32Array(image.data.buffer);
    const colours = new Uint32Array(256);

    function key(event, down) {
      if (!doomState || doomState.seat == null) return;
      let code = DOOM_KEYS[event.code];
      let ch = 0;
      if (event.key && event.key.length === 1 && event.key.charCodeAt(0) < 128) {
        ch = event.key.charCodeAt(0);
        if (code === undefined) code = event.key.toLowerCase().charCodeAt(0);
      }
      if (code === undefined) return;
      // Everything, including Tab and Space: while this has the focus, keys
      // are the game's and not the page's.
      event.preventDefault();
      if (down) {
        if (event.repeat) return;
        doomHeld.set(event.code, code);
      } else {
        doomHeld.delete(event.code);
      }
      ctx.sendBytes(new Uint8Array([107, down ? 1 : 0, code, ch]));
    }
    canvas.addEventListener("keydown", function (event) {
      key(event, true);
    });
    canvas.addEventListener("keyup", function (event) {
      key(event, false);
    });
    // Anything held is let go, or a marine walks on into the lava while
    // somebody reads a message in another window.
    canvas.addEventListener("blur", doomLetGo);

    // The mouse turns, once it is caught: the first click catches it and
    // Escape lets it go, which is the browser's rule and not Doom's.
    let buttons = 0;
    function mouse(dx) {
      const turn = Math.max(-32768, Math.min(32767, Math.round(dx * 4)));
      ctx.sendBytes(new Uint8Array([109, buttons, turn & 255, (turn >> 8) & 255, 0, 0]));
    }
    canvas.addEventListener("mousedown", function (event) {
      canvas.focus();
      if (!doomState || doomState.seat == null) return;
      if (document.pointerLockElement !== canvas) {
        if (canvas.requestPointerLock) canvas.requestPointerLock();
        return;
      }
      if (event.button === 0) buttons |= 1;
      mouse(0);
    });
    canvas.addEventListener("mouseup", function (event) {
      if (event.button === 0) buttons &= ~1;
      mouse(0);
    });
    canvas.addEventListener("mousemove", function (event) {
      if (document.pointerLockElement !== canvas) return;
      if (event.movementX) mouse(event.movementX);
    });

    return {
      canvas: canvas,
      /** Draw one unpacked picture: 768 bytes of palette, then 64000 pixels. */
      draw: function (bytes) {
        for (let i = 0; i < 256; i++) {
          // ABGR in memory, which is RGBA on every little-endian machine.
          colours[i] =
            0xff000000 | (bytes[i * 3 + 2] << 16) | (bytes[i * 3 + 1] << 8) | bytes[i * 3];
        }
        for (let i = 0; i < 64000; i++) pixels[i] = colours[bytes[768 + i]];
        pen.putImageData(image, 0, 0);
      },
    };
  }

  /** Let go of every key held down in the game. */
  function doomLetGo() {
    for (const code of doomHeld.values()) {
      ctx.sendBytes(new Uint8Array([107, 0, code, 0]));
    }
    doomHeld.clear();
    if (doomScreen && document.pointerLockElement === doomScreen.canvas) {
      document.exitPointerLock();
    }
  }

  /** The window, as the last message said things are. */
  function drawDoom() {
    const state = doomState || {};
    const hadFocus = doomScreen && document.activeElement === doomScreen.canvas;
    const made = makeWindow({
      key: DOOM,
      title: doomTitle(),
      className: "detail-doom",
      redraw: true,
    });
    const body = made.body;

    if (!state.running) {
      const about = document.createElement("p");
      about.className = "doom-about";
      about.textContent =
        "Up to four people in this room can play; everybody else here watches.";
      body.appendChild(about);
      const row = document.createElement("div");
      row.className = "doom-buttons";
      for (const [label, deathmatch] of [["Start co-op", false], ["Start deathmatch", true]]) {
        const start = document.createElement("button");
        start.type = "button";
        start.className = "value-key value-go";
        start.textContent = label;
        start.addEventListener("click", function () {
          doomSend("start", { deathmatch: deathmatch });
        });
        row.appendChild(start);
      }
      body.appendChild(row);
      raise(made.panel);
      return;
    }

    // The four seats. A seat somebody is in can be clicked to watch them.
    const seats = document.createElement("div");
    seats.className = "doom-seats";
    (state.players || []).forEach(function (name, seat) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "doom-seat doom-" + (state.colours || [])[seat];
      if (seat === state.seat) chip.classList.add("doom-you");
      if (seat === state.watching) chip.classList.add("doom-watched");
      chip.textContent = name || "empty";
      chip.disabled = !name || state.seat != null;
      chip.title = name ? "Watch " + name : "Nobody is playing " + (state.colours || [])[seat];
      chip.addEventListener("click", function () {
        doomSend("watch", { seat: seat });
      });
      seats.appendChild(chip);
    });
    const join = document.createElement("button");
    join.type = "button";
    join.className = "value-key" + (state.seat == null ? " value-go" : "");
    join.textContent = state.seat == null ? "Join" : "Leave";
    join.disabled = state.seat == null && (state.players || []).every(Boolean);
    join.addEventListener("click", function () {
      doomSend(state.seat == null ? "join" : "leave");
    });
    seats.appendChild(join);
    const sound = document.createElement("button");
    sound.type = "button";
    sound.className = "value-key doom-sound";
    sound.textContent = doomMuted ? "Sound off" : "Sound on";
    sound.setAttribute("aria-pressed", doomMuted ? "false" : "true");
    sound.addEventListener("click", function () {
      doomSetMuted(!doomMuted);
      sound.textContent = doomMuted ? "Sound off" : "Sound on";
      sound.setAttribute("aria-pressed", doomMuted ? "false" : "true");
    });
    seats.appendChild(sound);
    body.appendChild(seats);
    // Any press in the window is permission to make a sound, which a browser
    // will not give a page until somebody has done something.
    body.addEventListener("pointerdown", doomHearing);

    if (!doomScreen) doomScreen = makeDoomScreen();
    body.appendChild(doomScreen.canvas);

    const help = document.createElement("p");
    help.className = "doom-help";
    help.textContent =
      state.seat != null
        ? "Click the picture to play. Arrows or WASD move, Ctrl or click fires, Space opens, Shift runs, 1–7 weapons, Tab map, T talks."
        : "Watching. Press Join to play.";
    body.appendChild(help);

    if (hadFocus || state.seat != null) {
      after(0, function () {
        if (doomScreen) doomScreen.canvas.focus();
      });
    }
  }

  /** A picture from the game: `F`, the seat, the tic, and the rest deflated. */
  function doomPicture(buffer) {
    if (!doomScreen || !windows.has(DOOM)) return;
    const head = new Uint8Array(buffer, 0, 2);
    if (head[0] !== 70) return;
    if (doomBusy) {
      doomNext = buffer;
      return;
    }
    doomBusy = true;
    const packed = new Blob([new Uint8Array(buffer, 6)]);
    new Response(packed.stream().pipeThrough(new DecompressionStream("deflate-raw")))
      .arrayBuffer()
      .then(function (unpacked) {
        const bytes = new Uint8Array(unpacked);
        if (bytes.length === 768 + 64000 && doomScreen) {
          doomScreen.draw(bytes);
          doomShown += 1;
        }
      })
      .catch(function () {})
      .then(function () {
        doomBusy = false;
        const next = doomNext;
        doomNext = null;
        if (next) doomPicture(next);
      });
  }

  // How many pictures a second are getting through, in the title, because it
  // is the first thing anybody asks about a game streamed over a network.
  every(1000, function () {
    const rate = doomShown;
    doomShown = 0;
    if (rate === doomRate || !windows.has(DOOM)) return;
    doomRate = rate;
    const title = windows.get(DOOM).querySelector(".detail-title");
    if (title) title.textContent = doomTitle();
  });

  // ---- Messages ----
  //
  // Letters for people who are not here. The server keeps them; this is a
  // window onto one person's two folders, and a second window for writing.
  // Everything shown comes from the last `mail` message, and everything done
  // is a `mail` message back.

  const MAIL = "mail";
  const MAIL_COMPOSE = "mail-compose";
  /** Whether a letter can carry files here, and how many and how large. */
  const mailLimits = { files: false, maxAttachmentBytes: 0, maxAttachments: 0, maxLetterBytes: 0 };
  /** Files uploaded for the letter being written, by token, so the checker's
   *  answer can find the chip it belongs to. */
  const mailUploads = new Map();
  /** The last word from the server about this person's mail. */
  let mailState = null;

  function mailWhen(secs) {
    const at = new Date(secs * 1000);
    const today = new Date();
    return at.toDateString() === today.toDateString()
      ? at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
      : at.toLocaleDateString([], { year: "numeric", month: "short", day: "numeric" });
  }

  function mailAsk(act, extra) {
    send(Object.assign({ type: "mail", act: act }, extra || {}));
  }

  /** A mail message from the server: the window, drawn again. */
  function showMail(message) {
    mailState = message;
    if (message.sent) {
      write(message.sent);
      closeWindow(MAIL_COMPOSE);
    }
    drawMail();
  }

  function drawMail() {
    const state = mailState || { letters: [] };
    const folder = state.folder || "inbox";
    const made = makeWindow({
      key: MAIL,
      title: state.unread ? "Messages (" + state.unread + " unread)" : "Messages",
      className: "detail-mail",
      redraw: true,
    });
    const body = made.body;

    const bar = document.createElement("div");
    bar.className = "mail-bar";
    const fresh = document.createElement("button");
    fresh.type = "button";
    fresh.className = "value-key value-go";
    fresh.textContent = "New message";
    fresh.addEventListener("click", function () {
      composeMail({});
    });
    bar.appendChild(fresh);
    for (const [name, label] of [["inbox", "Inbox"], ["sent", "Sent"]]) {
      const tab = document.createElement("button");
      tab.type = "button";
      tab.className = "mail-folder" + (folder === name ? " mail-here" : "");
      tab.textContent = label + (name === "inbox" && state.unread ? " (" + state.unread + ")" : "");
      tab.setAttribute("aria-pressed", folder === name ? "true" : "false");
      tab.addEventListener("click", function () {
        mailAsk("list", { folder: name });
      });
      bar.appendChild(tab);
    }
    body.appendChild(bar);

    const split = document.createElement("div");
    split.className = "mail-split";

    const list = document.createElement("div");
    list.className = "mail-list";
    list.setAttribute("role", "list");
    if (!state.letters.length) {
      const empty = document.createElement("p");
      empty.className = "mail-empty";
      empty.textContent = folder === "sent" ? "You have not sent anything." : "Nothing here yet.";
      list.appendChild(empty);
    }
    const openId = state.open && state.open.id;
    for (const letter of state.letters) {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "mail-row" + (letter.read ? "" : " mail-unread") + (letter.id === openId ? " mail-open" : "");
      row.setAttribute("role", "listitem");
      const who = document.createElement("span");
      who.className = "mail-who";
      who.textContent = folder === "sent" ? "To " + letter.to.join(", ") : letter.from;
      const when = document.createElement("span");
      when.className = "mail-when";
      when.textContent = mailWhen(letter.sent_at);
      const subject = document.createElement("span");
      subject.className = "mail-subject";
      subject.textContent = (letter.attachments ? "📎 " : "") + letter.subject;
      row.append(who, when, subject);
      row.addEventListener("click", function () {
        mailAsk("read", { id: letter.id });
      });
      list.appendChild(row);
    }
    split.appendChild(list);

    const pane = document.createElement("div");
    pane.className = "mail-pane";
    const open = state.open;
    if (!open) {
      const hint = document.createElement("p");
      hint.className = "mail-empty";
      hint.textContent = state.letters.length ? "Choose a message to read it." : "";
      pane.appendChild(hint);
    } else {
      const head = document.createElement("dl");
      head.className = "mail-head";
      for (const [label, value] of [
        ["From", open.from],
        ["To", open.to.join(", ")],
        ["Date", new Date(open.sent_at * 1000).toLocaleString()],
        ["Subject", open.subject],
      ]) {
        const dt = document.createElement("dt");
        dt.textContent = label;
        const dd = document.createElement("dd");
        dd.textContent = value;
        head.append(dt, dd);
      }
      pane.appendChild(head);

      const text = document.createElement("div");
      text.className = "mail-body";
      withLinks(text, open.body);
      pane.appendChild(text);

      if (open.attachments && open.attachments.length) {
        const files = document.createElement("div");
        files.className = "mail-files";
        for (const file of open.attachments) {
          const chip = document.createElement(file.gone ? "span" : "a");
          chip.className = "mail-file" + (file.gone ? " mail-file-gone" : "");
          chip.textContent = file.name + (file.gone ? " — removed" : " (" + inWords(file.size) + ")");
          if (!file.gone) {
            chip.href = "/mail/" + open.id + "/file/" + file.n;
            chip.download = file.name;
          }
          files.appendChild(chip);
        }
        pane.appendChild(files);
      }

      const keys = document.createElement("div");
      keys.className = "mail-keys";
      const quoted =
        "\n\nOn " + new Date(open.sent_at * 1000).toLocaleString() + ", " + open.from + " wrote:\n" +
        open.body.split("\n").map(function (line) { return "> " + line; }).join("\n");
      const again = open.subject.startsWith("Re: ") ? open.subject : "Re: " + open.subject;
      const actions = [
        ["Reply", function () { composeMail({ to: open.from, subject: again, body: quoted }); }],
        ["Reply all", function () {
          const everyone = [open.from].concat(open.to).filter(function (name) {
            return !me || name !== me.name;
          });
          composeMail({ to: Array.from(new Set(everyone)).join(", "), subject: again, body: quoted });
        }],
        ["Forward", function () {
          composeMail({
            subject: "Fwd: " + open.subject,
            body: "\n\n---- Forwarded message from " + open.from + " ----\n" + open.body,
          });
        }],
        ["Mark unread", function () { mailAsk("mark", { id: open.id, read: false }); }],
        ["Delete", function () { mailAsk("delete", { id: open.id }); }],
      ];
      for (const [label, run] of actions) {
        if (folder === "sent" && (label === "Reply" || label === "Mark unread")) continue;
        const key = document.createElement("button");
        key.type = "button";
        key.className = "value-key";
        key.textContent = label;
        key.addEventListener("click", run);
        keys.appendChild(key);
      }
      pane.appendChild(keys);
    }
    split.appendChild(pane);
    body.appendChild(split);
    raise(made.panel);
  }

  /** The window for writing one. `start` fills it in: to, subject, body. */
  function composeMail(start) {
    const made = makeWindow({ key: MAIL_COMPOSE, title: "New message", className: "detail-mail-compose" });
    const sheet = document.createElement("form");
    sheet.className = "mail-compose";

    function field(label, element) {
      const row = document.createElement("label");
      row.className = "mail-field";
      const name = document.createElement("span");
      name.textContent = label;
      row.append(name, element);
      sheet.appendChild(row);
      return element;
    }
    const to = field("To", document.createElement("input"));
    to.value = start.to || "";
    to.placeholder = "Names, separated by commas";
    to.autocomplete = "off";
    const hint = document.createElement("p");
    hint.className = "mail-hint";
    hint.textContent =
      "A character's whole name. " +
      (mailState && mailState.groups ? "@builder writes to everybody holding that profile." : "");
    sheet.appendChild(hint);
    const subject = field("Subject", document.createElement("input"));
    subject.value = start.subject || "";
    subject.maxLength = 200;
    const text = document.createElement("textarea");
    text.className = "mail-text";
    text.rows = 10;
    text.value = start.body || "";
    sheet.appendChild(text);

    // Files, when this server can check them. Each goes up the moment it is
    // chosen, so it is being checked while the letter is still being written.
    const attached = [];
    if (mailLimits.files) {
      const files = document.createElement("div");
      files.className = "mail-files mail-attaching";
      const pick = document.createElement("input");
      pick.type = "file";
      pick.multiple = true;
      pick.hidden = true;
      const add = document.createElement("button");
      add.type = "button";
      add.className = "value-key";
      add.textContent = "Attach files";
      add.addEventListener("click", function () {
        pick.click();
      });
      pick.addEventListener("change", function () {
        for (const file of Array.from(pick.files || [])) attachFile(file);
        pick.value = "";
      });
      const limit = document.createElement("span");
      limit.className = "mail-hint";
      limit.textContent =
        "Up to " + mailLimits.maxAttachments + " files, " + inWords(mailLimits.maxAttachmentBytes) +
        " each. They are checked for viruses, and kept for two weeks.";
      files.append(add, pick, limit);
      sheet.appendChild(files);

      function attachFile(file) {
        const live = attached.filter(function (a) { return a.state !== "refused"; });
        const total = live.reduce(function (sum, a) { return sum + a.size; }, 0);
        let refused = "";
        if (live.length >= mailLimits.maxAttachments) {
          refused = "A letter may carry " + mailLimits.maxAttachments + " files at most.";
        } else if (file.size > mailLimits.maxAttachmentBytes) {
          refused = '"' + file.name + '" is ' + inWords(file.size) + ", and the most is " +
            inWords(mailLimits.maxAttachmentBytes) + ".";
        } else if (total + file.size > mailLimits.maxLetterBytes) {
          refused = "That would be more than " + inWords(mailLimits.maxLetterBytes) + " of files in one letter.";
        }
        if (refused) {
          showDialog({ text: refused });
          return;
        }
        const entry = { token: null, name: file.name, size: file.size, state: "sending" };
        attached.push(entry);
        const chip = document.createElement("span");
        chip.className = "mail-file mail-sending";
        const label = document.createElement("span");
        const drop = document.createElement("button");
        drop.type = "button";
        drop.className = "mail-file-drop";
        drop.textContent = "×";
        drop.setAttribute("aria-label", "Remove " + file.name);
        drop.addEventListener("click", function () {
          attached.splice(attached.indexOf(entry), 1);
          if (entry.token) mailUploads.delete(entry.token);
          chip.remove();
        });
        chip.append(label, drop);
        files.insertBefore(chip, add);
        entry.settle = function (state, reason) {
          entry.state = state;
          chip.className = "mail-file mail-" + state;
          label.textContent =
            file.name + " — " +
            (state === "sending" ? "sending…" : state === "checking" ? "checking…" :
              state === "clean" ? inWords(file.size) : "refused: " + reason);
        };
        entry.settle("sending");
        fetch("/mail/attach?name=" + encodeURIComponent(file.name), {
          method: "POST",
          body: file,
          credentials: "same-origin",
        })
          .then(function (response) {
            return response.json().then(function (body) {
              return { ok: response.ok, body: body };
            });
          })
          .then(function (result) {
            if (!result.ok) {
              entry.settle("refused", result.body.error || "it could not be sent");
              return;
            }
            entry.token = result.body.token;
            mailUploads.set(entry.token, entry);
            // The answer may already have come; if not, it is on its way.
            if (entry.state === "sending") entry.settle("checking");
          })
          .catch(function () {
            entry.settle("refused", "it could not be sent");
          });
      }
      made.panel.addEventListener("dragover", function (event) {
        event.preventDefault();
      });
      made.panel.addEventListener("drop", function (event) {
        event.preventDefault();
        event.stopPropagation();
        for (const file of Array.from((event.dataTransfer && event.dataTransfer.files) || [])) {
          attachFile(file);
        }
      });
    }

    const keys = document.createElement("div");
    keys.className = "value-keys";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "value-key";
    cancel.textContent = "Cancel";
    cancel.addEventListener("click", made.close);
    const go = document.createElement("button");
    go.type = "submit";
    go.className = "value-key value-go";
    go.textContent = "Send";
    keys.append(cancel, go);
    sheet.appendChild(keys);

    sheet.addEventListener("submit", function (event) {
      event.preventDefault();
      if (!to.value.trim()) {
        to.focus();
        return;
      }
      if (attached.some(function (a) { return a.state === "sending"; })) {
        showDialog({ text: "A file is still on its way. Send again in a moment." });
        return;
      }
      // Stays open until the server says it went, so a refusal — a name it
      // does not know — leaves what was written where it can be fixed. Files
      // still being checked go with it: the server holds the letter until
      // they have been.
      mailAsk("send", {
        to: to.value,
        subject: subject.value,
        body: text.value,
        attachments: attached
          .filter(function (a) { return a.token && a.state !== "refused"; })
          .map(function (a) { return a.token; }),
      });
    });
    made.body.appendChild(sheet);
    raise(made.panel);
    after(0, function () {
      (to.value ? text : to).focus();
      if (to.value) text.setSelectionRange(0, 0);
    });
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

  /**
   * Which row of tabs this window gets, as the object described itself.
   *
   * The page used to keep both lists and choose between them by looking at
   * which kind of window it was drawing. Which tabs a thing has is a question
   * about the thing — a place holds no profiles, and does not carry what is in
   * it — so it is answered where the rest of that is known.
   */
  function panesFor(view) {
    return view.panes || [];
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
      if (event.button !== 0 || phone) return;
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
        // As the server wrote it. The page used to cut the day and the time
        // out of the full stamp by character offset, which is a second place
        // that knew the shape of a timestamp the log writes.
        when.textContent = row.when || row.at;
        when.title = row.at;
        const what = document.createElement("span");
        what.className = "person-what";
        what.textContent = row.text;
        line.append(when, what);
        list.appendChild(line);
      }
      // What this list is and how far back it goes. Said by the half that
      // decided both: how long anything is kept, and how much of it this
      // person may see. The page used to pick between three sentences by
      // reading a permission flag and a number of days.
      if (foot) foot.textContent = view.about || "";
    }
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

    // Told how long to stay, for an answer worth seeing and not worth keeping:
    // a walk that could not be made says so and then gets out of the way.
    // Nothing is lost by it going — the reason it appeared is that something
    // did not happen, and that is still true afterwards.
    if (typeof message.seconds === "number" && message.seconds > 0) {
      after(message.seconds * 1000, function () {
        // Only if it is still the window this was about. Anything else has
        // replaced it, and taking that away would be taking away somebody
        // else's message.
        if (windows.get(DIALOG) === made.panel) made.close();
      });
    }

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
  // ---- A note ----
  //
  // What is written on a thing, edited where it is shown: the window is the
  // editor, with nothing in it but the writing. Whoever controls a note types
  // anywhere in it. Enter starts a new line, splitting the one it is pressed
  // in; Backspace at the start of a line joins it to the line above, and on an
  // empty line takes the line away; Delete at the end of a line brings the next
  // one up; the arrow keys move from line to line; Escape puts a line back as
  // it was. A right-click on a line offers to delete it, and the boxes are
  // turned on and off from the title bar.
  //
  // On a note anybody may add to, there is a blank line at the foot. Anybody
  // clicks there, or anywhere under the writing, and types, and Enter adds
  // what they typed as a line. Above it, nothing is theirs to change.
  //
  // The window changes nothing by itself. Every change goes to the world,
  // which shows the note as it now is to every window open on it, this one
  // included.

  /** Per note window: what it is showing, and what is half done in it. */
  const noteState = new WeakMap();

  function page(view) {
    const wrap = document.createElement("div");
    wrap.className = "note";
    wrap.dataset.note = String(view.dbref);
    // Clicking under the writing is clicking at the end of it.
    wrap.addEventListener("mousedown", function (event) {
      if (event.target !== wrap && !event.target.classList.contains("note-lines")) return;
      const end =
        wrap.querySelector(".note-blank-words") ||
        [...wrap.querySelectorAll(".note-line[data-at] .note-words")]
          .filter(function (words) {
            return words.isContentEditable;
          })
          .pop();
      if (!end) return;
      event.preventDefault();
      end.focus();
      placeCaret(end, end.textContent.length);
    });
    drawNote(
      wrap,
      view.note || {
        source: view.text || "",
        shown: view.text || "",
        lines: [],
        checkmarks: false,
        may_edit: false,
        may_add: false,
        guest_add: false,
      }
    );
    return wrap;
  }

  function drawNote(wrap, note) {
    const state = noteState.get(wrap) || {};
    state.note = note;
    noteState.set(wrap, state);
    // Whatever is being typed survives the redraw. Somebody else adding a
    // line must not take away the one being written here.
    const typing = typingIn(wrap);
    // Taking the old lines away takes the focus with them, and a line that
    // loses the focus keeps what was typed in it. Not for this.
    state.redrawing = true;
    wrap.textContent = "";

    if (state.told) {
      const told = document.createElement("p");
      told.className = "note-told";
      told.textContent = state.told;
      wrap.appendChild(told);
    }

    const list = document.createElement("div");
    list.className = "note-lines";
    note.lines.forEach(function (line, at) {
      list.appendChild(noteLine(wrap, note, line, at));
    });
    // A blank line at the foot: where anybody types on a note anybody may add
    // to, and where whoever controls an empty one begins.
    const blank = (note.may_add && note.guest_add) || (note.may_edit && !note.lines.length);
    if (blank) list.appendChild(blankNoteLine(wrap, note));
    if (!note.lines.length && !blank) {
      const nothing = document.createElement("p");
      nothing.className = "note-text";
      nothing.textContent = "Nothing is written here.";
      list.appendChild(nothing);
    }
    wrap.appendChild(list);
    state.redrawing = false;
    drawTicksToggle(wrap, note);

    if (typing && !typing.sent) {
      putBackTyping(wrap, typing);
    } else if (state.focus) {
      // Where the last thing sent asked to carry on: the line Enter made, the
      // join of two lines, the end of the one before a deleted line, or the
      // blank line at the foot.
      const focus = state.focus;
      state.focus = null;
      const words =
        focus.at === "blank"
          ? wrap.querySelector(".note-blank-words")
          : wrap.querySelector('.note-line[data-at="' + focus.at + '"] .note-words');
      if (words) {
        words.focus();
        placeCaret(words, focus.offset === "end" ? words.textContent.length : focus.offset || 0);
      }
    }
  }

  /** One line: its box, if it has one, and its words — editable, if theirs. */
  function noteLine(wrap, note, line, at) {
    const state = noteState.get(wrap);
    const dbref = Number(wrap.dataset.note);
    const row = document.createElement("div");
    row.className = "note-line";
    row.dataset.at = String(at);
    row.dataset.raw = line.raw;
    if (note.checkmarks && line.checked) row.classList.add("note-done");

    if (note.checkmarks) {
      if (line.text.trim()) {
        const tick = document.createElement("input");
        tick.type = "checkbox";
        tick.checked = line.checked;
        tick.disabled = !note.may_edit;
        tick.setAttribute("aria-label", line.text);
        tick.addEventListener("change", function () {
          send({ type: "note", dbref: dbref, action: "tick", line: at, was: line.raw });
        });
        row.appendChild(tick);
      } else {
        // Spacing between groups, and nothing to tick — but the words of the
        // lines around it still start in the same place.
        const room = document.createElement("span");
        room.className = "note-tick-room";
        row.appendChild(room);
      }
    }

    const words = document.createElement("span");
    words.className = "note-words";
    words.textContent = line.text;
    row.appendChild(words);
    if (!note.may_edit) return row;

    typeable(words, "Line " + (at + 1));
    const above = note.lines[at - 1];
    const below = note.lines[at + 1];
    const go = function (focus, message) {
      words.dataset.sent = "1";
      state.focus = focus;
      send(Object.assign({ type: "note", dbref: dbref }, message));
    };
    words.addEventListener("keydown", function (event) {
      if (event.isComposing) return;
      const text = wordsOf(words);
      const caret = caretIn(words);
      const collapsed = selectionCollapsed();
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        // Split where the caret is: what is before it stays, what is after
        // it starts the next line.
        go(
          { at: at + 1, offset: 0 },
          { action: "set", line: at, was: line.raw, text: text.slice(0, caret) + "\n" + text.slice(caret) }
        );
      } else if (event.key === "Escape") {
        event.preventDefault();
        // Back as it was, so leaving it has nothing to keep.
        words.textContent = line.text;
        words.blur();
      } else if (event.key === "Backspace" && collapsed && caret === 0) {
        if (!text) {
          event.preventDefault();
          go(
            at > 0 ? { at: at - 1, offset: "end" } : { at: 0, offset: 0 },
            { action: "delete", line: at, was: line.raw }
          );
        } else if (above) {
          event.preventDefault();
          go(
            { at: at - 1, offset: above.text.length },
            { action: "join", line: at - 1, was: above.raw, next: line.raw, text: above.text + text }
          );
        }
      } else if (event.key === "Delete" && collapsed && caret === text.length && below) {
        event.preventDefault();
        go(
          { at: at, offset: text.length },
          { action: "join", line: at, was: line.raw, next: below.raw, text: text + below.text }
        );
      } else if (
        event.key === "ArrowUp" ||
        event.key === "ArrowDown" ||
        (event.key === "ArrowLeft" && collapsed && caret === 0) ||
        (event.key === "ArrowRight" && collapsed && caret === text.length)
      ) {
        const back = event.key === "ArrowUp" || event.key === "ArrowLeft";
        const all = [...wrap.querySelectorAll(".note-words")].filter(function (other) {
          return other.isContentEditable;
        });
        const next = all[all.indexOf(words) + (back ? -1 : 1)];
        if (!next) return;
        event.preventDefault();
        next.focus();
        const length = next.textContent.length;
        placeCaret(
          next,
          event.key === "ArrowLeft" ? length : event.key === "ArrowRight" ? 0 : Math.min(caret, length)
        );
      }
    });
    // Each time somebody starts typing in a line is a fresh start: whatever
    // was sent from it before has been answered, or is about to be.
    words.addEventListener("focus", function () {
      delete words.dataset.sent;
    });
    // Moving away keeps the change, as moving to another line does.
    words.addEventListener("blur", function () {
      if (state.redrawing || words.dataset.sent === "1") return;
      const text = wordsOf(words);
      if (text === line.text) return;
      words.dataset.sent = "1";
      send({ type: "note", dbref: dbref, action: "set", line: at, was: line.raw, text: text });
    });
    row.addEventListener("contextmenu", function (event) {
      event.preventDefault();
      event.stopPropagation();
      showMenu(event.clientX, event.clientY, [
        {
          label: "Delete line",
          run: function () {
            send({ type: "note", dbref: dbref, action: "delete", line: at, was: line.raw });
          },
        },
      ]);
    });
    return row;
  }

  /** The blank line at the foot, where a line is added. */
  function blankNoteLine(wrap, note) {
    const state = noteState.get(wrap);
    const dbref = Number(wrap.dataset.note);
    const row = document.createElement("div");
    row.className = "note-line note-blank";
    const words = document.createElement("span");
    words.className = "note-words note-blank-words";
    words.textContent = state.adding || "";
    typeable(words, "A new line at the end of this note");
    const add = function () {
      const text = wordsOf(words).trim();
      if (!text) return false;
      words.dataset.sent = "1";
      state.adding = "";
      send({ type: "note", dbref: dbref, action: "add", text: text });
      return true;
    };
    words.addEventListener("input", function () {
      state.adding = wordsOf(words);
    });
    words.addEventListener("focus", function () {
      delete words.dataset.sent;
    });
    words.addEventListener("keydown", function (event) {
      if (event.isComposing) return;
      if (event.key === "Enter") {
        event.preventDefault();
        // Straight back here once it is in, ready for the next.
        if (add()) state.focus = { at: "blank", offset: 0 };
      } else if (
        note.may_edit &&
        note.lines.length &&
        ((event.key === "Backspace" && !wordsOf(words)) || event.key === "ArrowUp")
      ) {
        // Up into the writing, for somebody who may change it.
        event.preventDefault();
        const last = wrap.querySelector('.note-line[data-at="' + (note.lines.length - 1) + '"] .note-words');
        if (last) {
          last.focus();
          placeCaret(last, last.textContent.length);
        }
      }
    });
    // Whoever controls the note keeps what they typed on moving away, as on
    // any other line. Anybody else keeps it in the line, unsent: what they add
    // is theirs no longer the moment it is in, and changing windows halfway
    // through a sentence should not put half a sentence there for good.
    words.addEventListener("blur", function () {
      if (state.redrawing || words.dataset.sent === "1" || !note.may_edit) return;
      add();
    });
    row.appendChild(words);
    return row;
  }

  /**
   * The checkmark toggle on a note window's title bar, for whoever controls
   * the note. Drawn again with the note, so it says whether the boxes are on.
   */
  function drawTicksToggle(wrap, note) {
    const panel = wrap.closest(".detail");
    const controls = panel && panel.querySelector(".detail-controls");
    if (!controls) return;
    let toggle = controls.querySelector(".detail-ticks");
    if (!note.may_edit) {
      if (toggle) toggle.remove();
      return;
    }
    if (!toggle) {
      toggle = document.createElement("button");
      toggle.type = "button";
      toggle.className = "detail-props detail-ticks";
      toggle.textContent = "☑";
      toggle.addEventListener("click", function () {
        const state = noteState.get(wrap);
        const on = !!(state && state.note && state.note.checkmarks);
        send({ type: "note", dbref: Number(wrap.dataset.note), action: "checkmarks", text: on ? "no" : "yes" });
      });
      controls.insertBefore(toggle, controls.firstChild);
    }
    toggle.setAttribute("aria-pressed", note.checkmarks ? "true" : "false");
    toggle.title = note.checkmarks ? "Hide the checkmarks" : "Show checkmarks";
    toggle.setAttribute("aria-label", toggle.title);
  }

  /** Let somebody type into a line, as text and nothing but text. */
  function typeable(words, label) {
    try {
      words.contentEditable = "plaintext-only";
    } catch (e) {
      // A browser that does not know it takes whatever is pasted as it came,
      // pictures and all, unless told otherwise.
      words.contentEditable = "true";
      words.addEventListener("paste", function (event) {
        event.preventDefault();
        const text = (event.clipboardData && event.clipboardData.getData("text/plain")) || "";
        document.execCommand("insertText", false, text);
      });
    }
    words.setAttribute("role", "textbox");
    words.setAttribute("aria-label", label);
    words.spellcheck = true;
  }

  /** What a line says now, as typed. */
  function wordsOf(words) {
    return (words.innerText || words.textContent || "")
      .replace(/ /g, " ")
      .replace(/\n$/, "");
  }

  /** Whether nothing is selected, only a caret. */
  function selectionCollapsed() {
    const picked = window.getSelection();
    return !picked || !picked.rangeCount || picked.getRangeAt(0).collapsed;
  }

  /** How far into a line the caret is. */
  function caretIn(words) {
    const picked = window.getSelection();
    if (!picked || !picked.rangeCount) return wordsOf(words).length;
    const range = picked.getRangeAt(0);
    if (!words.contains(range.endContainer)) return wordsOf(words).length;
    const before = range.cloneRange();
    before.selectNodeContents(words);
    before.setEnd(range.endContainer, range.endOffset);
    return before.toString().length;
  }

  /** Put the caret this far into a line. */
  function placeCaret(words, offset) {
    const text = words.firstChild;
    const range = document.createRange();
    // 3 is a run of text, which is all a line of a note ever holds.
    if (text && text.nodeType === 3) {
      range.setStart(text, Math.min(offset, text.length));
    } else {
      range.selectNodeContents(words);
      range.collapse(offset === 0);
    }
    range.collapse(true);
    const picked = window.getSelection();
    picked.removeAllRanges();
    picked.addRange(range);
  }

  /** What is being typed in this window right now, if anything. */
  function typingIn(wrap) {
    const active = document.activeElement;
    if (!active || !wrap.contains(active) || !active.classList.contains("note-words")) {
      return null;
    }
    const row = active.closest(".note-line");
    return {
      blank: active.classList.contains("note-blank-words"),
      at: Number(row.dataset.at),
      raw: row.dataset.raw,
      text: wordsOf(active),
      caret: caretIn(active),
      sent: active.dataset.sent === "1",
    };
  }

  /**
   * Put what was being typed back where it was being typed.
   *
   * The same line, found by what it said rather than where it was: a line
   * added or taken away above it moves it. If it has gone altogether, what
   * was typed into it goes with it.
   */
  function putBackTyping(wrap, typing) {
    let words = null;
    if (typing.blank) {
      words = wrap.querySelector(".note-blank-words");
    } else {
      let nearest = Infinity;
      for (const row of wrap.querySelectorAll(".note-line[data-at]")) {
        if (row.dataset.raw !== typing.raw) continue;
        const distance = Math.abs(Number(row.dataset.at) - typing.at);
        if (distance < nearest) {
          nearest = distance;
          words = row.querySelector(".note-words");
        }
      }
    }
    if (!words || !words.isContentEditable) return;
    words.textContent = typing.text;
    words.focus();
    placeCaret(words, typing.caret);
  }

  /**
   * The world, saying what a note is now.
   *
   * To every window open on it, after anybody changes it — or to this window
   * alone, with what it tried and why that was not done, and the note as it
   * is so the window can catch up.
   */
  function hearNote(message) {
    const note = message.note;
    if (!note) return;
    // A window put back after a desktop swap is put back from what opened it,
    // which should be what it shows now rather than what it showed then.
    const opened = opening.get("object:note:" + message.dbref);
    if (opened) {
      opened.note = note;
      opened.text = note.shown;
    }
    for (const wrap of document.querySelectorAll('.note[data-note="' + message.dbref + '"]')) {
      const state = noteState.get(wrap) || {};
      noteState.set(wrap, state);
      state.told = message.refused || "";
      if (message.refused) state.focus = null;
      drawNote(wrap, note);
    }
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
      players: exploring.players,
      mine: exploring.mine,
      connected: exploring.connected,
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
    // Three filters, **and**ed. Each one is a question about a single thing —
    // is it a player, is it mine, is it connected — so ticking two asks for
    // what is both, and ticking none asks for everything there is.
    //
    // Two of them used to choose *lists* rather than narrow one: Players
    // fetched the characters, Objects fetched your things, and the two answers
    // were added together. Ticking both therefore asked for "every character,
    // and also my things", which is not what two ticks look like they mean.
    for (const [key, label] of [
      ["players", "Players"],
      ["mine", "My Objects"],
      ["connected", "Connected"],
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
      players: parts.boxes.players.checked,
      mine: parts.boxes.mine.checked,
      connected: parts.boxes.connected.checked,
    };
  }

  function drawFound(panel, view) {
    const parts = panel.explorer;
    if (!parts) return;

    // The answer decides, not the request. A page that asked for the whole
    // world and was given its own things must show its own things and say so,
    // or somebody would read a short list as an empty world.
    const asked = view.asked || {};
    for (const key of ["players", "mine", "connected"]) {
      if (typeof asked[key] === "boolean") parts.boxes[key].checked = asked[key];
    }
    readExplorer(panel);

    // A column for addresses only where there are addresses to put in it. The
    // rows are laid out by the list, so the list is what is told.
    parts.list.classList.toggle("explorer-hosts", !!view.may_see_hosts);
    // Nothing but a character can be on a socket, so Connected narrows to
    // people whether or not Players is ticked — it is never idle now, because
    // it is never a question about nothing.
    //
    // Unticking everything is a walk of the whole store, which is not
    // everybody's to ask for. The tick that would come off last is held down
    // rather than hidden: somebody who cannot widen the search should be able
    // to see that it is narrow, which a missing control cannot tell them.
    const mine = parts.boxes.mine.closest(".explorer-tick");
    const pinned = !view.may_see_all && !parts.boxes.players.checked
      && !parts.boxes.connected.checked;
    parts.boxes.mine.disabled = pinned;
    if (mine) {
      mine.classList.toggle("explorer-idle", pinned);
      mine.title = pinned
        ? "Your own things. Somebody who may look after other people's may untick this."
        : "";
    }

    parts.list.textContent = "";
    const rows = Array.isArray(view.rows) ? view.rows : [];
    if (!rows.length) {
      parts.list.appendChild(
        explorerNote(view.done ? "Nothing here is called that." : "Searching…")
      );
    } else {
      for (const one of rows) parts.list.appendChild(explorerRow(one));
    }

    // How many, and whether the walk is still going: the count, the cap and
    // how far it has got are all the server's, so the sentence is too.
    parts.foot.textContent = view.tally || "";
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
          // Nothing rather than a default of its own: an empty box is the
          // absence of a choice, and the profile keeps the priority it had.
          priority: Number(settings.priority) || 0,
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
      // The reaches, as the server names them. Their wire values are a Rust
      // enum's own spelling, so a list here was a copy of something this page
      // has no way to check it still agrees with.
      for (const scope of view.scopes || []) {
        const choice = document.createElement("option");
        choice.value = scope.value;
        choice.textContent = scope.words;
        choice.selected = settings[key] === scope.value;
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

  // ---- Server Settings ----
  //
  // Everything that controls how the server works, kept in the database and
  // changed here by God — nobody else is ever sent this window. Changes are
  // held until Save, and Review shows exactly what will change before anything
  // is sent, because some of these turn things off for everybody.

  const SETTINGS = "server-settings";
  /** The last thing the server said, and what has been changed since. */
  let settingsView = null;
  let settingsEdits = {};
  let settingsTab = null;
  /** "edit", "review" (what Save will do) or "saved" (what it did). */
  let settingsPane = "edit";
  let settingsSaved = null;
  let settingsWanted = false;
  /**
   * Set when the window was asked for, so it comes to the front then and only
   * then. A save is answered with a redraw too — and a refusal with a dialog
   * just before it, which a window raised over it would hide.
   */
  let settingsRaise = false;

  function askSettings() {
    settingsWanted = true;
    settingsRaise = true;
    send({ type: "settings", action: "open" });
  }

  function showSettings(view) {
    settingsView = view;
    if (view.summary) {
      // Kept: what was asked for is now what the server holds.
      settingsEdits = {};
      settingsSaved = view.summary;
      settingsPane = "saved";
    }
    if (!settingsWanted && !windows.has(SETTINGS)) return;
    if (!windows.has(SETTINGS)) buildSettings();
    drawSettings();
    if (settingsRaise) raise(windows.get(SETTINGS));
    settingsRaise = false;
  }

  function shutSettings(close) {
    settingsWanted = false;
    settingsEdits = {};
    settingsPane = "edit";
    close();
  }

  /** A value as a person reads it; the server's own words for the same. */
  function settingShown(value) {
    if (value === null || value === undefined) return "(not set)";
    if (value === true) return "on";
    if (value === false) return "off";
    if (Array.isArray(value)) {
      if (!value.length) return "(none)";
      return value.map(function (w) {
        return w === "" || /\s/.test(w) ? JSON.stringify(w) : w;
      }).join(" ");
    }
    if (value === "") return "(empty)";
    return String(value);
  }

  /** What goes in a text box for a value, and back. */
  function settingText(row, value) {
    if (row.kind === "words") {
      const words = value || [];
      return words.some(function (w) { return w === "" || /\s/.test(w); })
        ? JSON.stringify(words)
        : words.join(" ");
    }
    return value === null || value === undefined ? "" : String(value);
  }

  function settingRows() {
    const out = [];
    for (const section of (settingsView && settingsView.sections) || []) {
      for (const row of section.rows) out.push(row);
    }
    return out;
  }

  /** Note one control's value, or forget it when it is back where it was. */
  function touchSetting(row, raw) {
    let same;
    if (row.kind === "bool") same = raw === !!row.value;
    else if (row.kind === "int") same = Number(raw) === row.value;
    else same = String(raw) === settingText(row, row.value);
    if (same) delete settingsEdits[row.key];
    else settingsEdits[row.key] = raw;
    drawSettingsFoot();
  }

  function buildSettings() {
    const made = makeWindow({
      key: SETTINGS,
      title: "Server Settings",
      className: "detail-profiles detail-settings",
      // The cross means what Cancel means.
      onClose: function () {
        settingsWanted = false;
        settingsEdits = {};
        settingsPane = "edit";
      },
    });
    opening.set(made.key, { type: "settings", action: "open" });

    const body = document.createElement("div");
    body.className = "profiles";
    const list = document.createElement("div");
    list.className = "profiles-list";
    list.setAttribute("role", "tablist");
    body.appendChild(list);
    const right = document.createElement("div");
    right.className = "profiles-detail";
    const rows = document.createElement("div");
    rows.className = "profiles-rows settings-rows";
    right.appendChild(rows);
    body.appendChild(right);
    made.body.appendChild(body);

    const foot = document.createElement("div");
    foot.className = "profiles-foot";
    const pending = document.createElement("span");
    pending.className = "profiles-pending";
    const keys = document.createElement("span");
    keys.className = "profiles-keys";
    const key = function (label, go, act) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = go ? "profiles-key profiles-go" : "profiles-key";
      button.textContent = label;
      button.addEventListener("click", act);
      keys.appendChild(button);
      return button;
    };
    const cancel = key("Cancel", false, function () {
      if (settingsPane === "review") {
        settingsPane = "edit";
        drawSettings();
        return;
      }
      shutSettings(made.close);
    });
    const review = key("Review", false, function () {
      settingsPane = "review";
      drawSettings();
    });
    const save = key("Save", true, function () {
      applySettings("apply");
    });
    const reload = key("Save and @reload", true, function () {
      applySettings("apply_reload");
    });
    reload.title =
      "Save, then replace the world so settings read at startup apply too. Nobody is disconnected.";
    foot.append(pending, keys);
    made.body.appendChild(foot);

    made.panel.settings = {
      list: list,
      rows: rows,
      pending: pending,
      cancel: cancel,
      review: review,
      save: save,
      reload: reload,
    };
    return made;
  }

  function applySettings(action) {
    if (!Object.keys(settingsEdits).length) return;
    send({ type: "settings", action: action, changes: settingsEdits });
  }

  function drawSettingsFoot() {
    const panel = windows.get(SETTINGS);
    if (!panel || !panel.settings) return;
    const parts = panel.settings;
    const count = Object.keys(settingsEdits).length;
    parts.pending.textContent =
      count === 0 ? "Nothing changed" : count === 1 ? "1 change not saved" : count + " changes not saved";
    parts.review.disabled = count === 0 || settingsPane === "review";
    parts.save.disabled = count === 0;
    parts.reload.disabled = count === 0;
    parts.cancel.textContent = settingsPane === "review" ? "Back" : "Cancel";
  }

  function drawSettings() {
    const panel = windows.get(SETTINGS);
    const view = settingsView;
    if (!panel || !panel.settings || !view) return;
    const parts = panel.settings;
    const sections = view.sections || [];
    if (!settingsTab || !sections.some(function (s) { return s.id === settingsTab; })) {
      settingsTab = sections.length ? sections[0].id : null;
    }

    parts.list.textContent = "";
    for (const section of sections) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "profiles-name";
      button.setAttribute("role", "tab");
      button.setAttribute(
        "aria-selected",
        String(settingsPane === "edit" && section.id === settingsTab)
      );
      const name = document.createElement("span");
      name.textContent = section.name;
      const changed = section.rows.filter(function (r) { return r.key in settingsEdits; }).length;
      const mark = document.createElement("span");
      mark.className = "profiles-held";
      mark.textContent = changed ? String(changed) : "";
      button.append(name, mark);
      button.addEventListener("click", function () {
        settingsTab = section.id;
        settingsPane = "edit";
        drawSettings();
      });
      parts.list.appendChild(button);
    }

    parts.rows.textContent = "";
    if (settingsPane === "review") drawSettingsReview(parts);
    else if (settingsPane === "saved") drawSettingsSaved(parts);
    else {
      const section = sections.find(function (s) { return s.id === settingsTab; });
      if (section) drawSettingsSection(parts, section);
    }
    drawSettingsFoot();
  }

  /** What Save will do, before it does it. */
  function drawSettingsReview(parts) {
    const wrap = document.createElement("div");
    wrap.className = "settings-summary";
    const head = document.createElement("p");
    head.className = "settings-lead";
    head.textContent = "Save will change these:";
    wrap.appendChild(head);
    for (const row of settingRows()) {
      if (!(row.key in settingsEdits)) continue;
      wrap.appendChild(settingChange(row.label, row.key, settingShown(row.value),
        heldShown(row, settingsEdits[row.key]), row.when));
    }
    parts.rows.appendChild(wrap);
  }

  /** A held change as a person reads it: typed text as typed. */
  function heldShown(row, raw) {
    if (typeof raw !== "string") return settingShown(raw);
    if (raw.trim() === "") return row.optional ? "(not set)" : "(empty)";
    return raw;
  }

  /** What the server says Save did. */
  function drawSettingsSaved(parts) {
    const wrap = document.createElement("div");
    wrap.className = "settings-summary";
    const head = document.createElement("p");
    head.className = "settings-lead";
    const saved = settingsSaved || [];
    head.textContent = saved.length
      ? "Saved. What changed:"
      : "Saved. Nothing was different from what the server already had.";
    wrap.appendChild(head);
    for (const change of saved) {
      wrap.appendChild(settingChange(change.label, change.key, change.old, change["new"], change.when));
    }
    parts.rows.appendChild(wrap);
  }

  function settingChange(label, key, before, after, when) {
    const line = document.createElement("div");
    line.className = "settings-change";
    const name = document.createElement("span");
    name.className = "settings-name";
    name.textContent = label;
    const code = document.createElement("code");
    code.textContent = key;
    const values = document.createElement("span");
    values.className = "settings-values";
    values.textContent = before + " \u2192 " + after;
    const applies = document.createElement("span");
    applies.className = "settings-when";
    applies.textContent = "applies " + when;
    line.append(name, code, values, applies);
    return line;
  }

  function drawSettingsSection(parts, section) {
    const wrap = document.createElement("div");
    wrap.className = "profiles-settings";
    for (const row of section.rows) {
      const line = document.createElement("div");
      line.className = row.key in settingsEdits ? "profiles-set profiles-touched" : "profiles-set";
      const words = document.createElement("label");
      words.textContent = row.label;
      words.title = row.key;
      const field = settingField(row);
      line.append(words, field);
      wrap.appendChild(line);
      const hint = document.createElement("p");
      hint.className = "profiles-hint";
      const said = [];
      if (row.doc) said.push(row.doc);
      if (row.kind === "file") said.push("Set in gom.toml: it is needed before there is a database to read.");
      else said.push("Applies " + row.when + ".");
      hint.textContent = said.join(" ");
      wrap.appendChild(hint);
    }
    parts.rows.appendChild(wrap);
  }

  /** The control for one setting, already showing any held change. */
  function settingField(row) {
    const held = row.key in settingsEdits;
    const now = held ? settingsEdits[row.key] : null;
    if (row.kind === "bool") {
      const box = profileBox(held ? now : row.value, false, "setting", row.key);
      box.querySelector("input").addEventListener("change", function (event) {
        touchSetting(row, event.target.checked);
      });
      return box;
    }
    if (row.kind === "choice") {
      const pick = document.createElement("select");
      for (const choice of row.choices || []) {
        const option = document.createElement("option");
        option.value = choice;
        option.textContent = choice;
        option.selected = (held ? now : row.value) === choice;
        pick.appendChild(option);
      }
      pick.addEventListener("change", function () {
        touchSetting(row, pick.value);
      });
      return pick;
    }
    const field = document.createElement("input");
    if (row.kind === "file") {
      field.type = "text";
      field.value = settingShown(row.value);
      field.disabled = true;
      return field;
    }
    if (row.kind === "int") {
      field.type = "number";
      field.min = String(row.min);
      field.max = String(row.max);
      field.step = "1";
      field.value = held ? now : row.value;
      field.addEventListener("input", function () {
        if (field.value === "") return;
        touchSetting(row, Number(field.value));
      });
      if (!row.unit) return field;
      const wrap = document.createElement("span");
      wrap.className = "settings-unit";
      const unit = document.createElement("span");
      unit.textContent = row.unit;
      wrap.append(field, unit);
      return wrap;
    }
    field.type = "text";
    field.value = held ? now : settingText(row, row.value);
    field.spellcheck = false;
    if (row.kind === "path" && row.optional) field.placeholder = "not set";
    if (row.kind === "words") field.placeholder = "none";
    field.addEventListener("input", function () {
      touchSetting(row, field.value);
    });
    return field;
  }

  // ---- Bans ----
  //
  // Who has been turned away for probing the server, and the way to let one
  // back in: tick the rows that are wrong and press Pardon. God's alone —
  // nobody else is ever sent this window.

  const BANS = "bans";
  let bansView = null;
  /** The hosts ticked, kept across redraws and refreshes. */
  let bansTicked = new Set();
  let bansWanted = false;
  let bansTimer = null;

  // ---- The Calendar ----
  //
  // Everybody's events and the viewer's own, in the viewer's own time zone:
  // the server deals only in seconds since the epoch, and every date and
  // time here is made from, or turned back into, one of those.

  const CALENDAR = "calendar";
  let calView = null;
  let calWanted = false;
  /** The month on show, as a year and a zero-based month. */
  let calMonth = null;
  /** The day picked, as a local `YYYY-MM-DD`. */
  let calDay = null;
  let calTimer = null;

  function askCalendar() {
    calWanted = true;
    send({ type: "calendar", action: "open" });
  }

  function showCalendar(view) {
    calView = view;
    if (!calWanted && !windows.has(CALENDAR)) return;
    if (!windows.has(CALENDAR)) buildCalendar();
    drawCalendar();
    if (calWanted) raise(windows.get(CALENDAR));
    calWanted = false;
  }

  function buildCalendar() {
    const made = makeWindow({
      key: CALENDAR,
      title: "Calendar",
      className: "detail-calendar",
      onClose: function () {
        if (calTimer) {
          stop(calTimer);
          calTimer = null;
        }
      },
    });
    opening.set(made.key, { type: "calendar", action: "open" });
    const body = document.createElement("div");
    body.className = "cal";
    made.body.appendChild(body);
    made.panel.calendar = { body: body };
    const today = new Date();
    if (!calMonth) calMonth = { y: today.getFullYear(), m: today.getMonth() };
    if (!calDay) calDay = dayKey(today);
    // What is due changes while the window is open, and so does "today" at
    // midnight: drawn again each minute.
    if (!calTimer) {
      calTimer = every(60000, function () {
        if (windows.has(CALENDAR)) drawCalendar();
      });
    }
  }

  function pad2(n) {
    return (n < 10 ? "0" : "") + n;
  }

  /** A local date as `YYYY-MM-DD`, which is what a date input speaks. */
  function dayKey(date) {
    return date.getFullYear() + "-" + pad2(date.getMonth() + 1) + "-" + pad2(date.getDate());
  }

  /** When an event is, said briefly: the time today, the day and time otherwise. */
  function eventWhen(secs) {
    const at = new Date(secs * 1000);
    const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    if (at.toDateString() === new Date().toDateString()) return time;
    return at.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" }) + " " + time;
  }

  /** Every event the viewer can see, soonest first, each with its local day. */
  function calEvents() {
    if (!calView) return [];
    const all = [].concat(calView.global || [], calView.mine || []);
    for (const event of all) event.day = dayKey(new Date(event.at * 1000));
    all.sort(function (a, b) {
      return a.at - b.at;
    });
    return all;
  }

  function drawCalendar() {
    const panel = windows.get(CALENDAR);
    if (!panel || !panel.calendar || !calView) return;
    const body = panel.calendar.body;
    body.textContent = "";
    const events = calEvents();
    body.appendChild(calHead());
    body.appendChild(calGrid(events));
    body.appendChild(calDayList(events));
    if (calView.may_add) body.appendChild(calAddForm());
    body.appendChild(calUpcoming(events));
  }

  function calButton(label, title, run) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "cal-nav";
    button.textContent = label;
    button.title = title;
    button.setAttribute("aria-label", title);
    button.addEventListener("click", run);
    return button;
  }

  function calHead() {
    const head = document.createElement("div");
    head.className = "cal-head";
    const shown = new Date(calMonth.y, calMonth.m, 1);
    const label = document.createElement("span");
    label.className = "cal-month";
    label.textContent = shown.toLocaleDateString([], { month: "long", year: "numeric" });
    head.appendChild(calButton("◀", "The month before", function () {
      calMonth = { y: new Date(calMonth.y, calMonth.m - 1, 1).getFullYear(), m: new Date(calMonth.y, calMonth.m - 1, 1).getMonth() };
      drawCalendar();
    }));
    head.appendChild(label);
    head.appendChild(calButton("▶", "The month after", function () {
      calMonth = { y: new Date(calMonth.y, calMonth.m + 1, 1).getFullYear(), m: new Date(calMonth.y, calMonth.m + 1, 1).getMonth() };
      drawCalendar();
    }));
    head.appendChild(calButton("Today", "Back to today", function () {
      const today = new Date();
      calMonth = { y: today.getFullYear(), m: today.getMonth() };
      calDay = dayKey(today);
      drawCalendar();
    }));
    return head;
  }

  /** The month as a grid of days, Monday first, with a dot per calendar that has something that day. */
  function calGrid(events) {
    const grid = document.createElement("div");
    grid.className = "cal-grid";
    grid.setAttribute("role", "grid");
    // A known Monday, for the names of the days in the viewer's language.
    const monday = new Date(2024, 0, 1);
    for (let i = 0; i < 7; i++) {
      const name = document.createElement("span");
      name.className = "cal-weekday";
      name.textContent = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + i)
        .toLocaleDateString([], { weekday: "short" });
      grid.appendChild(name);
    }
    const first = new Date(calMonth.y, calMonth.m, 1);
    // Back to the Monday on or before the first of the month.
    const start = new Date(first.getFullYear(), first.getMonth(), first.getDate() - ((first.getDay() + 6) % 7));
    const today = dayKey(new Date());
    for (let i = 0; i < 42; i++) {
      const date = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i);
      const key = dayKey(date);
      const cell = document.createElement("button");
      cell.type = "button";
      cell.className = "cal-day";
      cell.setAttribute("role", "gridcell");
      cell.dataset.day = key;
      if (date.getMonth() !== calMonth.m) cell.classList.add("cal-other");
      if (key === today) cell.classList.add("cal-today");
      if (key === calDay) cell.classList.add("cal-picked");
      cell.textContent = String(date.getDate());
      cell.title = date.toLocaleDateString([], { weekday: "long", month: "long", day: "numeric" });
      const dots = document.createElement("span");
      dots.className = "cal-dots";
      let global = false;
      let mine = false;
      for (const event of events) {
        if (event.day !== key) continue;
        if (event.calendar === "global") global = true;
        else mine = true;
      }
      if (global) dots.appendChild(calDot("global"));
      if (mine) dots.appendChild(calDot("mine"));
      cell.appendChild(dots);
      cell.addEventListener("click", function () {
        calDay = key;
        if (date.getMonth() !== calMonth.m) calMonth = { y: date.getFullYear(), m: date.getMonth() };
        drawCalendar();
      });
      grid.appendChild(cell);
    }
    return grid;
  }

  function calDot(which) {
    const dot = document.createElement("span");
    dot.className = "cal-dot cal-dot-" + which;
    return dot;
  }

  function calSection(text) {
    const heading = document.createElement("h3");
    heading.className = "cal-section";
    heading.textContent = text;
    return heading;
  }

  /** The day picked: everything on it, with what can be done to each. */
  function calDayList(events) {
    const wrap = document.createElement("div");
    wrap.className = "cal-list";
    const picked = new Date(calDay + "T00:00");
    wrap.appendChild(calSection(picked.toLocaleDateString([], { weekday: "long", month: "long", day: "numeric" })));
    const todays = events.filter(function (event) {
      return event.day === calDay;
    });
    if (!todays.length) {
      const empty = document.createElement("p");
      empty.className = "cal-empty";
      empty.textContent = "Nothing on this day.";
      wrap.appendChild(empty);
      return wrap;
    }
    for (const event of todays) wrap.appendChild(calRow(event, false));
    return wrap;
  }

  function calRow(event, brief) {
    const row = document.createElement("div");
    row.className = "cal-event cal-" + event.calendar;
    const time = document.createElement("span");
    time.className = "cal-time";
    time.textContent = brief
      ? eventWhen(event.at)
      : new Date(event.at * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    const title = document.createElement("span");
    title.className = "cal-title";
    title.textContent = event.title;
    const meta = document.createElement("span");
    meta.className = "cal-meta";
    const bits = [event.minutes + " min"];
    if (event.where) bits.push(event.where);
    bits.push(event.calendar === "global" ? "everybody's, by " + event.by : "yours");
    if (event.calendar === "global" && event.yes && event.yes.length) {
      bits.push("going: " + event.yes.join(", "));
    }
    meta.textContent = bits.join(" · ");
    row.append(time, title, meta);
    if (brief) return row;

    const keys = document.createElement("span");
    keys.className = "cal-keys";
    if (event.calendar === "global" && calView.may_rsvp) {
      for (const answer of ["yes", "no"]) {
        const go = document.createElement("button");
        go.type = "button";
        go.className = "cal-go" + (event.answer === answer ? " on" : "");
        go.textContent = answer === "yes" ? "Going" : "Not going";
        go.addEventListener("click", function () {
          send({ type: "calendar", action: "rsvp", calendar: "global", id: event.id, answer: answer });
        });
        keys.appendChild(go);
      }
    }
    if (event.may_remove) {
      const drop = document.createElement("button");
      drop.type = "button";
      drop.className = "cal-drop";
      drop.textContent = "Remove";
      drop.addEventListener("click", function () {
        if (!confirm('Take "' + event.title + '" off the calendar?')) return;
        send({ type: "calendar", action: "remove", calendar: event.calendar, id: event.id });
      });
      keys.appendChild(drop);
    }
    if (keys.childNodes.length) row.appendChild(keys);
    return row;
  }

  function calField(parent, make, wide) {
    const field = make();
    if (wide) field.classList.add("cal-wide");
    parent.appendChild(field);
    return field;
  }

  function calSelect(label, choices, picked) {
    const select = document.createElement("select");
    select.setAttribute("aria-label", label);
    select.title = label;
    for (const choice of choices) {
      const option = document.createElement("option");
      option.value = String(choice[0]);
      option.textContent = choice[1];
      if (choice[0] === picked) option.selected = true;
      select.appendChild(option);
    }
    return select;
  }

  /** Putting something on: the day picked, the next whole hour, an hour long. */
  function calAddForm() {
    const sheet = document.createElement("form");
    sheet.className = "cal-form";
    sheet.appendChild(calSection("Add an event"));
    sheet.lastChild.classList.add("cal-wide");
    const title = calField(sheet, function () {
      const input = document.createElement("input");
      input.type = "text";
      input.maxLength = 120;
      input.placeholder = "What";
      input.setAttribute("aria-label", "What");
      input.required = true;
      return input;
    }, true);
    const date = calField(sheet, function () {
      const input = document.createElement("input");
      input.type = "date";
      input.value = calDay;
      input.setAttribute("aria-label", "Day");
      input.required = true;
      return input;
    });
    const time = calField(sheet, function () {
      const input = document.createElement("input");
      input.type = "time";
      const next = new Date();
      next.setMinutes(0, 0, 0);
      next.setHours(next.getHours() + 1);
      input.value = pad2(next.getHours()) + ":" + pad2(next.getMinutes());
      input.setAttribute("aria-label", "Time");
      input.required = true;
      return input;
    });
    const minutes = calField(sheet, function () {
      return calSelect("How long", [
        [15, "15 minutes"], [30, "30 minutes"], [60, "1 hour"], [90, "1½ hours"],
        [120, "2 hours"], [180, "3 hours"], [240, "4 hours"], [1440, "All day"],
      ], 60);
    });
    const remind = calField(sheet, function () {
      return calSelect("Remind", [
        [0, "No reminder"], [5, "Remind 5 min before"], [15, "Remind 15 min before"],
        [30, "Remind 30 min before"], [60, "Remind an hour before"], [1440, "Remind a day before"],
      ], 15);
    });
    const where = calField(sheet, function () {
      const input = document.createElement("input");
      input.type = "text";
      input.maxLength = 80;
      input.placeholder = "Where (optional)";
      input.setAttribute("aria-label", "Where");
      return input;
    }, !calView.may_post);
    let which = null;
    if (calView.may_post) {
      which = calField(sheet, function () {
        return calSelect("Whose calendar", [["mine", "My calendar"], ["global", "Everybody's calendar"]], "mine");
      });
    }
    const add = document.createElement("button");
    add.type = "submit";
    add.className = "profiles-key profiles-go cal-add";
    add.textContent = "Add";
    sheet.appendChild(add);
    sheet.addEventListener("submit", function (event) {
      event.preventDefault();
      const when = new Date(date.value + "T" + time.value);
      if (!title.value.trim() || !date.value || !time.value || isNaN(when.getTime())) return;
      send({
        type: "calendar",
        action: "add",
        calendar: which ? which.value : "mine",
        title: title.value,
        at: Math.floor(when.getTime() / 1000),
        minutes: Number(minutes.value),
        remind: Number(remind.value),
        where: where.value,
      });
      calDay = date.value;
      const shown = new Date(date.value + "T00:00");
      calMonth = { y: shown.getFullYear(), m: shown.getMonth() };
    });
    return sheet;
  }

  /** The week ahead, whichever month is on show. */
  function calUpcoming(events) {
    const wrap = document.createElement("div");
    wrap.className = "cal-list";
    wrap.appendChild(calSection("The week ahead"));
    const now = Date.now() / 1000;
    const week = events.filter(function (event) {
      return event.at + event.minutes * 60 >= now && event.at < now + 7 * 24 * 3600;
    });
    if (!week.length) {
      const empty = document.createElement("p");
      empty.className = "cal-empty";
      empty.textContent = "Nothing in the next seven days.";
      wrap.appendChild(empty);
      return wrap;
    }
    for (const event of week) {
      const row = calRow(event, true);
      row.classList.add("cal-brief");
      row.addEventListener("click", function () {
        calDay = event.day;
        const shown = new Date(event.at * 1000);
        calMonth = { y: shown.getFullYear(), m: shown.getMonth() };
        drawCalendar();
      });
      wrap.appendChild(row);
    }
    return wrap;
  }

  function askBans() {
    bansWanted = true;
    send({ type: "bans", action: "open" });
  }

  function showBans(view) {
    bansView = view;
    if (!bansWanted && !windows.has(BANS)) return;
    if (!windows.has(BANS)) buildBans();
    drawBans();
    if (bansWanted) raise(windows.get(BANS));
    bansWanted = false;
  }

  function buildBans() {
    const made = makeWindow({
      key: BANS,
      title: "Bans",
      className: "detail-profiles detail-bans",
      onClose: function () {
        bansTicked = new Set();
        if (bansTimer) {
          stop(bansTimer);
          bansTimer = null;
        }
      },
    });
    opening.set(made.key, { type: "bans", action: "open" });

    const rows = document.createElement("div");
    rows.className = "profiles-rows bans-rows";
    made.body.appendChild(rows);

    const foot = document.createElement("div");
    foot.className = "profiles-foot";
    const pending = document.createElement("span");
    pending.className = "profiles-pending";
    const keys = document.createElement("span");
    keys.className = "profiles-keys";
    const whitelist = document.createElement("button");
    whitelist.type = "button";
    whitelist.className = "profiles-key";
    whitelist.textContent = "Whitelist\u2026";
    whitelist.title = "Opens Server Settings, where the never-ban list and the ban length live.";
    whitelist.addEventListener("click", function () {
      askSettings();
    });
    const pardon = document.createElement("button");
    pardon.type = "button";
    pardon.className = "profiles-key profiles-go";
    pardon.textContent = "Pardon";
    pardon.addEventListener("click", function () {
      if (!bansTicked.size) return;
      send({ type: "bans", action: "pardon", hosts: Array.from(bansTicked) });
      bansTicked = new Set();
    });
    keys.append(whitelist, pardon);
    foot.append(pending, keys);
    made.body.appendChild(foot);
    made.panel.bans = { rows: rows, pending: pending, pardon: pardon };

    // The table ages while it is open — bans run out, scanners arrive — so
    // it asks again now and then. Ticks survive a redraw, and `every` is
    // what lets a desktop swap stop the timer with everything else.
    if (!bansTimer) {
      bansTimer = every(10000, function () {
        if (windows.has(BANS)) send({ type: "bans", action: "open" });
      });
    }
  }

  function drawBansFoot(parts) {
    const n = bansTicked.size;
    parts.pending.textContent =
      n === 0 ? "Tick an address banned in error" : n === 1 ? "1 address ticked" : n + " addresses ticked";
    parts.pardon.disabled = n === 0;
  }

  function drawBans() {
    const panel = windows.get(BANS);
    const view = bansView;
    if (!panel || !panel.bans || !view) return;
    const parts = panel.bans;
    parts.rows.textContent = "";
    const wrap = document.createElement("div");
    wrap.className = "settings-summary";

    const lead = document.createElement("p");
    lead.className = "settings-lead";
    const rows = view.rows || [];
    lead.textContent = !view.enabled
      ? "Banning is switched off in Server Settings. The table is kept, but nobody is refused."
      : rows.length === 0
        ? "Nobody is banned."
        : rows.length === 1
          ? "1 address is banned. New bans last " + view.ban_hours + "h."
          : rows.length + " addresses are banned. New bans last " + view.ban_hours + "h.";
    wrap.appendChild(lead);

    for (const row of rows) {
      const line = document.createElement("div");
      line.className = "settings-change bans-row";
      const tick = profileBox(bansTicked.has(row.host), false, "host", row.host);
      tick.classList.add("bans-tick");
      tick.querySelector("input").addEventListener("change", function (event) {
        if (event.target.checked) bansTicked.add(row.host);
        else bansTicked.delete(row.host);
        drawBansFoot(parts);
      });
      const name = document.createElement("span");
      name.className = "settings-name";
      name.textContent = row.host;
      const left = document.createElement("code");
      left.textContent = row.left + " left";
      const why = document.createElement("span");
      why.className = "settings-values";
      why.textContent = row.url + " matched " + row.pattern;
      line.append(tick, name, left, why);
      wrap.appendChild(line);
    }

    const watched = view.watched || [];
    if (watched.length) {
      const head = document.createElement("p");
      head.className = "settings-lead";
      head.textContent =
        "Watched shapes — stored as a pattern once " + view.learn_after + " different addresses ask:";
      wrap.appendChild(head);
      for (const shape of watched) {
        const line = document.createElement("div");
        line.className = "settings-change";
        const name = document.createElement("span");
        name.className = "settings-name";
        name.textContent = shape.pattern;
        const count = document.createElement("span");
        count.className = "settings-when";
        count.textContent =
          shape.count + " of " + view.learn_after + " address(es) so far";
        line.append(name, count);
        wrap.appendChild(line);
      }
    }
    parts.rows.appendChild(wrap);
    // A host that was pardoned or expired takes its tick with it.
    const still = new Set(rows.map(function (r) { return r.host; }));
    for (const host of Array.from(bansTicked)) {
      if (!still.has(host)) bansTicked.delete(host);
    }
    drawBansFoot(parts);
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
  /** The number YouTube gave with its refusal, which says why. */
  let tubeRefusedCode = 0;
  /**
   * Whether this server will fetch a copy of what YouTube refuses. Said in the
   * hello: off when the operator has named no program to fetch with.
   */
  const downloads = { enabled: false };
  /**
   * Per player, whether this person may add tracks to it. Said to them alone
   * when its window opens, because the room's `sound` event is the same for
   * everybody in the room and this is not.
   */
  const soundRights = new Map();

  /**
   * The entry highlighted in each player's list, by player.
   *
   * The highlighted entry is the one the buttons and the handle work. While
   * the room is on a player the highlight is whatever the room is playing,
   * and follows it; once it stops, the highlight stays where it was, so the
   * window opens on the last one highlighted and play starts it again.
   * Kept in this browser as well, so a reload still knows.
   */
  const soundPicked = new Map();
  const PICKED_STORE = "gom.picked";

  function loadPicked() {
    let saved = null;
    try {
      saved = JSON.parse(localStorage.getItem(PICKED_STORE) || "null");
    } catch (e) {
      // Blocked storage: the highlight is forgotten on a reload, and that is all.
      saved = null;
    }
    if (!saved || typeof saved !== "object") return;
    for (const key of Object.keys(saved)) {
      if (Number.isInteger(saved[key]) && saved[key] >= 0) soundPicked.set(key, saved[key]);
    }
  }
  loadPicked();

  /** Highlight an entry, and remember it. */
  function pick(dbref, index) {
    const key = String(dbref);
    if (soundPicked.get(key) === index) return;
    soundPicked.set(key, index);
    try {
      localStorage.setItem(PICKED_STORE, JSON.stringify(Object.fromEntries(soundPicked)));
    } catch (e) {
      // Nothing to do.
    }
  }

  /**
   * Which entry is highlighted in this list: the one remembered, if it is
   * still there and may be played — the last, if the list has grown shorter
   * than it — and otherwise the first that may.
   */
  function pickedIn(dbref, tracks) {
    let held = soundPicked.get(String(dbref));
    if (typeof held === "number" && held >= tracks.length) held = tracks.length - 1;
    if (typeof held === "number" && tracks[held] && !tracks[held].waiting) return held;
    const first = tracks.findIndex(function (track) {
      return !track.waiting;
    });
    return first >= 0 ? first : null;
  }

  /** Whether the room is on this player, playing or paused. */
  function onDeck(dbref) {
    return (
      !!heard &&
      String(heard.dbref) === String(dbref) &&
      heard.track !== null &&
      heard.track !== undefined
    );
  }
  /** Per player and video, what the world last said about a copy of it. */
  const copyNotes = new Map();
  /** The pending "did it actually start?" check. */
  let tubeWatch = null;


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
          // The screen is only put over a window while it is holding that
          // window's video, and which video it is holding changes here. 1 is
          // playing and 3 is buffering: both mean the new one has arrived, and
          // without this the picture stayed parked in the corner until
          // something else happened to move a window.
          if (event.data === 1 || event.data === 3) fitScreens();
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
        onError: function (event) {
          // An upload can forbid being embedded, and there is nothing to be
          // done about it here — but a player that simply sat there would
          // look broken rather than refused.
          tubeRefusedCode = (event && event.data) || 0;
          tubeRefused = refusalIn(tubeRefusedCode);
          drawSound();
        },
      },
    });
  }

  /**
   * What YouTube's refusal means, in words.
   *
   * Its player gives a number. 100 is a video that is private or gone, and 2
   * an address it cannot read; everything else that reaches here — 101 and
   * 150 above all — is the owner saying "only on YouTube".
   */
  function refusalIn(code) {
    if (code === 100) return "YouTube says that video is private, or not there any more.";
    if (code === 2) return "YouTube cannot make sense of that link.";
    return "YouTube will not let that one play outside its own site.";
  }

  /**
   * Whether a copy would get round the refusal: not for a video that is gone,
   * which there is no copy of either.
   */
  function copyWouldHelp(code) {
    return code !== 100 && code !== 2;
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
        seekVimeo(soundShouldBe());
        vimeoPlayer.play().catch(function () {
          needsAClick = true;
          drawSound();
        });
      });
      return;
    }
    if (!vimeoReady) return;
    if (
      Math.abs(vimeoAt - should) > HARD_SEEK_AT &&
      performance.now() - lastSeekAt >= SEEK_SETTLE_MS
    ) {
      seekVimeo(should);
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
  /**
   * What kind of thing a track is, as the server read it.
   *
   * `youtube`, `vimeo`, `hls`, `video` or `audio`. The page used to work this
   * out itself with four families of regular expression over the same text —
   * and the comment on the one it kept conceded the point: the server has
   * nothing to go on for a written address but its text, and neither has the
   * page. Only one of them needs to know.
   */
  function kindOf(track) {
    return (track && track.kind) || "audio";
  }

  /** The id inside a YouTube address, or nothing if it is not one. */
  function youtubeId(track) {
    return kindOf(track) === "youtube" ? track.id || "" : "";
  }

  /** The same for Vimeo. */
  function vimeoId(track) {
    return kindOf(track) === "vimeo" ? track.id || "" : "";
  }

  /** A live stream, which needs a player a browser may not have. */
  function isHls(track) {
    return kindOf(track) === "hls";
  }

  /** A live radio station: ours to play, never ours to seek. */
  function isRadio(track) {
    return kindOf(track) === "radio";
  }

  /** Whether there is anything to look at, as opposed to only to hear. */
  function watchable(track) {
    return !!track && kindOf(track) !== "audio" && !isRadio(track);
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
    // Only the player carrying this track is in view. The other two are each
    // as tall as the screen, so left where they are they sit stacked above
    // it: the screen showed YouTube's empty black box while our own video
    // played out of sight below it, and Vimeo's was hidden the same way.
    showOnly(engineFor(track));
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
    const ours = videoBox && videoBox.videoWidth > 0 && !youtubeId(track);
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
    const video = youtubeId(track);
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
   * Whether the screen is holding *this* track, and so worth covering the
   * stage with.
   *
   * This asked whether the engine existed, which is not the same question and
   * is the bug a new media object arrived with: the screen is one iframe
   * reused by every media window, `stopTube` only pauses it, and a paused
   * player keeps the frame of whatever it showed last. So opening a second
   * jukebox moved the first one's video into its window — and suppressed the
   * poster for the video it was actually about, because a poster is only
   * drawn where the screen has nothing to put over it.
   *
   * An engine that has never been asked for anything is an empty black box,
   * which is the case this got right and still does.
   */
  function screenHasSomething(track) {
    if (!track) return false;
    const tube = youtubeId(track);
    if (tube) {
      if (!tubePlayer || !tubeReady || !tubePlayer.getVideoData) return false;
      const showing = tubePlayer.getVideoData();
      return !!showing && showing.video_id === tube;
    }
    const vimeo = vimeoId(track);
    if (vimeo) return !!vimeoPlayer && vimeoFor === vimeo;
    if (!videoBox || !videoBox.src) return false;
    // As the browser resolves it, or a relative `/sound/5` would never equal
    // the absolute address the element reports back.
    return videoBox.src === new URL(track.src, location.href).href;
  }

  /** Every media window: shape its hole, then put the screen over it. */
  function fitScreens() {
    for (const panel of document.querySelectorAll(".detail-sound")) fitStage(panel);
    placeScreen();
  }

  /** Which of the three players a track plays in. */
  function engineFor(track) {
    if (youtubeId(track)) return tube;
    if (vimeoId(track)) return vimeoBox;
    return videoBox;
  }

  /**
   * Take every player but this one out of the screen's way.
   *
   * With a class (see `.idle` in the stylesheet) rather than `display: none`,
   * for the reason the screen itself is never hidden that way: a frame that is
   * not rendered is one some browsers will not play.
   */
  function showOnly(engine) {
    for (const box of [tube, vimeoBox, videoBox]) {
      if (box) box.classList.toggle("idle", box !== engine);
    }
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
    let fresh = false;
    if (isHls(track)) {
      if (!followHls(want)) return;
    } else {
      stopHls();
      if (videoBox.src !== want) {
        videoBox.src = want;
        fresh = true;
      }
    }
    // As the audio element: a new film starts where the room is, and one
    // already playing is only moved for a real gap, never while it buffers.
    if (fresh) seekPlayer(videoBox, should);
    else if (Math.abs(videoBox.currentTime - should) > HARD_SEEK_AT && settled(videoBox)) {
      seekPlayer(videoBox, should);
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
    const playing = playingTrack();
    if (!playing) return;
    // A link that plays as its copy: the copy is what the world is about to
    // say, so it is the copy the click is spent on, not YouTube.
    const track = standIn(playing);
    if (track !== playing) {
      startOurs(track);
      return;
    }
    if (youtubeId(track)) {
      if (tubePlayer && tubeReady && tubePlayer.playVideo) tubePlayer.playVideo();
      return;
    }
    if (vimeoId(track)) {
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
    if (youtubeId(track) || vimeoId(track)) return;
    if (!watchable(track) || isHls(track)) return;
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
      tubeRefusedCode = 0;
      lastSeekAt = performance.now();
      tubePlayer.loadVideoById({ videoId: id, startSeconds: Math.max(0, should) });
      // A new video brings its own captions with it.
      hushCaptions();
      watchTubeStart();
      return;
    }
    if (Math.abs(tubePlayer.getCurrentTime() - should) > HARD_SEEK_AT && tubeSettled()) {
      seekTube(should);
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

  /**
   * Past this many seconds apart, a listener is put where the room is; under
   * it, they are caught up by playing a little fast or slow.
   *
   * It was half a second, checked on every report from the room. The room's
   * clock runs on while a player waits for data, so every stall became a gap,
   * the seek that closed it asked for more data and stalled again, and
   * somebody on a slow connection heard the track skip over and over.
   */
  const HARD_SEEK_AT = 3;
  /** How long a seek of ours is given to land before another is considered. */
  const SEEK_SETTLE_MS = 8000;
  /** When we last moved a player ourselves, on the clock that does not step. */
  let lastSeekAt = -Infinity;

  function hearSound(view) {
    const before = heard;
    // Where the last report said this track would be by now. A report that
    // disagrees is the room's own clock moving — somebody dragged the handle,
    // or something else began — and that is followed at once, whenever the
    // last seek of ours was.
    const expected = soundShouldBe();
    if (
      !before ||
      before.dbref !== view.dbref ||
      before.track !== view.track ||
      Math.abs((view.at || 0) - expected) > 1
    ) {
      lastSeekAt = -Infinity;
    }
    heard = view;
    heardAt = performance.now();
    // Whatever the room is on is the highlighted entry, whoever chose it.
    if (!view.review && typeof view.track === "number") pick(view.dbref, view.track);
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
   * Whatever is playing, and failing that the highlighted entry, which is
   * what `play` would reach for — so a window opened on a playlist nobody
   * has touched yet has something to show a picture of. An approval queue is left out: it is a
   * list of things to judge one at a time, not a playlist with a next.
   */
  function trackOnDeck() {
    const playing = playingTrack();
    if (playing) return playing;
    if (!heard || heard.review) return null;
    // The highlighted entry, which is what play would start.
    const picked = pickedIn(heard.dbref, heard.tracks || []);
    if (picked !== null) return standIn(heard.tracks[picked]);
    for (const one of heard.tracks || []) {
      if (!one.waiting) return standIn(one);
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
    return track ? youtubeId(track) : "";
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
      // A relay connection is a seat at the station: let it go when nothing
      // should be heard, and rejoin at the live edge on the next play.
      if (jukebox.src.indexOf("/radio/") !== -1) {
        jukebox.removeAttribute("src");
        jukebox.load();
      }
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
    if (!youtubeId(track) && !vimeoId(track) && watchable(track)) {
      if (!jukebox.paused) jukebox.pause();
      stopTube();
      stopVimeo();
      followVideo(track, soundShouldBe());
      placeScreen();
      return;
    }
    stopVideo();
    const onVimeo = vimeoId(track);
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
    const video = youtubeId(track);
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
    const fresh = jukebox.src !== want;
    if (fresh) jukebox.src = want;
    // A live stream has no clock to agree about: wherever the element is IS
    // now, and a seek would only stall it.
    if (!isRadio(track)) {
      const should = soundShouldBe();
      // A new track starts where the room is. Before anything has loaded,
      // this is where loading begins rather than a jump anybody hears.
      if (fresh) seekTo(should);
      else if (Math.abs(jukebox.currentTime - should) > HARD_SEEK_AT && settled(jukebox)) {
        seekTo(should);
      }
    }
    if (jukebox.paused) {
      const started = jukebox.play();
      if (started && started.catch) {
        started.catch(function () {
          // Not a failure. A browser will not play sound at somebody who has
          // not touched the page yet, and one click is the whole cure — so
          // say so where they can see it, and take the next click as it.
          needsAClick = true;
          drawSound();
          if (heard && heard.playing) offerTheControls(heard, null);
        });
      }
    }
  }

  /**
   * The next thing they do, anywhere, starts what the room is playing.
   *
   * A browser that refused to start sound at somebody who had not touched the
   * page allows it from inside the next press or key, so the press that
   * raises a window or focuses the box is also the one that lets the room be
   * heard. Somebody arriving in a room with music on is not asked to find the
   * play button first.
   */
  function hearOnTheNextTouch() {
    if (!needsAClick || !heard || !heard.playing) return;
    needsAClick = false;
    followSound();
  }
  bind(document, "pointerdown", hearOnTheNextTouch, true);
  bind(document, "keydown", hearOnTheNextTouch, true);

  /** Seek, and survive a browser that is not ready to be seeked yet. */
  function seekTo(seconds) {
    seekPlayer(ourPlayer(), seconds);
  }

  /** Seek one of our elements, and remember that we did. */
  function seekPlayer(player, seconds) {
    if (!player) return;
    lastSeekAt = performance.now();
    try {
      player.currentTime = Math.max(0, seconds);
    } catch (e) {
      // Nothing loaded far enough to seek into. The next report will try again.
    }
  }

  /**
   * Whether one of our elements may be corrected at all right now.
   *
   * Not while it is seeking; not while it is playing but starved for data —
   * it is behind *because* it is waiting, and a seek would only wait again;
   * and not until the last seek of ours has had time to land.
   */
  function settled(player) {
    if (!player || player.seeking) return false;
    if (!player.paused && player.readyState < 3) return false;
    return performance.now() - lastSeekAt >= SEEK_SETTLE_MS;
  }

  /** The same question of YouTube's player, which says when it is buffering. */
  function tubeSettled() {
    if (tubePlayer.getPlayerState && tubePlayer.getPlayerState() === 3) return false;
    return performance.now() - lastSeekAt >= SEEK_SETTLE_MS;
  }

  /** Put YouTube's player at a time, and remember that we did. */
  function seekTube(seconds) {
    lastSeekAt = performance.now();
    tubePlayer.seekTo(Math.max(0, seconds), true);
  }

  /** Put Vimeo's player at a time, and remember that we did. */
  function seekVimeo(seconds) {
    lastSeekAt = performance.now();
    vimeoPlayer.setCurrentTime(Math.max(0, seconds)).catch(function () {});
  }

  /**
   * Keep this listener with the rest of the room.
   *
   * A hard seek is audible, so it is kept for real divergence — a tab that was
   * in the background with its timers throttled, or somebody who joined late.
   * Anything smaller is nudged by running three per cent fast or slow until
   * it has caught up, which keeps its pitch and which nobody notices. A player
   * that is waiting for data is left to wait: it is behind because it is
   * buffering, and seeking would only make it buffer again.
   */
  function keepInStep() {
    if (!heard || !heard.playing) return;
    // A station is live: everybody hearing it is in step by nature, and the
    // constant corrections below would fight the stream.
    if (isRadio(playingTrack())) return;
    // Their player answers in promises, so where it is has to be kept as it is
    // reported rather than asked for when it is wanted. Corrected by seeking,
    // like YouTube and for the same reason.
    const track = playingTrack();
    if (track && vimeoId(track)) {
      if (!vimeoPlayer || !vimeoReady) return;
      if (
        Math.abs(vimeoAt - soundShouldBe()) > HARD_SEEK_AT &&
        performance.now() - lastSeekAt >= SEEK_SETTLE_MS
      ) {
        seekVimeo(soundShouldBe());
      }
      return;
    }
    if (tubeNow()) {
      // Their player takes a rate, but not reliably and not quietly, so a
      // YouTube track is only ever corrected by seeking — and only when it has
      // drifted far enough that a seek is the lesser noise.
      if (!tubePlayer || !tubeReady || !tubePlayer.getCurrentTime) return;
      if (
        Math.abs(tubePlayer.getCurrentTime() - soundShouldBe()) > HARD_SEEK_AT &&
        tubeSettled()
      ) {
        seekTube(soundShouldBe());
      }
      return;
    }
    // Whichever of ours is carrying the track. A video plays its own sound, so
    // it is kept in step exactly as the audio element is — the correction is
    // about the clock, not about whether there is a picture.
    const playing = ourPlayer();
    if (!playing || playing.paused || !settled(playing)) return;
    const drift = playing.currentTime - soundShouldBe();
    if (Math.abs(drift) > HARD_SEEK_AT) {
      seekTo(soundShouldBe());
      playing.playbackRate = 1;
      return;
    }
    // Twelve hundredths of a second closed per check, which is less than the
    // band either side of zero: a nudge never overshoots into the opposite one.
    playing.playbackRate = Math.abs(drift) > 0.15 ? (drift > 0 ? 0.97 : 1.03) : 1;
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
    if (!track || youtubeId(track) || vimeoId(track)) return null;
    return watchable(track) ? videoBox : jukebox;
  }

  every(4000, keepInStep);

  bind(jukebox, "ended", function () {
    if (!heard) return;
    // A live stream ending is a hiccup, not a track finishing: try once to
    // rejoin at the live edge, and failing that, say so and wait for a press.
    if (isRadio(playingTrack())) {
      retuneSoon();
      return;
    }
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

  bind(jukebox, "error", function () {
    if (isRadio(playingTrack())) retuneSoon();
  });

  /** One quiet try to rejoin a dropped station, then an honest note. */
  let retuning = null;
  let stationQuiet = false;
  function retuneSoon() {
    if (retuning) return;
    retuning = after(3000, function () {
      retuning = null;
      if (!heard || !heard.playing || !isRadio(playingTrack())) return;
      jukebox.load();
      const started = jukebox.play();
      if (started && started.catch) {
        started.catch(function () {
          stationQuiet = true;
          drawSound();
        });
      }
    });
  }

  /** Once the length is known the bar can be drawn against something. */
  bind(jukebox, "loadedmetadata", drawSound);
  bind(jukebox, "playing", function () {
    if (stationQuiet) {
      stationQuiet = false;
      drawSound();
    }
  });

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

    // A copy of what YouTube refuses to play here: the offer of one, how the
    // asking is going, or that there is one already. Built once and only shown
    // or hidden after, because the window is redrawn four times a second while
    // something plays, and a button replaced between being pressed and being
    // let go never hears the click.
    //
    // Finding a station is not here: it lives in the player's properties,
    // beside the text it writes into.
    const copy = document.createElement("div");
    copy.className = "sound-copy";
    copy.hidden = true;
    const ask = document.createElement("button");
    ask.type = "button";
    ask.className = "sound-key sound-small sound-copy-ask";
    ask.textContent = "Get a copy";
    ask.title = "Have this server fetch a copy from YouTube and add it to this player";
    ask.addEventListener("click", function () {
      if (ask.dataset.track) {
        const at = Number(ask.dataset.track);
        const copy = heard && (heard.tracks || [])[at];
        needsAClick = false;
        if (copy) startOurs(copy);
        tellJukebox("play", { track: at });
        return;
      }
      const id = ask.dataset.video;
      if (!id) return;
      // Typed on their behalf, so every rule is the command's. Quiet, as
      // everything the page sends for a click is: a refusal comes back as a
      // window, and how it is going comes back as a `download` event.
      send({
        type: "cmd",
        line: "@download #" + dbref + "=https://www.youtube.com/watch?v=" + id,
        quiet: true,
      });
    });
    const told = document.createElement("span");
    told.className = "sound-copy-said";
    copy.append(ask, told);
    wrap.appendChild(copy);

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
        // Stopped, Previous and Next walk the highlight and start nothing:
        // the highlighted entry is what play will play.
        if ((action === "prev" || action === "next") && !onDeck(dbref)) {
          stepPick(dbref, action === "next" ? 1 : -1);
          return;
        }
        // Started *here*, inside the click, and not only when the room reports
        // back. A browser will not start a video except while it is handling
        // something somebody did, and a round trip to the server is long past
        // that — so pressing play told the room, the room told everybody, and
        // the picture sat there. Telling the room is still what decides where
        // the track is; this only opens the door while it is being held.
        if (action === "play") startWhereWeStand();
        // Play is of the highlighted entry. Everything else works whatever
        // the room is on, which is the highlighted entry already.
        const mine = heard && String(heard.dbref) === String(dbref);
        const picked = mine ? pickedIn(dbref, heard.tracks || []) : null;
        tellJukebox(action, action === "play" && picked !== null ? { track: picked } : null);
      });
      controls.appendChild(button);
    }
    wrap.appendChild(controls);

    const list = document.createElement("div");
    list.className = "sound-list";
    list.setAttribute("aria-label", "Playlist");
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

  // ---- Finding a station ----
  //
  // In a player's properties rather than in the player: what it does is write
  // a `radio` line into the player's text, and the properties are where that
  // text is. What was last found is kept, because adding a station redraws the
  // properties to show the line it wrote, and a list of stations that vanished
  // with every Add would have to be searched for again for the second.

  /** The last search, and what the directory said to it. */
  const stationSearch = { query: "", answer: null };

  /** The search box and what it found, for one player. */
  function stationTuner(dbref) {
    const tuner = document.createElement("div");
    tuner.className = "sound-tuner";
    tuner.dataset.dbref = dbref;
    const seek = document.createElement("input");
    seek.type = "text";
    seek.className = "sound-tune-ask";
    seek.placeholder = "Find a station\u2026 jazz, news, 80s";
    seek.spellcheck = false;
    seek.value = stationSearch.query;
    const go = document.createElement("button");
    go.type = "button";
    go.className = "sound-key sound-small";
    go.textContent = "Search";
    const askStations = function () {
      const query = seek.value.trim();
      if (!query) return;
      stationSearch.query = query;
      send({ type: "radio", action: "search", query: query });
    };
    go.addEventListener("click", askStations);
    seek.addEventListener("keydown", function (event) {
      if (event.key === "Enter") askStations();
    });
    const found = document.createElement("div");
    found.className = "sound-stations";
    tuner.append(seek, go, found);
    if (stationSearch.answer) drawStations(found, stationSearch.answer);
    return tuner;
  }

  /** What the directory found, into every open station search. */
  function showStations(message) {
    stationSearch.answer = message;
    document.querySelectorAll(".sound-tuner .sound-stations").forEach(function (list) {
      drawStations(list, message);
    });
  }

  function drawStations(list, message) {
    list.textContent = "";
    if (message.failed) {
      const said = document.createElement("p");
      said.className = "sound-station-note";
      said.textContent = message.failed;
      list.appendChild(said);
      return;
    }
    const stations = message.stations || [];
    if (!stations.length) {
      const said = document.createElement("p");
      said.className = "sound-station-note";
      said.textContent = "Nothing by that name. Try a style of music.";
      list.appendChild(said);
      return;
    }
    for (const station of stations) {
      const row = document.createElement("div");
      row.className = "sound-station";
      const name = document.createElement("span");
      name.className = "sound-station-name";
      name.textContent = station.name;
      const about = document.createElement("span");
      about.className = "sound-station-about";
      about.textContent =
        station.codec +
        (station.bitrate ? " " + station.bitrate + "k" : "") +
        (station.country ? " \u00b7 " + station.country : "");
      const add = document.createElement("button");
      add.type = "button";
      add.className = "sound-key sound-small";
      add.textContent = "Add";
      add.addEventListener("click", function () {
        const tuner = list.closest(".sound-tuner");
        if (!tuner) return;
        const dbref = Number(tuner.dataset.dbref);
        send({
          type: "radio",
          action: "add",
          dbref: dbref,
          url: station.url,
          name: station.name,
        });
        // The world tells the room's players itself. The properties are
        // asked for again, so the text in them is the text with the line.
        refreshProperties(dbref);
      });
      row.append(name, about, add);
      list.appendChild(row);
    }
  }

  /** Properties being drawn again in place rather than opened afresh. */
  const propertiesRedrawn = new Set();

  /**
   * Draw a thing's open properties again, from what the world now says.
   *
   * After something on the page has changed its text behind the box that
   * shows it: a box left showing the old text would write it back over the
   * change the next time somebody left it.
   */
  function refreshProperties(dbref) {
    if (!windows.has("object:properties:" + dbref)) return;
    propertiesRedrawn.add(String(dbref));
    send({ type: "properties", dbref: Number(dbref) });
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
          "Press play, or click anywhere, to listen — your browser will not start sound on its own.";
      } else if (mine && track && isRadio(track)) {
        now.textContent = !heard.playing
          ? "Paused."
          : stationQuiet
            ? "The station has gone quiet \u2014 press play to try again."
            : "LIVE \u2014 " + (track.name || "radio");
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

      drawCopy(
        wrap.querySelector(".sound-copy"),
        mine && tubeRefused ? copyOffer(wrap.dataset.dbref, tubeNow()) : null
      );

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
   * What to say about a copy of a YouTube video this player cannot play.
   *
   * That there is one already; or, to somebody who may add tracks here on a
   * server that can fetch one, how asking for one is going or an offer to.
   * Nothing at all when a copy would not help — a video that is gone has no
   * copy either.
   */
  function copyOffer(dbref, id) {
    if (!heard || !id) return null;
    const tracks = heard.tracks || [];
    const at = tracks.findIndex(function (track) {
      return track.from === id;
    });
    if (at >= 0) {
      // Pressing play would only get YouTube's refusal again, so the copy is
      // offered by name — to anybody here, since anybody here may work a
      // jukebox. One nobody has approved yet will not play for anybody.
      if (tracks[at].waiting) return { text: "The copy is waiting for approval.", video: "" };
      return { text: "", video: "", track: at };
    }
    const rights = soundRights.get(String(dbref));
    if (!downloads.enabled || !rights || !rights.add) return null;
    if (!copyWouldHelp(tubeRefusedCode)) return null;
    const note = copyNotes.get(dbref + ":" + id);
    // On its way: what the world said, and no second offer.
    if (note && note.state === "going") return { text: note.text, video: "" };
    // Never asked, or asked and it did not work. What went wrong may have
    // passed, so the offer is made again beside the reason.
    return { text: note ? note.text : "", video: id };
  }

  /** Show or hide the copy line, without rebuilding anything in it. */
  function drawCopy(copy, offer) {
    if (!copy) return;
    copy.hidden = !offer;
    if (!offer) return;
    const ask = copy.querySelector(".sound-copy-ask");
    const told = copy.querySelector(".sound-copy-said");
    // One button for both: asking for a copy, and playing the one there is.
    const playing = typeof offer.track === "number";
    ask.hidden = !offer.video && !playing;
    ask.dataset.video = offer.video || "";
    ask.dataset.track = playing ? String(offer.track) : "";
    const label = playing ? "Play the copy" : "Get a copy";
    if (ask.textContent !== label) {
      ask.textContent = label;
      ask.title = playing
        ? "Play the copy this server keeps, which plays here"
        : "Have this server fetch a copy from YouTube and add it to this player";
    }
    if (told.textContent !== offer.text) told.textContent = offer.text;
  }

  /**
   * What actually plays for a track: itself, or, for a YouTube link with a
   * copy in the same player, the copy — which is what the world picks when
   * it is asked to play the link.
   */
  function standIn(track) {
    if (!track || !heard || typeof track.copy !== "number") return track;
    return (heard.tracks || [])[track.copy] || track;
  }

  /**
   * Point our own element at one of this server's files and start it.
   *
   * Called inside a click, for a copy the world is about to be asked for. A
   * browser — a phone's above all — will only start sound while it is handling
   * something somebody did, and the world's answer arrives after that is over.
   */
  function startOurs(track) {
    const element = watchable(track) ? videoBox : jukebox;
    if (!element) return;
    const want = new URL(track.src, location.href).href;
    if (element.src !== want) element.src = want;
    const started = element.play();
    if (started && started.catch) started.catch(function () {});
  }

  /**
   * What the world says about a copy somebody asked for.
   *
   * Kept by player and video, so a window opened later still knows. Once the
   * copy is in, the note goes: the track itself says so from then on, and if
   * it is ever thrown out again the offer should be a fresh one.
   */
  function hearOfCopy(message) {
    const key = message.dbref + ":" + message.video;
    if (message.state === "kept") copyNotes.delete(key);
    else copyNotes.set(key, { state: message.state, text: message.text || "" });
    drawSound();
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

  /**
   * What a row in the list is called.
   *
   * The name somebody chose — a stored file's, or a station's — and for
   * anything else the address itself, without its scheme. Never the tail of
   * the address: for a YouTube link that is the word "watch", and a list of
   * them read "watch" five times. The address is what was written, and the
   * one thing that tells two links apart.
   */
  function trackLabel(track) {
    const chosen = (track.dbref !== null && track.dbref !== undefined) || isRadio(track);
    if (chosen && track.name) return track.name;
    return String(track.src || "")
      .replace(/^[a-z][a-z0-9+.-]*:\/\//i, "")
      .replace(/^www\./i, "");
  }

  function drawTracks(list, view) {
    const tracks = (view && view.tracks) || [];
    const review = !!(view && view.review);
    const wrap = list.closest(".sound");
    const dbref = wrap ? wrap.dataset.dbref : "";
    const rights = soundRights.get(dbref);
    // Taking an entry out is for somebody who may change the player, and
    // only where there is more than one to choose between.
    const may = !review && !!(rights && rights.change) && tracks.length > 1;
    const picked = review ? null : pickedIn(dbref, tracks);

    // Drawn again only when something in it has changed. This is asked four
    // times a second while something plays, and a row replaced between the
    // press and the release of a click never hears the click.
    const drawn = JSON.stringify([tracks, picked, may, review]);
    if (list.dataset.drawn === drawn) return;
    const moved = list.dataset.picked !== String(picked);
    list.dataset.drawn = drawn;
    list.dataset.picked = String(picked);
    const focused = list.contains(document.activeElement);
    const scrolled = list.scrollTop;
    list.textContent = "";

    // One entry is the whole list: there is nothing to choose between, and
    // the window already shows what it is. The queue is always a list,
    // because judging is done against its rows.
    list.hidden = !review && tracks.length === 1;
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
      if (index === picked) {
        row.classList.add("sound-picked");
        row.setAttribute("aria-current", "true");
      }
      if (track.waiting) row.classList.add("sound-waiting");
      row.tabIndex = 0;
      row.setAttribute("role", "button");

      // The approval queue names the file and nothing else: deciding whether
      // a file may stay on this server without being told which file is not
      // a decision anybody can make.
      const label = review ? track.name : trackLabel(track);
      const named = document.createElement("span");
      named.className = "sound-name";
      if (review) {
        named.textContent = track.name;
      } else {
        named.textContent = label;
        named.title = label;
        if (!isRadio(track) && (track.dbref === null || track.dbref === undefined)) {
          named.classList.add("sound-address");
        }
        if (isRadio(track)) {
          const live = document.createElement("span");
          live.className = "sound-live";
          live.textContent = "radio";
          named.appendChild(live);
        }
      }
      row.appendChild(named);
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
        if (track.waiting && !review) return;
        needsAClick = false;
        if (!review) pick(dbref, index);
        tellJukebox("play", { track: index });
      };
      row.addEventListener("dblclick", start);
      row.addEventListener("keydown", function (event) {
        if (event.key === "Enter") start();
        if (review) return;
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          stepPick(dbref, event.key === "ArrowDown" ? 1 : -1);
        }
      });

      if (review) {
        row.classList.remove("sound-waiting");
        row.appendChild(judgeButtons(index, track.name));
      } else {
        // One click picks it. What that does to the room is `choose`'s.
        row.addEventListener("click", function () {
          if (!track.waiting) choose(dbref, index);
        });
      }

      // Only what is written in the player's text: a stored file is a thing
      // of its own, and goes the way things go.
      const lined = track.dbref === null || track.dbref === undefined;
      if (may && lined) {
        const drop = document.createElement("button");
        drop.type = "button";
        drop.className = "sound-remove";
        drop.textContent = "×";
        drop.title = "Delete";
        drop.setAttribute("aria-label", "Delete " + label);
        drop.addEventListener("click", function (event) {
          event.stopPropagation();
          if (!confirm('Are you sure you want to delete "' + label + '"?')) return;
          removeEntry(dbref, index);
        });
        drop.addEventListener("dblclick", function (event) {
          event.stopPropagation();
        });
        drop.addEventListener("keydown", function (event) {
          event.stopPropagation();
        });
        row.appendChild(drop);
      }
      list.appendChild(row);
    });

    // Scrolled where it was, unless the highlight has moved — then as far as
    // it takes to show it, and no further.
    list.scrollTop = scrolled;
    const lit = list.querySelector(".sound-picked");
    if (lit && moved) {
      if (lit.offsetTop < list.scrollTop) {
        list.scrollTop = lit.offsetTop;
      } else if (lit.offsetTop + lit.offsetHeight > list.scrollTop + list.clientHeight) {
        list.scrollTop = lit.offsetTop + lit.offsetHeight - list.clientHeight;
      }
    }
    if (focused && lit) lit.focus();
  }

  /**
   * Highlight an entry somebody picked in the list.
   *
   * On a player the room is playing, picking is choosing what plays. Paused,
   * it waits at its beginning, so the handle is about it. Stopped, it is what
   * play will start, and nothing is said to the room.
   */
  function choose(dbref, index) {
    pick(dbref, index);
    if (onDeck(dbref) && heard.track !== index) {
      needsAClick = false;
      tellJukebox(heard.playing ? "play" : "pick", { track: index });
    }
    followSound();
    drawSound();
    fitScreens();
  }

  /** Move the highlight to the next entry that may be played, either way. */
  function stepPick(dbref, step) {
    if (!heard || String(heard.dbref) !== String(dbref)) return;
    const tracks = heard.tracks || [];
    const at = pickedIn(dbref, tracks);
    if (at === null) return;
    for (let next = at + step; next >= 0 && next < tracks.length; next += step) {
      if (!tracks[next].waiting) {
        choose(dbref, next);
        return;
      }
    }
  }

  /** Take one entry out of a player's list, once somebody has said yes. */
  function removeEntry(dbref, index) {
    send({ type: "radio", action: "remove", dbref: Number(dbref), tracks: [index] });
    // The highlight stays on the entry it was on, which moves up one when
    // the one taken out was above it.
    const held = soundPicked.get(String(dbref));
    if (typeof held === "number" && held > index) pick(dbref, held - 1);
    // The text has changed behind any properties open on it.
    refreshProperties(dbref);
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

  /**
   * The class for a colour a script named, or nothing.
   *
   * The *names* are the server's business: it holds the list, it refuses
   * anything not on it, and it normalises what it does accept — so a copy of
   * the list here would be a second place to keep it in step, and the page
   * would be checking something that has already been checked.
   *
   * What is left is the page's own business and stays: a class name is
   * lowercase letters and nothing else. That is not a list of colours, it is
   * the shape of a class, and it is what keeps text from a script out of the
   * stylesheet however the list grows.
   */
  function colourClass(prefix, name) {
    return /^[a-z]+$/.test(String(name || "")) ? prefix + name : "";
  }

  /**
   * What a screen reader should say about a picture.
   *
   * The name alone says *whose* picture it is and nothing about what is in it,
   * which is the whole of what somebody who cannot see it wants to know. The
   * description is what the picture shows — it is the text a sighted person
   * reads beside it, and on an object whose description was written from its
   * own picture it is a description *of* it.
   *
   * Both, in that order, because the name is how the thing is referred to
   * everywhere else and losing it would make a window nobody could place.
   *
   * Only where the picture is the point. An icon on the desktop is a small
   * stand-in for a thing you are about to open, and reading a paragraph out
   * for each one as somebody tabs along a row would be worse than saying the
   * name.
   */
  function pictureLabel(view) {
    const said = String(view.desc || "").trim();
    if (!said) return view.name;
    return view.name + ". " + said;
  }

  /**
   * The labels for one edge of a board, cut to the tracks it has.
   *
   * The server has already refused anything longer than a letter or two; this
   * only keeps a script that said nine letters for eight columns from putting
   * the ninth in the gutter.
   */
  function edgeLabels(given, tracks) {
    return (Array.isArray(given) ? given : []).slice(0, tracks).map(String);
  }

  function edgeLabel(text, className) {
    const label = document.createElement("span");
    label.className = "panel-edge " + className;
    label.textContent = text;
    // For the eye. The squares say what they are to a screen reader, and a
    // row of single letters read out between them would say nothing.
    label.setAttribute("aria-hidden", "true");
    return label;
  }

  function openPanel(view) {
    const chosen = new Set();

    const made = makeWindow({
      key: "panel:" + view.id,
      title: view.title,
      className: "panel-window",
      // A panel shown again is the same panel with something changed — a
      // score, a board, a sum — because describing the whole thing again is
      // the only way a script has of changing any of it. Keeping the frame is
      // what stops that reading as the window going away and coming back.
      redraw: true,
      // Closing by the corner cross is backing out, exactly like Cancel.
      onClose: function () {
        send({ type: "panel_action", id: view.id, button: "cancel", selection: [] });
      },
    });

    opening.set(made.key, view);

    // What the panel says now, above what it is made of. A title says what a
    // window *is*; a read-out says what it currently reads, and a window behind
    // another one has no title showing at all.
    if (view.display) {
      const readout = document.createElement("div");
      readout.className = "panel-display";
      readout.textContent = view.display;
      // Read out as one thing when it changes, rather than letter by letter as
      // a keypad is pressed.
      readout.setAttribute("role", "status");
      readout.setAttribute("aria-live", "polite");
      made.body.appendChild(readout);
    }

    const items = document.createElement("div");
    items.className =
      view.layout === "thumbnails" ? "panel-thumbnails" : "panel-list";
    // A fixed number to a row, when the script asked for one. A gallery wants
    // as many as fit; a board is eight columns however wide the window is, or
    // it is not a board.
    let edges = null;
    if (view.columns) {
      items.classList.add("panel-grid");
      // `minmax(0, 1fr)` rather than `1fr`: a bare `1fr` track keeps a
      // content-sized minimum, which holds the board a few pixels wider than
      // the height it is sized to and leaves it scrolling by that much. Let
      // the tracks shrink and the aspect-ratio below settles the width.
      // Its true shape, so the stylesheet can size the whole board to fit the
      // height it is given rather than to however wide the window happens to
      // be: an eight-by-eight board made as wide as a long read-out would be
      // is a board taller than the screen. The cells stay square because the
      // grid wears the columns-to-rows ratio.
      const count = (view.items || []).length;
      const rows = Math.max(1, Math.ceil(count / view.columns));
      // The coordinates of a board, when the script gave them: letters along
      // the bottom, one to a column, and numbers down the left, one to a row.
      // They get narrow tracks of their own, fixed in size, so the cells keep
      // their size and the labels keep theirs — a label in a cell-sized track
      // would be either enormous or lost in a field of its own ground.
      //
      // On a square board the two strips are equal and the cells stay square.
      // A strip on one axis only is balanced by the stylesheet with the same
      // room split across the other, which is what the two classes are for.
      edges = {
        across: edgeLabels(view.across, view.columns),
        down: edgeLabels(view.down, rows),
        rows: rows,
      };
      const lead = edges.down.length ? "var(--panel-edge) " : "";
      items.style.gridTemplateColumns =
        lead + "repeat(" + view.columns + ", minmax(0, 1fr))";
      if (edges.across.length || edges.down.length) {
        items.classList.add("panel-edged");
        if (!edges.down.length) items.classList.add("panel-edged-across");
        if (!edges.across.length) items.classList.add("panel-edged-down");
        items.style.gridTemplateRows =
          "repeat(" + rows + ", minmax(0, 1fr))" +
          (edges.across.length ? " var(--panel-edge)" : "");
      }
      items.style.aspectRatio = view.columns + " / " + rows;
    }
    // Round things are a board of counters rather than a list of boxes, and
    // the colour behind them belongs to the items alone: the buttons keep the
    // window's own ground, being the window's furniture and not the script's
    // picture.
    if (view.shape === "round") items.classList.add("panel-round");
    const ground = colourClass("panel-ground-", view.ground);
    if (ground) items.classList.add(ground);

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
      const colour = colourClass("panel-colour-", entry.colour);
      if (colour) {
        cell.classList.add("panel-coloured", colour);
      }
      const label = document.createElement("span");
      label.className = "panel-label";
      label.textContent = entry.label;
      // A *round* coloured thing wears its label as its name rather than
      // across its face: a counter with a letter printed on it is not a
      // counter. The name still reaches anybody who cannot see the colour — a
      // screen reader, or a pointer resting on it — which is the whole reason
      // the script still says what the piece is.
      //
      // Shape decides it, not colour, and that is the correction. The rule
      // used to be "coloured means unlabelled", which is true of a disc and
      // false of every square: a keypad came out as sixteen blank tiles, each
      // knowing perfectly well that it was a 7. A square is a box, and a box
      // with something written on it is the ordinary case — a key, a tile, a
      // swatch with its name on it.
      if (colour && entry.label && view.shape === "round") {
        cell.setAttribute("aria-label", entry.label);
        cell.title = entry.label;
        label.classList.add("panel-label-quiet");
      }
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
    // The edge labels, placed by hand into their own tracks: the cells flow
    // around anything already placed, so they stay the first children and
    // fill the board in the order the script added them. After the cells
    // rather than before, so everything that walks the children for squares
    // meets the squares first.
    if (edges) {
      edges.down.forEach(function (text, i) {
        const label = edgeLabel(text, "panel-edge-down");
        label.style.gridRow = String(i + 1);
        label.style.gridColumn = "1";
        items.appendChild(label);
      });
      edges.across.forEach(function (text, i) {
        const label = edgeLabel(text, "panel-edge-across");
        label.style.gridRow = String(edges.rows + 1);
        label.style.gridColumn = String(i + 1 + (edges.down.length ? 1 : 0));
        items.appendChild(label);
      });
    }
    made.body.appendChild(items);

    // Who is playing, as the pieces they play with: a disc the colour of
    // theirs on the board, the count written on it, the name beside it. A
    // line of text said the same — "Black: Ada 2 · White: Bob 2" — and said
    // it word first, which is the one order nobody reads a score in. The
    // players sit well apart, so two of them read as two things and not as
    // one sentence.
    if (view.tally && view.tally.length) {
      const tally = document.createElement("div");
      tally.className = "panel-tally";
      if (view.shape === "round") tally.classList.add("panel-tally-round");
      for (const entry of view.tally) {
        const seat = document.createElement("span");
        seat.className = "panel-tally-seat";
        const piece = document.createElement("span");
        piece.className = "panel-tally-piece";
        const colour = colourClass("panel-colour-", entry.colour);
        if (colour) piece.classList.add("panel-coloured", colour);
        piece.textContent = entry.count || "";
        // Said as the colour and the count, so a screen reader hears "black
        // 2 Ada" where a sighted player sees it.
        piece.setAttribute("role", "img");
        piece.setAttribute(
          "aria-label",
          [entry.colour, entry.count].filter(Boolean).join(" ")
        );
        const name = document.createElement("span");
        name.className = "panel-tally-name";
        name.textContent = entry.label;
        seat.append(piece, name);
        tally.appendChild(seat);
      }
      made.body.appendChild(tally);
    }

    // What is going on, under what it is going on in: whose turn, who is
    // playing, the score. Wrapped to the width of the board above it rather
    // than widening the window, which is what a title did with it — cut it
    // short to fit the bar, so "Ada (black) to play" lost its end.
    if (view.status && view.status.length) {
      const status = document.createElement("div");
      status.className = "panel-status";
      status.setAttribute("role", "status");
      status.setAttribute("aria-live", "polite");
      for (const said of view.status) {
        const line = document.createElement("p");
        line.textContent = said;
        status.appendChild(line);
      }
      made.body.appendChild(status);
    }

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
      shown.setAttribute("aria-label", pictureLabel(view));
      // Which attribute this is comes from the server. A room wears its
      // picture as `BACKGROUND` and everything else as `PICTURE`, and saying
      // `PICTURE` for both meant a room's right-click offered to edit an
      // attribute the room does not have.
      shown.dataset.attribute = view.picture_attr || "PICTURE";
      shown.dataset.dbref = view.dbref;
      shown.dataset.opens = "picture";
      if (view.describable) {
        // Only a picture with bytes of its own can be handed to something that
        // looks at pictures. One that shipped with the server is a URL and
        // nothing else, and offering to describe it would be an offer that
        // failed when taken up.
        shown.dataset.described = "1";
      }
      if (view.mine) {
        shown.dataset.editable = "1";
        shown.tabIndex = 0;
        shown.title = "Right-click to adjust the zoom and centring, or to \
have a description written";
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

    // A description written from the picture, waiting to be decided about.
    //
    // Under the description it would replace rather than beside it, so the two
    // can be read one after the other — which is the decision being asked for.
    // Only sent to somebody who may change the object, so its being here at all
    // means they are the person who can answer.
    // Always here, even when empty: it is where a description lands when one
    // arrives, and something that has to be created first is something that
    // cannot be filled without rebuilding the window around it.
    const slot = document.createElement("div");
    slot.className = "detail-caption-slot";
    slot.dataset.captionFor = view.dbref;
    if (view.caption) slot.appendChild(captionDraft(view.dbref, view.caption));
    words.appendChild(slot);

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

    // A media player's station search, for whoever may change what it plays,
    // just above the text that Add writes into.
    if (view.may_tune) {
      wrap.appendChild(heading2("Music search"));
      wrap.appendChild(stationTuner(view.dbref));
    }

    if (view.attributes && view.attributes.length) {
      wrap.appendChild(heading2(view.mine ? "Settings" : "Details"));
      const table = document.createElement("dl");
      table.className = "detail-attrs";
      // Most of what an object has is nothing. A thing fresh out of `@create`
      // carries ten settings and six of them are empty — the two failure
      // messages, the two other people see, the long text, and who may see it
      // — so the list somebody reads to find `DESC` is mostly rows saying "—".
      // They are hidden rather than dropped: an empty setting is still a
      // setting, and somebody who wants to write one has to be able to find it.
      let empties = 0;
      for (const attribute of view.attributes) {
        const bare = !String(attribute.value || "").trim();
        if (bare) empties += 1;
        const name = document.createElement("dt");
        name.textContent = attribute.name;
        if (attribute.about) name.title = attribute.about;
        if (bare) name.classList.add("attr-empty");

        const value = document.createElement("dd");
        // What a right-click needs to know, on the row rather than in a
        // closure: which attribute, on what, and whether this person may
        // change it — which the server has already decided.
        value.dataset.attribute = attribute.name;
        value.dataset.dbref = view.dbref;
        // And which window it opens in, which the server also decides: a
        // script wants the script editor, anything describing a picture wants
        // the picture editor, and everything else wants a box.
        value.dataset.opens = attribute.opens || "value";
        // And whether there is a picture behind it worth handing to something
        // that looks at pictures. A room wears its scene as a setting rather
        // than as a portrait, and the row for it offered to edit the address
        // and nothing else — while the same picture at the top of the same
        // window offered to have it described.
        if (attribute.described) value.dataset.described = "1";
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
        if (bare) value.classList.add("attr-empty");
        table.append(name, value);
      }
      // Only when there is something to show. A checkbox that reveals nothing
      // is a control that has to be tried before it can be understood.
      if (empties > 0) {
        wrap.appendChild(emptyAttributesToggle(table, empties));
      }
      wrap.appendChild(table);
    }

    return wrap;
  }

  /**
   * The checkbox that brings the empty settings back.
   *
   * Off when the window opens, every time. It is a way of looking at
   * something rather than a setting of its own, and one that remembered
   * itself would be a fourth thing to explain in a window that is already a
   * list of things to explain.
   */
  function emptyAttributesToggle(table, empties) {
    const row = document.createElement("label");
    row.className = "detail-attrs-toggle";

    const box = document.createElement("input");
    box.type = "checkbox";
    bind(box, "change", function () {
      table.classList.toggle("showing-empty", box.checked);
    });

    const said = document.createElement("span");
    said.textContent =
      empties === 1 ? "Show 1 empty setting" : "Show " + empties + " empty settings";

    row.append(box, said);
    return row;
  }

  /**
   * The name of a thing, and a way to change it.
   *
   * The name and the other names it answers to travel as themselves. They used
   * to be assembled into the line a person would type, which is the same path
   * and the same permission check — and which put two facts about a *command*
   * in the browser: that the two are separated by semicolons and that leaving
   * the aliases out clears them, so the page had to send them back every time
   * or silently take a lamp that answered to `lantern` and leave it answering
   * to nothing. A name with a semicolon in it had to be refused for the same
   * reason, and now needs no rule at all.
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
      last = wanted;
      // The name and the other names it answers to, as themselves. This used
      // to be a line of command text built here — which meant knowing
      // that they are separated by semicolons, that leaving the aliases out
      // clears them, and therefore that a name may not contain one. None of
      // that is a fact about a name.
      send({
        type: "set_name",
        dbref: view.dbref,
        name: wanted,
        aliases: view.aliases || [],
      });
      // The answer is the window again, so it shows the name the world
      // actually took — which is not always the one that was typed at it. A
      // player name already in use is refused, and the field must not go on
      // showing it.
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

      // Typed twice and not the same is a slip, and saying so here saves a
      // round trip to be told what the page can already see. How long a
      // password must be comes from the server, which is the half that
      // refuses a short one.
      if (fresh !== fields.again.value) {
        write("Those two are not the same password.", "error");
        return;
      }
      if (fresh.length < passwordMin) {
        write("A password must be at least " + passwordMin + " characters.", "error");
        return;
      }
      // The two of them, as themselves. The line this replaced was split on
      // its first `=` and both halves trimmed, so the page refused a password
      // holding either — a rule about the shape of a command, enforced in a
      // browser against a password nobody else was ever going to read.
      send({ type: "set_password", old: old, new: fresh });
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
      // On a phone everything is where the section puts it, full size.
      if (phone) return;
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
    // A reply is the first line sent, and only that one: the rest of a paste
    // is not all answers to the same thing.
    let answering = replyTo;
    for (const line of lines) {
      const message = { type: "cmd", line: line };
      if (answering !== null) {
        message.reply_to = answering;
        answering = null;
      }
      if (!send(message)) {
        // Only when it cannot even be kept for later: the connection has been
        // gone so long that a great deal is already waiting, or this one is
        // too large to send at all.
        write("That could not be sent. Try again in a moment.", "error");
        return;
      }
    }
    disarmReply();

    history.push(typed);
    historyAt = history.length;
    draft = "";
    input.value = "";
    growInput();
  });

  /**
   * Move through the commands already sent, `step` at a time: back is -1.
   *
   * Leaving the line being written keeps it in `draft`, and coming forward
   * past the newest command puts it back, so walking back to look at
   * something costs nothing that was typed. Past either end it stays where it
   * is.
   */
  function recall(step) {
    const to = Math.max(0, Math.min(historyAt + step, history.length));
    if (to === historyAt) return;
    if (historyAt === history.length) draft = input.value;
    historyAt = to;
    // Setting the value leaves the cursor at its end, which is where a shell
    // leaves it too: the next key typed adds to the command.
    input.value = to === history.length ? draft : history[to];
    growInput();
  }

  /**
   * The letter of a keystroke made with Ctrl and nothing else, or "".
   *
   * Shift, Alt and Meta rule it out: Ctrl+Shift+P is a private window in
   * Firefox, Ctrl+Alt is AltGr on a good many keyboards, and Cmd+P is how a
   * Mac prints. The letter is the one printed on the key where the layout has
   * Latin letters, and otherwise the key in that place on an American
   * keyboard, which is the key the browser's own Ctrl shortcuts use on a
   * Russian or Greek keyboard too.
   */
  function controlLetter(event) {
    if (!event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) return "";
    if (/^[a-z]$/i.test(event.key)) return event.key.toLowerCase();
    const key = /^Key([A-Z])$/.exec(event.code || "");
    return key ? key[1].toLowerCase() : "";
  }

  /**
   * Ctrl+U: take away everything before the cursor, and a selection with it.
   *
   * Through the browser's own editing, so Ctrl+Z puts it back. A long command
   * lost to one stray keystroke should cost one more to get it back. The
   * fallback is for a browser that will not edit a box that way; it fires the
   * `input` event itself so the box still shrinks.
   */
  function eraseBeforeCursor() {
    const end = input.selectionEnd;
    if (end === 0) return;
    input.setSelectionRange(0, end);
    let done = false;
    try {
      done = document.execCommand("delete");
    } catch (e) {
      done = false;
    }
    if (!done) {
      input.setRangeText("", 0, end, "start");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  }

  bind(input, "keydown", function (event) {
    // Enter sends and Shift+Enter makes a line, which is what every chat
    // window does and the opposite of what a textarea does left alone.
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      form.requestSubmit ? form.requestSubmit() : form.dispatchEvent(new Event("submit"));
      return;
    }
    // A shell's keys, which are not rebindable and not about where the cursor
    // is. Ctrl+P and Ctrl+N walk the history from anywhere in the box, and
    // Ctrl+U takes away what is before the cursor. Each is the browser's for
    // something else as well (printing, a new window, the page's source). In
    // the typing box they are these instead, and a browser that will not let
    // go of one (Chrome keeps Ctrl+N for itself) never sends it here at all.
    // They are taken even when there is nothing to do, so that Ctrl+P with no
    // history yet does not print the page instead.
    const letter = controlLetter(event);
    if (letter === "p" || letter === "n" || letter === "u") {
      event.preventDefault();
      if (letter === "u") eraseBeforeCursor();
      else recall(letter === "p" ? -1 : 1);
      return;
    }
    // The arrows belong to the text first and to the history second. In a box
    // that holds two lines, Up means "the line above" whenever there is one —
    // so history is only reached from the top of what has been typed, which is
    // where somebody pressing Up for an old command already is.
    if (bound(event, "history-back") && historyAt > 0 && atEdge(input, "start")) {
      event.preventDefault();
      recall(-1);
    } else if (bound(event, "history-forward") && historyAt < history.length && atEdge(input, "end")) {
      event.preventDefault();
      recall(1);
    } else if (bound(event, "catch-up") && !following && atEdge(input, "end")) {
      // The same bargain the arrows make: the key belongs to the text first.
      // End on its default binding means "the end of this line" to anybody
      // typing, and only means "the end of the log" once there is no line
      // left to go to the end of.
      event.preventDefault();
      catchUp();
    }
  });

  // On a phone, Enter sends — whatever the keyboard calls it. Some on-screen
  // keyboards never send a key called Enter at all, only the line break it
  // would have typed, and that reaches here rather than the handler above.
  bind(input, "beforeinput", function (event) {
    if (!phone) return;
    if (event.inputType !== "insertLineBreak" && event.inputType !== "insertParagraph") return;
    event.preventDefault();
    form.requestSubmit ? form.requestSubmit() : form.dispatchEvent(new Event("submit"));
  });

  // The two that work from anywhere, because the thing they do is not about
  // the typing box. Bound on the window rather than the box so that somebody
  // who has clicked on the map or an icon can still reach them.
  bind(window, "keydown", function (event) {
    if (event.target === input) return;
    if (bound(event, "catch-up") && !following) {
      event.preventDefault();
      catchUp();
      return;
    }
    if (bound(event, "focus-input")) {
      // Not while a menu is open: Escape closes that, and the handler for it
      // sits beside this one. Taking the key here as well would shut the menu
      // and move the cursor in one press, which is two answers to one
      // question.
      if (openMenu) return;
      event.preventDefault();
      input.focus();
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
    // On a phone it is one line that scrolls sideways, whatever is in it:
    // every line the box takes is a line the log does not get.
    if (phone) {
      if (Number(input.rows) !== 1) {
        input.rows = 1;
        measureInput();
      }
      return;
    }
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


  // ---- The emoji picker ----
  //
  // A button in the corner of the command line, and a panel of glyphs hanging
  // above it. The arrangement is the one every phone keyboard has, which is
  // the whole of the design brief: a strip of tabs, a search box, a grid, and
  // the ones you reached for last.
  //
  // It wears `.menu` as well as `.picker` and lives in `openMenu`, which is
  // not tidiness. The page already knows how to shut a `.menu` three ways —
  // the press outside it, the Escape beside that, and the `closeMenu()` in
  // `detach` — and a picker that was its own kind of open thing would be a
  // fourth case for each of them to be taught, including the one in `detach`
  // that keeps a desktop swap from leaving it floating over the new desktop.
  //
  // What it is not is a window. `makeWindow` would bring a title bar, a close
  // button, dragging, resizing and a remembered position, for something that
  // is open for four seconds. A window is furniture; this is a gesture.

  /** Nine to a row, which the stylesheet also says. A test holds the two to it. */
  const EMOJI_COLUMNS = 9;
  const EMOJI_FILE = "/emoji.json";
  const EMOJI_STORE = "gom.emoji.recent";
  /** Four rows of recents. More is a list nobody scrolls. */
  const EMOJI_MOST_RECENT = 36;
  /** Ten rows of results. Nobody reads past that, and 1,400 buttons is slow. */
  const EMOJI_MOST_FOUND = 90;

  /**
   * The few words that find an emoji and are not in its name.
   *
   * Unicode names the faces accurately and nobody searches that way: "face
   * with tears of joy" is what 😂 is called and "lol" is what somebody types.
   * The keyword lists that know the difference are CLDR's, which ship as XML
   * with a release and are on no machine by default — so the handful that
   * matter are written here, where they read as the editorial decision they
   * are rather than as data somebody generated.
   *
   * Short on purpose. This is not trying to be CLDR; it is trying to cover the
   * dozen emoji somebody reaches for without thinking.
   */
  const EMOJI_ALSO = {
    "😀": "happy", "😃": "happy", "😄": "happy smile",
    "😂": "lol laugh crying funny", "🤣": "lol laughing rofl funny",
    "🙂": "smile", "😉": "wink", "😊": "blush smile",
    "😍": "love heart eyes", "🥰": "love adore",
    "😘": "kiss love", "😭": "cry sob sad", "😢": "cry sad",
    "😡": "angry mad rage", "😠": "angry mad",
    "😱": "shock scream", "😴": "sleep tired", "🥱": "yawn tired bored",
    "🤔": "think hmm", "😎": "cool sunglasses", "🙃": "silly",
    "😅": "sweat phew", "🥺": "please puppy", "😬": "awkward grimace",
    "👍": "thumbsup yes ok good like", "👎": "thumbsdown no bad",
    "👌": "ok perfect", "👏": "clap applause well done",
    "🙏": "please thanks pray", "🤝": "deal handshake agree",
    "👋": "wave hello hi bye", "💪": "strong muscle",
    "🔥": "fire lit hot", "💯": "hundred perfect", "✨": "sparkle shiny",
    "🎉": "party celebrate congrats", "🎊": "party celebrate",
    "❤": "love heart", "💔": "heartbreak sad", "💀": "dead skull",
    "👀": "eyes look", "🤷": "shrug dunno", "🤦": "facepalm",
    "✅": "yes tick check done", "❌": "no cross wrong",
    "⭐": "star", "🌟": "star", "🚀": "rocket launch ship",
    "🍕": "pizza food", "☕": "coffee tea brew", "🍺": "beer pint drink",
    "🐱": "cat kitty", "🐶": "dog puppy", "🎂": "cake birthday",
  };

  /** The table, once it has been fetched. */
  let emojiTable = null;
  /** The fetch in flight, so two quick presses ask once. */
  let emojiWanted = null;
  /** The glyphs used lately, newest first. The page's copy is the real one. */
  let emojiRecent = [];
  /** Where the cursor was in the command line when the picker was opened. */
  let caretAt = null;
  /** Which tab is showing, by key, so reopening comes back to it. */
  let emojiTab = "recent";

  /**
   * The face each tab wears.
   *
   * A glyph rather than a word, which is what a phone does and what the room
   * here allows: ten names wrapped onto three rows and left the panel more
   * strip than grid. The name is still the tab's title and its label, so a
   * pointer resting on it and a screen reader both get "Animals & Nature".
   *
   * The rule against emoji as furniture is about a *control* wearing one — a
   * colour glyph on a title bar reads as a sticker stuck to it. These are not
   * furniture: they are a sample of what is behind the tab, in a panel that is
   * nothing but colour glyphs, and a drawn outline among them would be the
   * thing that looked wrong.
   */
  const EMOJI_TAB_FACE = {
    recent: "\u{1F553}",
    smileys: "\u{1F600}",
    people: "\u{1F44B}",
    nature: "\u{1F436}",
    food: "\u{1F355}",
    activity: "\u{26BD}",
    travel: "\u{2708}",
    objects: "\u{1F4A1}",
    symbols: "\u{2764}",
    flags: "\u{1F6A9}",
  };

  /**
   * Read the recents back.
   *
   * Wrapped, like every other read of this store on the page. A browser with
   * site data blocked is not an error — it simply forgets between visits, and
   * the list in memory still works for as long as the page is open, which is
   * more than an empty tab would give anybody.
   */
  function loadRecent() {
    try {
      const saved = JSON.parse(localStorage.getItem(EMOJI_STORE) || "null");
      if (!Array.isArray(saved)) return;
      emojiRecent = saved
        .filter(function (one) {
          return typeof one === "string" && one;
        })
        .slice(0, EMOJI_MOST_RECENT);
    } catch (e) {
      // Blocked, full, or holding something that is not a list. Nothing to do
      // about any of them, and none of them is worth a message.
    }
  }

  /** Note one, newest first and once only. */
  function rememberEmoji(glyph) {
    emojiRecent = [glyph].concat(
      emojiRecent.filter(function (one) {
        return one !== glyph;
      })
    );
    emojiRecent = emojiRecent.slice(0, EMOJI_MOST_RECENT);
    try {
      localStorage.setItem(EMOJI_STORE, JSON.stringify(emojiRecent));
    } catch (e) {
      // See above. The list this page is holding is still right.
    }
  }

  /**
   * Put text in where the cursor was.
   *
   * Text rather than an emoji, deliberately. A second tab that offers
   * something which is not a character — the address of a picture, say —
   * inserts through here unchanged.
   */
  function insertAtCaret(text) {
    const at = caretAt || { start: input.value.length, end: input.value.length };
    // `setRangeText` rather than splicing the value by hand: one call, it
    // replaces a selection as readily as an empty caret, and "end" leaves the
    // cursor after what was put in rather than where it started. It takes a
    // string, so a glyph made of several code points — a flag, a family — goes
    // in whole without anybody counting them.
    input.setRangeText(text, at.start, at.end, "end");
    caretAt = { start: input.selectionStart, end: input.selectionEnd };
    // Setting a value fires nothing, which is the same thing `typeInto` has a
    // comment about. Without this `growInput` never runs: the box stays two
    // lines high past its second line, and `--input-height` goes stale, so the
    // pinned log's bottom edge sits over what was just typed.
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }

  /** One cell. */
  function emojiCell(glyph, name, caption) {
    const cell = document.createElement("button");
    cell.type = "button";
    cell.className = "picker-cell";
    cell.textContent = glyph;
    cell.title = name;
    cell.setAttribute("aria-label", name);
    cell.tabIndex = -1;
    // The focus decision is made here rather than on click. Pressing a cell
    // must not take the cursor out of the command line: on a phone the
    // keyboard is not where the caret is, and this is the same arrangement.
    cell.addEventListener("pointerdown", function (event) {
      event.preventDefault();
    });
    cell.addEventListener("click", function () {
      // Into the command line, unless the picker was opened for something
      // else — a reaction on a line — which said where its glyph should go.
      if (pickWith) pickWith(glyph);
      else insertAtCaret(glyph);
      rememberEmoji(glyph);
    });
    cell.addEventListener("focus", function () {
      caption.textContent = name;
    });
    cell.addEventListener("mouseenter", function () {
      caption.textContent = name;
    });
    return cell;
  }

  /** Fill a grid, and say whether anything went in it. */
  function fillGrid(grid, rows, caption) {
    grid.textContent = "";
    for (const one of rows) grid.appendChild(emojiCell(one[0], one[1], caption));
    // One cell carries the tab stop and the arrows move it. Tab therefore
    // reaches the grid once rather than fourteen hundred times.
    const first = grid.firstChild;
    if (first) first.tabIndex = 0;
    return rows.length > 0;
  }

  /** Everything, as one list, for searching across the tabs at once. */
  function everyEmoji() {
    const all = [];
    if (!emojiTable) return all;
    for (const group of emojiTable.groups) {
      for (const one of group.emoji) all.push(one);
    }
    return all;
  }

  /**
   * What the picker offers, in the order the tabs stand in.
   *
   * A list rather than named tabs, because the tab after these is not emoji:
   * `rows` fills a pane however it likes and `find` is what the one search box
   * hands its query to. Everything around them — the panel, the dismissal, the
   * roving focus, `insertAtCaret` — knows nothing about emoji, which is the
   * seam a GIF tab slots into.
   *
   * One thing for whoever builds that: a GIF grid must make its thumbnails
   * with `createElement("img")` and `img.src`, not with a background image.
   * Exactly two places on this page draw a background image and a test counts
   * them.
   */
  function emojiPanes() {
    const panes = [
      {
        key: "recent",
        name: "Recently used",
        rows: function () {
          const by = {};
          for (const one of everyEmoji()) by[one[0]] = one[1];
          return emojiRecent
            .filter(function (glyph) {
              return by[glyph];
            })
            .map(function (glyph) {
              return [glyph, by[glyph]];
            });
        },
        empty: "Emoji you use will appear here.",
      },
    ];
    if (!emojiTable) return panes;
    for (const group of emojiTable.groups) {
      panes.push({
        key: group.key,
        name: group.name,
        rows: function () {
          return group.emoji;
        },
        empty: "Nothing here.",
      });
    }
    return panes;
  }

  /**
   * Find, over every tab at once.
   *
   * Ranked rather than merely filtered: a name that starts with what was typed
   * comes before one that merely contains it, so "ha" offers the happy faces
   * before the things with "shark" in the middle of them.
   */
  function findEmoji(query) {
    const want = query.trim().toLowerCase();
    if (!want) return [];
    // Four piles, best first, and each boundary was put there by something
    // coming out wrong:
    //
    //   * The **exact name** first. "japan" is what the flag is called, and it
    //     is also the first five letters of "japanese ogre", "japanese
    //     goblin" and four more — so searching for the country handed back a
    //     row of ogres with the flag somewhere past them.
    //   * Then a word handed over as an **alias**. "lol" is one of the words
    //     written down for the crying-laughing face and also the first three
    //     letters of "lollipop"; ranked below prefixes, the sweet came first.
    //   * Then a name that **begins** with it, then one that merely holds it.
    const exact = [];
    const called = [];
    const starts = [];
    const holds = [];
    for (const one of everyEmoji()) {
      const name = one[1];
      const also = EMOJI_ALSO[one[0]] || "";
      if (name === want) exact.push(one);
      else if (also && (" " + also + " ").indexOf(" " + want + " ") !== -1) called.push(one);
      else if (name.startsWith(want)) starts.push(one);
      else if (name.indexOf(want) !== -1 || also.indexOf(want) !== -1) holds.push(one);
    }
    return exact.concat(called, starts, holds).slice(0, EMOJI_MOST_FOUND);
  }

  /** Build the panel. Called once per opening. */
  function buildPicker() {
    const panel = document.createElement("div");
    panel.className = "menu picker";
    panel.setAttribute("role", "dialog");
    panel.setAttribute("aria-label", "Emoji");

    const tabs = document.createElement("div");
    tabs.className = "picker-tabs";
    tabs.setAttribute("role", "tablist");
    tabs.setAttribute("aria-label", "Emoji groups");

    const row = document.createElement("div");
    row.className = "picker-find";

    const find = document.createElement("input");
    find.type = "search";
    find.className = "picker-search";
    find.placeholder = "Search";
    find.setAttribute("aria-label", "Search emoji");
    find.autocomplete = "off";

    // A way out that is *in* the panel.
    //
    // Escape shuts it and so does a press anywhere outside, and both were
    // there from the start — but neither is visible, and a panel with no
    // visible way out is one somebody has to guess at. Every other window on
    // this desktop carries a cross; this is that cross.
    const shut = document.createElement("button");
    shut.type = "button";
    shut.className = "picker-close";
    shut.textContent = "\u00d7";
    shut.title = "Close";
    shut.setAttribute("aria-label", "Close the emoji picker");
    shut.addEventListener("pointerdown", function (event) {
      event.preventDefault();
    });
    shut.addEventListener("click", function () {
      closeMenu();
      input.focus();
    });
    row.append(find, shut);

    const pane = document.createElement("div");
    pane.className = "picker-pane";
    const grid = document.createElement("div");
    grid.className = "picker-grid";
    pane.appendChild(grid);

    const none = document.createElement("p");
    none.className = "picker-empty";
    none.hidden = true;

    const caption = document.createElement("div");
    caption.className = "picker-name";
    caption.setAttribute("aria-hidden", "true");

    const draw = function () {
      // Read afresh every time. The panel may have been opened before the
      // table arrived, in which case this is the call that gives it its tabs
      // — and the old way round was to build a second panel and swap it for
      // this one, which threw away the caret this one was opened against.
      const panes = emojiPanes();
      tabs.textContent = "";
      // Opened on the first tab with anything in it. Recently used is first
      // and is empty until somebody has used something, and a picker whose
      // first sight of itself is an empty grid is one nobody presses twice.
      if (!panes.some(function (one) {
        return one.key === emojiTab && one.rows().length;
      })) {
        const filled = panes.filter(function (one) {
          return one.rows().length;
        })[0];
        if (filled) emojiTab = filled.key;
      }
      for (const one of panes) {
        const tab = document.createElement("button");
        tab.type = "button";
        tab.className = "picker-tab";
        tab.dataset.tab = one.key;
        tab.textContent = EMOJI_TAB_FACE[one.key] || one.name;
        tab.title = one.name;
        tab.setAttribute("aria-label", one.name);
        tab.setAttribute("role", "tab");
        tab.addEventListener("pointerdown", function (event) {
          event.preventDefault();
        });
        tab.addEventListener("click", function () {
          emojiTab = one.key;
          find.value = "";
          draw();
        });
        tabs.appendChild(tab);
      }

      const query = find.value.trim();
      let rows;
      let empty;
      if (query) {
        rows = findEmoji(query);
        empty = "Nothing is called that.";
      } else {
        const showing = panes.filter(function (one) {
          return one.key === emojiTab;
        })[0] || panes[0];
        rows = showing.rows();
        empty = showing.empty;
      }
      const any = fillGrid(grid, rows, caption);
      none.textContent = empty;
      none.hidden = any;
      pane.hidden = !any;
      for (const button of tabs.children) {
        // While something is typed the tabs show nothing selected: the results
        // are from every tab at once, so claiming one of them would be a lie.
        button.setAttribute(
          "aria-selected",
          !query && button.dataset.tab === emojiTab ? "true" : "false"
        );
      }

      // Put back where it belongs, because it has just changed size.
      //
      // Tabs do not hold the same number of things: Recently used starts with
      // none and Objects has four hundred, and the panel is as tall as what is
      // in it up to its ceiling. It is hung *above* its button, so growing
      // means growing downward past the bottom of the screen — reported as
      // the panel walking off the moment a bigger tab was pressed.
      //
      // Only once it is up. While it is being opened `openMenu` is not this
      // panel yet, and the first placing is done by whoever opened it.
      if (openMenu === panel) placePicker(panel);
    };

    find.addEventListener("input", draw);

    // The arrows, over the one cell that holds the tab stop. Left and right by
    // one, up and down by a row — and a row is `EMOJI_COLUMNS`, which is the
    // number the stylesheet lays the grid out in.
    grid.addEventListener("keydown", function (event) {
      const cells = Array.prototype.slice.call(grid.children);
      const at = cells.indexOf(document.activeElement);
      if (at === -1) return;
      let to = at;
      if (event.key === "ArrowRight") to = at + 1;
      else if (event.key === "ArrowLeft") to = at - 1;
      else if (event.key === "ArrowDown") to = at + EMOJI_COLUMNS;
      else if (event.key === "ArrowUp") to = at - EMOJI_COLUMNS;
      else if (event.key === "Home") to = at - (at % EMOJI_COLUMNS);
      else if (event.key === "End") to = at - (at % EMOJI_COLUMNS) + EMOJI_COLUMNS - 1;
      else return;
      event.preventDefault();
      if (to < 0 || to >= cells.length) return;
      cells[at].tabIndex = -1;
      cells[to].tabIndex = 0;
      cells[to].focus();
    });

    panel.append(tabs, row, pane, none, caption);
    panel.draw = draw;
    panel.find = find;
    return panel;
  }

  /**
   * Put the picker above its button, wherever the button is now.
   *
   * Said once because it is done twice: as it opens, and again when the table
   * lands and the panel goes from two rows high to its full size. The
   * measuring happens inside `floatAt`, so this has to be called *after*
   * whatever changed the contents — a panel placed while it still held only
   * the word "Fetching" was placed as though that were all it would ever hold,
   * and then grew a couple of hundred pixels downward off the bottom edge.
   */
  function placePicker(panel, at) {
    if (at) {
      floatAt(panel, at.x, at.y, false);
      return;
    }
    const box = emojiButton.getBoundingClientRect();
    floatAt(panel, box.right, box.top, true);
  }

  /**
   * Fetch the table, once.
   *
   * Lazily, like the three players further up this file: nothing is asked for
   * until somebody opens the picker, and the guard means two quick presses ask
   * once. It is a file this server serves, so it is one request to the same
   * place everything else goes.
   */
  function loadEmoji() {
    if (emojiTable) return Promise.resolve(emojiTable);
    if (emojiWanted) return emojiWanted;
    emojiWanted = fetch(EMOJI_FILE, { credentials: "same-origin" })
      .then(function (answer) {
        return answer.ok ? answer.json() : null;
      })
      .then(function (table) {
        if (table && Array.isArray(table.groups)) emojiTable = table;
        emojiWanted = null;
        return emojiTable;
      })
      .catch(function () {
        emojiWanted = null;
        return null;
      });
    return emojiWanted;
  }

  /** Open it, or shut it if it is already open. */
  function toggleEmoji() {
    if (openMenu && openMenu.classList.contains("picker")) {
      closeMenu();
      return;
    }
    openPicker(null, null);
  }

  /**
   * Where a glyph picked from the panel goes, while the panel was opened for
   * something other than the command line. Cleared when it closes.
   */
  let pickWith = null;

  /**
   * Open the picker.
   *
   * With nothing to pick for, a glyph goes into the command line at the
   * caret, which is what the button beside the box does. Given `onPick` it
   * goes there instead — a reaction on a line — and the panel is hung at `at`
   * rather than over the button.
   */
  function openPicker(onPick, at) {
    closeMenu();
    // Where the cursor is *now*, before anything else happens: this is what an
    // insertion is measured from, and by the time the panel is up the answer
    // may be the search box.
    caretAt = { start: input.selectionStart, end: input.selectionEnd };
    pickWith = onPick || null;

    const panel = buildPicker();
    if (!onPick) emojiButton.setAttribute("aria-expanded", "true");
    menuClosed = function (gone) {
      pickWith = null;
      emojiButton.setAttribute("aria-expanded", "false");
      // Only if the picker had the cursor. Closing because the desktop is
      // being replaced, or because somebody clicked a window across the room,
      // must not drag the cursor back to a box they had deliberately left.
      const held = gone.contains(document.activeElement);
      const at = caretAt;
      caretAt = null;
      if (!held) return;
      input.focus();
      if (at) input.setSelectionRange(at.start, at.end);
    };

    // Filled *before* it is placed, and that order is the whole of whether it
    // fits on the screen: `floatAt` measures what it is given, and an empty
    // panel measures a couple of rows high.
    panel.draw();
    // Above the button and aligned with its right edge. Above, because the box
    // this belongs to is the last thing before the bottom of the screen in the
    // arrangement it opens in — a panel hung below it would be clamped straight
    // back up over the very box it is for.
    placePicker(panel, at);

    if (!emojiTable) {
      panel.querySelector(".picker-empty").textContent = "Fetching…";
      panel.querySelector(".picker-empty").hidden = false;
      loadEmoji().then(function (table) {
        // Gone already, or replaced by another one: whoever is open now is not
        // the panel this request was made for.
        if (openMenu !== panel) return;
        if (!table) {
          panel.querySelector(".picker-empty").textContent =
            "The emoji could not be fetched.";
          return;
        }
        // The same panel, told what arrived, and put back where it belongs
        // now that it is the size it will stay.
        //
        // It used to build a *second* panel and swap it in, which took
        // `closeMenu()` on the way past — and `closeMenu` runs the callback
        // that clears `caretAt` and clears itself. So the first emoji picked
        // after the very first opening went to the end of the line rather than
        // to the cursor, and the button stayed lit after the panel had gone.
        // Redrawing in place can do neither.
        panel.draw();
        placePicker(panel, at);
      });
    }
  }

  loadRecent();

  // On `pointerdown` rather than `click`, and the default prevented, so that
  // opening the picker does not take the cursor out of the command line —
  // which is what lets somebody keep typing with it up, as a phone does.
  bind(emojiButton, "pointerdown", function (event) {
    if (event.button !== 0) return;
    event.preventDefault();
    toggleEmoji();
  });

  // And from a keyboard, where there is no pointer to prevent anything about.
  // Focus goes into the search box, because somebody who arrived by Tab has no
  // other way in.
  bind(emojiButton, "keydown", function (event) {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    toggleEmoji();
    if (openMenu && openMenu.find) openMenu.find.focus();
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
  /**
   * What this desktop is looking at, as the plain messages that drew it: what
   * a desktop taking over — swapped in, or after a reload — needs to draw the
   * same. In the order the windows were opened, which is the order `windows`
   * holds them in and the order they go back up in.
   */
  function snapshot() {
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
    return { last: last, open: open };
  }

  function detach() {
    // A desktop being replaced takes its sound with it; the next one makes
    // its own when somebody next presses something.
    if (doomAudio) {
      doomAudio.close();
      doomAudio = null;
    }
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
    // makes it unreadable.
    const saved = snapshot();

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
    // The tabs are this desktop's, and so is the page being in phone mode:
    // the next one decides for itself.
    phoneLeave();

    return saved;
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
    // Nobody asked for these just now, so none of them moves a phone to
    // another section.
    restoring = true;
    state.open.forEach(function (one) {
      receive(one.message);
      const panel = windows.get(lastOpened);
      if (!panel) return;
      typeInto(panel, one.typed);
      const body = panel.querySelector(".detail-body");
      if (body && one.scrolled) body.scrollTop = one.scrolled;
      if (one.front) front = panel;
    });
    restoring = false;
    // Whatever was on top goes back on top, after everything else is up.
    if (front) raise(front);
  }

  // ---- On a phone ----
  //
  // A phone has room for one thing at a time, so it gets four sections and a
  // row of tabs across the top: the text and the box you type into, the
  // room's things, the things on every desktop, and the map. Each section is
  // the whole screen under the tabs. Tapping a tab, or swiping sideways,
  // moves between them.
  //
  // Everything else is the desktop as it is. The icons, windows and menus
  // are the same elements drawn by the same code; what changes is where the
  // stylesheet puts them (everything under `html.phone`), that nothing can be
  // dragged about, and that two taps count as a double-click. The state this
  // reads during start-up is declared at the top of this function, under
  // "On a phone: the state".

  /** When the page is a phone: narrow, or a phone held on its side. */
  const PHONE = "(max-width: 700px), (pointer: coarse) and (max-height: 500px)";
  const TABS = [
    ["text", "Text"],
    ["desktop", "Desktop"],
    ["applications", "Applications"],
    ["modules", "Modules"],
  ];
  /**
   * The section and the look, kept in this browser alone. The desktop's own
   * layout is copied to the character, and a phone's choices are not the
   * ones anybody wants waiting for them at a computer.
   */
  const PHONE_STORE = "gom-phone";
  /** How long two taps may be apart, and how far, to be one double-tap. */
  const TAP_GAP_MS = 350;
  const TAP_REACH = 24;
  /** How far and how fast a finger has to go sideways to change section. */
  const SWIPE_DISTANCE = 60;
  const SWIPE_MS = 600;
  /** The smallest and largest the log's text may be pinched to. */
  const PHONE_TEXT_LEAST = 7;
  const PHONE_TEXT_MOST = 22;
  /** How much of the screen has to be covered to count as the keyboard. */
  const PHONE_KEYBOARD = 150;

  const phoneQuery = window.matchMedia(PHONE);
  const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");

  /** The "New text" pill's timer, so a burst keeps one pill up. */
  let pillTimer = null;
  let slideTimer = null;
  /** A finger on the glass, from where and when. */
  let touchFrom = null;
  /** The last tap, for telling whether the next one makes it a double. */
  let lastTap = null;
  /** When a double-tap was last turned into a double-click. */
  let tappedTwiceAt = 0;

  function loadPhone() {
    try {
      const kept = JSON.parse(localStorage.getItem(PHONE_STORE) || "null");
      if (!kept) return;
      if (TABS.some(function (pair) { return pair[0] === kept.tab; })) phoneTab = kept.tab;
      if (kept.look === "dark" || kept.look === "light") phoneLook = kept.look;
      if (typeof kept.text === "number") phoneTextSize = textSize(kept.text);
      if (typeof kept.folded === "boolean") phoneFolded = kept.folded;
    } catch (e) {
      // Storage blocked: the phone starts on Text, following its own look.
    }
  }

  function savePhone() {
    try {
      localStorage.setItem(
        PHONE_STORE,
        JSON.stringify({ tab: phoneTab, look: phoneLook, text: phoneTextSize, folded: phoneFolded })
      );
    } catch (e) {
      // Nothing to do.
    }
  }

  /** Dark or light: what was chosen, or what the phone itself is set to. */
  function currentLook() {
    if (phoneLook) return phoneLook;
    return darkQuery.matches ? "dark" : "light";
  }

  /** The tabs, the pill and the look switch. Hidden unless on a phone. */
  function buildTabs() {
    const nav = document.createElement("nav");
    nav.id = "phone-tabs";
    nav.setAttribute("role", "tablist");
    nav.setAttribute("aria-label", "Sections");
    const buttons = {};
    let dot = null;
    let count = null;
    for (const pair of TABS) {
      const button = document.createElement("button");
      button.type = "button";
      button.setAttribute("role", "tab");
      button.dataset.tab = pair[0];
      const label = document.createElement("span");
      label.textContent = pair[1];
      button.appendChild(label);
      if (pair[0] === "text") {
        dot = document.createElement("span");
        dot.className = "phone-dot";
        dot.hidden = true;
        button.appendChild(dot);
      }
      if (pair[0] === "applications") {
        count = document.createElement("span");
        count.className = "phone-count";
        count.hidden = true;
        button.appendChild(count);
      }
      button.addEventListener("click", function () {
        showTab(pair[0]);
      });
      nav.appendChild(button);
      buttons[pair[0]] = button;
    }
    // The arrow keys between tabs, as a tab list is expected to do.
    nav.addEventListener("keydown", function (event) {
      if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
      event.preventDefault();
      step(event.key === "ArrowRight" ? 1 : -1);
      buttons[phoneTab].focus();
    });

    // Said once, for a few seconds, over whichever section is showing.
    const pill = document.createElement("button");
    pill.type = "button";
    pill.id = "phone-news";
    pill.hidden = true;
    const pillLabel = document.createElement("strong");
    pillLabel.textContent = "New text";
    const pillText = document.createElement("span");
    pill.append(pillLabel, pillText);
    pill.addEventListener("click", function () {
      showTab("text");
    });

    // Dark or light, at the top of the Applications section.
    const look = document.createElement("div");
    look.id = "phone-look";
    const lookLabel = document.createElement("span");
    lookLabel.textContent = "On every desktop";
    const group = document.createElement("div");
    group.className = "phone-look-group";
    group.setAttribute("role", "radiogroup");
    group.setAttribute("aria-label", "Appearance");
    const choices = {};
    for (const pair of [["dark", "Dark"], ["light", "Light"]]) {
      const choice = document.createElement("button");
      choice.type = "button";
      choice.setAttribute("role", "radio");
      choice.textContent = pair[1];
      choice.addEventListener("click", function () {
        phoneLook = pair[0];
        savePhone();
        phoneLayout();
      });
      group.appendChild(choice);
      choices[pair[0]] = choice;
    }
    look.append(lookLabel, group);

    // The ☰, in the top corner all the time: a tap folds the tabs away and
    // gives their height to the section, another opens them out again. The
    // keyboard coming up folds them by itself.
    const menu = document.createElement("button");
    menu.type = "button";
    menu.id = "phone-menu";
    menu.setAttribute("aria-label", "Sections");
    menu.setAttribute("aria-controls", "phone-tabs");
    menu.setAttribute("aria-expanded", "false");
    for (let bar = 0; bar < 3; bar++) menu.appendChild(document.createElement("span"));
    // Pressed without taking the cursor out of the line being typed into:
    // that would put the keyboard away, and the reason for the button with
    // it. A finger's tap is answered here and goes no further, which also
    // spares it the click that would answer it a second time.
    menu.addEventListener("mousedown", function (event) {
      event.preventDefault();
    });
    menu.addEventListener("touchend", function (event) {
      event.preventDefault();
      foldTabs();
    });
    menu.addEventListener("click", function () {
      foldTabs();
    });

    desktop.prepend(nav);
    desktop.append(menu, pill, look);
    tabRow = { nav, buttons, dot, count, menu, pill, pillText, look, choices };
  }

  /**
   * The ☰ pressed: fold the tabs away, or open them out again.
   *
   * Remembered, unless it is the keyboard that has them folded. That fold is
   * the keyboard's and goes when it goes, so a tap in the meantime opens them
   * only for now, and choosing a section folds them back.
   */
  function foldTabs() {
    const folded = document.documentElement.classList.contains("phone-folded");
    if (keyboardUp) {
      tabsOpen = folded;
    } else {
      phoneFolded = !folded;
      tabsOpen = false;
      savePhone();
    }
    drawFold();
  }

  /** Folded or not, from the three things that decide it. */
  function drawFold() {
    const folded = phone && (phoneFolded || keyboardUp) && !tabsOpen;
    document.documentElement.classList.toggle("phone-folded", folded);
    if (!tabRow) return;
    tabRow.menu.setAttribute("aria-expanded", folded ? "false" : "true");
    tabRow.menu.title = folded ? "Show the sections" : "Hide the sections";
  }

  /** Into or out of phone mode, as the screen says. */
  function phoneCheck() {
    const wanted = phoneQuery.matches;
    if (wanted === phone) return;
    phone = wanted;
    const root = document.documentElement;
    root.classList.toggle("phone", phone);
    closeMenu();
    if (phone) {
      // The keyboard's Enter says what it does. It already sends.
      input.setAttribute("enterkeyhint", "send");
      // One line that scrolls sideways rather than wrapping onto a second.
      input.setAttribute("wrap", "off");
    } else {
      input.removeAttribute("enterkeyhint");
      input.removeAttribute("wrap");
      delete root.dataset.tab;
      delete root.dataset.slide;
      root.classList.remove("phone-folded");
    }
    growInput();
    applyGeometry();
    fitKeyboard();
    if (!phone) {
      // Back at a computer: its screen is the one that lays the room out.
      screenSaid = "";
      tellScreen();
    }
  }

  /**
   * The one arrangement a phone has, in place of `applyGeometry`'s three.
   *
   * Nothing saved is changed: the pinned or floating window, the carried-off
   * map and the theme are all still there for the next time this is a
   * computer. Only what is on the page is put back to where the stylesheet
   * wants it.
   */
  function phoneLayout() {
    const root = document.documentElement;
    // The desktop's own two themes, so every window and control is drawn the
    // way that theme already draws it: the default for dark, paper for light.
    root.dataset.theme = currentLook() === "light" ? "paper" : "aqua";
    root.dataset.tab = phoneTab;
    root.style.setProperty("--phone-text", phoneTextSize + "px");
    desktop.classList.remove("text-pinned", "text-floating", "map-pinned", "text-minimized");
    textwindow.classList.remove("minimized");
    place(textwindow, null);
    place(mapPanel, null);
    place(form, null);
    textwindow.style.width = "";
    textwindow.style.height = "";
    form.style.width = "";
    desktop.style.removeProperty("--text-height");
    desktop.style.removeProperty("--text-width");
    measureInput();
    refitFaces();
    drawTabs();
    drawFold();
  }

  /** Which tab is lit, and which look is ticked. */
  function drawTabs() {
    if (!tabRow) return;
    for (const pair of TABS) {
      const button = tabRow.buttons[pair[0]];
      const on = pair[0] === phoneTab;
      button.setAttribute("aria-selected", on ? "true" : "false");
      button.tabIndex = on ? 0 : -1;
    }
    const look = currentLook();
    for (const name of ["dark", "light"]) {
      tabRow.choices[name].setAttribute("aria-checked", name === look ? "true" : "false");
    }
  }

  /** Show one section, sliding in from the side it is on. */
  function showTab(tab) {
    if (!TABS.some(function (pair) { return pair[0] === tab; })) return;
    const from = TABS.findIndex(function (pair) { return pair[0] === phoneTab; });
    const to = TABS.findIndex(function (pair) { return pair[0] === tab; });
    // A list open over one section does not follow to the next, and tabs
    // opened out over the keyboard have done their job.
    closeMenu();
    tabsOpen = false;
    drawFold();
    // The line you type into is only on Text, so leaving it puts the
    // keyboard away rather than leaving it up over nothing.
    if (tab !== "text" && document.activeElement === input) input.blur();
    if (tab === "text") hideNewText(true);
    if (tab === phoneTab) {
      drawTabs();
      return;
    }
    phoneTab = tab;
    savePhone();
    const root = document.documentElement;
    root.dataset.tab = tab;
    root.dataset.slide = to > from ? "left" : "right";
    if (slideTimer) stop(slideTimer);
    slideTimer = after(260, function () {
      slideTimer = null;
      delete root.dataset.slide;
    });
    drawTabs();
    // The log was hidden while text arrived; land at the end of it.
    if (tab === "text" && following) output.scrollTop = output.scrollHeight;
  }

  /** The next section along, or the one before. */
  function step(by) {
    const at = TABS.findIndex(function (pair) { return pair[0] === phoneTab; });
    const next = Math.max(0, Math.min(TABS.length - 1, at + by));
    showTab(TABS[next][0]);
  }

  /** A line has arrived while the text is out of sight. */
  function phoneNewText(text) {
    if (!tabRow) return;
    tabRow.dot.hidden = false;
    const said = String(text || "").trim();
    tabRow.pillText.textContent = said.length > 90 ? said.slice(0, 89) + "…" : said;
    tabRow.pill.hidden = false;
    tabRow.pill.classList.add("shown");
    // A burst keeps one pill up rather than stacking them.
    if (pillTimer) stop(pillTimer);
    pillTimer = after(3000, function () {
      pillTimer = null;
      hideNewText(false);
    });
  }

  /** Take the pill down; `read` takes the dot on the Text tab with it. */
  function hideNewText(read) {
    if (!tabRow) return;
    if (pillTimer) {
      stop(pillTimer);
      pillTimer = null;
    }
    tabRow.pill.classList.remove("shown");
    tabRow.pill.hidden = true;
    if (read) tabRow.dot.hidden = true;
  }

  /** The bell's number, on the Applications tab. */
  function phoneCount(count) {
    if (!tabRow) return;
    tabRow.count.hidden = !count;
    tabRow.count.textContent = count > 99 ? "99+" : String(count || "");
    tabRow.buttons.applications.setAttribute(
      "aria-label",
      count ? "Applications, " + count + " new" : "Applications"
    );
  }

  /** A text size within bounds, to the nearest half pixel. */
  function textSize(px) {
    const size = Math.round(Number(px) * 2) / 2;
    if (!isFinite(size)) return PHONE_TEXT_DEFAULT;
    return Math.max(PHONE_TEXT_LEAST, Math.min(PHONE_TEXT_MOST, size));
  }

  // ---- Pinching the log's text bigger or smaller ----
  //
  // Two fingers on the log: spread them and the text grows, pinch them and it
  // shrinks. The page itself is not zoomed — `touch-action` keeps the browser
  // out of it, and the move is cancelled here as well for browsers that
  // decide for themselves — so nothing else on the screen changes size.

  /** The pinch in progress: how far apart it started, and from what size. */
  let pinch = null;

  function fingersApart(touches) {
    const a = touches[0];
    const b = touches[1];
    return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
  }

  bind(output, "touchstart", function (event) {
    if (!phone || event.touches.length !== 2) return;
    pinch = {
      from: Math.max(1, fingersApart(event.touches)),
      size: phoneTextSize,
      // Where the reader was, as a share of the whole, so the same lines are
      // in front of them at the new size.
      at: output.scrollTop / Math.max(1, output.scrollHeight),
    };
  }, { passive: true });

  bind(output, "touchmove", function (event) {
    if (!pinch || event.touches.length !== 2) return;
    event.preventDefault();
    const size = textSize(pinch.size * (fingersApart(event.touches) / pinch.from));
    if (size === phoneTextSize) return;
    phoneTextSize = size;
    document.documentElement.style.setProperty("--phone-text", size + "px");
    if (following) {
      output.scrollTop = output.scrollHeight;
    } else {
      output.scrollTop = pinch.at * output.scrollHeight;
    }
  }, { passive: false });

  function pinchEnded(event) {
    if (!pinch || event.touches.length >= 2) return;
    pinch = null;
    savePhone();
  }
  bind(output, "touchend", pinchEnded);
  bind(output, "touchcancel", pinchEnded);

  // Safari's own pinch, which it starts whatever `touch-action` says.
  bind(output, "gesturestart", function (event) {
    if (phone) event.preventDefault();
  });

  /** Somebody asked for something to be opened, from the section they are on. */
  function phoneAsked() {
    askedFrom = phoneTab;
    askedAt = Date.now();
  }

  /**
   * Which section a new window belongs to.
   *
   * The one it was asked for from, if that was Applications — a window opened
   * from the things on every desktop stays among them — and otherwise the
   * Desktop, which is where a window opened by a command, a script or a face
   * goes. The phone moves to it: something was opened to be looked at.
   */
  function phoneTagWindow(panel) {
    const fromApps = askedFrom === "applications" && Date.now() - askedAt < 5000;
    panel.dataset.tab = fromApps ? "applications" : "desktop";
    askedFrom = null;
    if (phone && !restoring && panel.dataset.tab !== phoneTab) showTab(panel.dataset.tab);
  }

  /** The notifications list, as a sheet filling the Applications section. */
  function phoneSheet(panel) {
    if (phoneTab !== "applications") showTab("applications");
    floatAt(panel, 0, 0);
    panel.style.left = "";
    panel.style.top = "";
    panel.classList.add("phone-sheet");
    panel.classList.remove("notify-above", "notify-below");
    panel.nub.hidden = true;
  }

  /** Whether a swipe that started here may change section. */
  function swipeable(target) {
    if (!target || !target.closest) return false;
    // Typing, the map (which is dragged to look around), and anything that
    // says it wants its own sideways movement.
    if (target.closest("#inputbar, #map, input, textarea, select, [contenteditable], [data-no-swipe]")) {
      return false;
    }
    // Something that scrolls sideways is scrolled, not swiped past.
    for (let at = target; at && at !== document.body; at = at.parentElement) {
      if (at.scrollWidth > at.clientWidth + 2) {
        const overflow = getComputedStyle(at).overflowX;
        if (overflow === "auto" || overflow === "scroll") return false;
      }
    }
    const selected = window.getSelection && window.getSelection();
    return !(selected && String(selected).length);
  }

  /** Two taps close together on the same thing are a double-click. */
  function tapped(event, target) {
    const now = Date.now();
    if (
      lastTap &&
      lastTap.target === target &&
      now - lastTap.at < TAP_GAP_MS &&
      Math.abs(event.clientX - lastTap.x) + Math.abs(event.clientY - lastTap.y) < TAP_REACH
    ) {
      lastTap = null;
      tappedTwiceAt = now;
      // The same event a mouse sends, so every double-click handler on the
      // desktop — icons, shortcuts, faces, the rows in a list — answers to
      // it unchanged.
      target.dispatchEvent(
        new MouseEvent("dblclick", {
          bubbles: true,
          cancelable: true,
          view: window,
          clientX: event.clientX,
          clientY: event.clientY,
        })
      );
      return;
    }
    lastTap = { target: target, at: now, x: event.clientX, y: event.clientY };
  }

  bind(document, "pointerdown", function (event) {
    if (!phone || event.pointerType === "mouse" || !event.isPrimary) {
      touchFrom = null;
      return;
    }
    touchFrom = { x: event.clientX, y: event.clientY, at: Date.now(), target: event.target };
  }, true);

  bind(document, "pointercancel", function () {
    touchFrom = null;
  }, true);

  bind(document, "pointerup", function (event) {
    if (!phone || !touchFrom) return;
    const from = touchFrom;
    touchFrom = null;
    const dx = event.clientX - from.x;
    const dy = event.clientY - from.y;
    const took = Date.now() - from.at;
    if (Math.abs(dx) > SWIPE_DISTANCE && Math.abs(dy) < Math.abs(dx) / 2 && took < SWIPE_MS) {
      lastTap = null;
      if (swipeable(from.target)) step(dx < 0 ? 1 : -1);
      return;
    }
    if (Math.abs(dx) + Math.abs(dy) < 12 && took < 400) {
      if (from.target.closest && from.target.closest("input, textarea, select, [contenteditable]")) return;
      tapped(event, from.target);
    }
  }, true);

  // A phone that also turns a double-tap into a double-click of its own would
  // open the thing and then, a moment later, shut it again.
  bind(document, "dblclick", function (event) {
    if (phone && event.isTrusted && Date.now() - tappedTwiceAt < 700) {
      event.stopImmediatePropagation();
      event.preventDefault();
    }
  }, true);

  bind(phoneQuery, "change", phoneCheck);
  bind(darkQuery, "change", function () {
    if (phone && !phoneLook) phoneLayout();
  });

  // ---- Keeping the text above the keyboard ----
  //
  // The on-screen keyboard covers the bottom of the page without the page
  // being told. What a phone browser does say is where the part you can see
  // is — the visual viewport: how far down the page it starts, and how tall
  // it is. The log and the line you type into are hung from that, and from
  // nothing else.
  //
  // In particular not from `window.innerHeight`, which this used to subtract
  // from. Phone browsers change it on their own account whenever a toolbar
  // or the address bar slides in or out — which is what swiping up above the
  // keyboard does — and not at the same moment as the visual viewport. A
  // sum made between the two left the line floating a toolbar's height above
  // the keyboard until something else happened to move.

  const viewport = window.visualViewport;
  /** What was last written, so a check that finds nothing new writes nothing. */
  let fitted = "";
  /** The tallest the visible part has been, this way up, in screen pixels. */
  let tallest = 0;
  let tallestWide = 0;
  /** The check after the browser has finished moving things, if one is due. */
  let fitLater = null;
  /** A check every so often while the line has the cursor; see below. */
  let keyboardWatch = null;

  function fitKeyboard() {
    if (!viewport) return;
    const root = document.documentElement;
    const top = Math.round(viewport.offsetTop);
    const tall = Math.round(viewport.height);
    const said = top + ":" + tall;
    if (said !== fitted) {
      fitted = said;
      root.style.setProperty("--vv-top", top + "px");
      root.style.setProperty("--vv-height", tall + "px");
    }
    // The keyboard, measured as how much shorter the visible part is than the
    // tallest it has been the same way up. Zooming in leaves that alone — it
    // shrinks the part you can see and enlarges it by the same amount — and a
    // toolbar sliding away is tens of pixels where a keyboard is hundreds.
    const seen = viewport.height * viewport.scale;
    const wide = Math.round(viewport.width * viewport.scale);
    if (wide !== tallestWide) {
      // Turned round, so the tallest it has been means nothing any more.
      tallestWide = wide;
      tallest = 0;
    }
    tallest = Math.max(tallest, seen);
    // While the keyboard is up the tabs fold away and give their height to
    // the log. With it gone they are as they were before it came.
    const up = phone && tallest - seen > PHONE_KEYBOARD;
    if (up !== keyboardUp) {
      keyboardUp = up;
      if (!up) tabsOpen = false;
      drawFold();
    }
  }

  /**
   * Now, and once more when the browser has finished moving things. Several
   * of them say a viewport has changed before the change has settled, and
   * never say so again once it has.
   */
  function fitSoon() {
    fitKeyboard();
    if (fitLater) stop(fitLater);
    fitLater = after(250, function () {
      fitLater = null;
      fitKeyboard();
    });
  }

  if (viewport) {
    bind(viewport, "resize", fitSoon);
    bind(viewport, "scroll", fitSoon);
  }
  bind(window, "resize", fitSoon);
  bind(window, "scroll", fitSoon);

  // A finger dragged up or down on the line you type into moves nothing.
  // `touch-action` says so too, but a browser with the page zoomed, or with
  // the keyboard up, may pan the page all the same — so the move is refused
  // here, where it cannot be argued with. Sideways is still the line's own,
  // for scrolling back along what has been typed.
  let lineTouch = null;
  bind(form, "touchstart", function (event) {
    lineTouch = phone && event.touches.length === 1
      ? { x: event.touches[0].clientX, y: event.touches[0].clientY }
      : null;
  }, { passive: true });
  bind(form, "touchmove", function (event) {
    if (!lineTouch || event.touches.length !== 1) return;
    const dx = Math.abs(event.touches[0].clientX - lineTouch.x);
    const dy = Math.abs(event.touches[0].clientY - lineTouch.y);
    if (dy > dx) event.preventDefault();
  }, { passive: false });

  // And while the line has the cursor, a look four times a second, because
  // the keyboard is up and the one thing that matters is that the line sits on
  // top of it. A look that finds nothing changed writes nothing; it is there
  // for the browser that moved something and said nothing about it.
  bind(input, "focus", function () {
    if (!phone) return;
    fitSoon();
    if (!keyboardWatch) keyboardWatch = every(250, fitKeyboard);
  });
  bind(input, "blur", function () {
    if (keyboardWatch) {
      stop(keyboardWatch);
      keyboardWatch = null;
    }
    fitSoon();
  });

  /** Give the page back as a desktop found it, for whatever comes next. */
  function phoneLeave() {
    if (tabRow) {
      tabRow.nav.remove();
      tabRow.menu.remove();
      tabRow.pill.remove();
      tabRow.look.remove();
      tabRow = null;
    }
    phone = false;
    const root = document.documentElement;
    root.classList.remove("phone");
    delete root.dataset.tab;
    delete root.dataset.slide;
    root.style.removeProperty("--vv-top");
    root.style.removeProperty("--vv-height");
    root.style.removeProperty("--phone-text");
    if (keyboardWatch) {
      stop(keyboardWatch);
      keyboardWatch = null;
    }
    root.classList.remove("phone-folded");
    keyboardUp = false;
    tabsOpen = false;
    input.removeAttribute("enterkeyhint");
    input.removeAttribute("wrap");
  }

  loadPhone();
  buildTabs();
  phoneCheck();

  restore(saved);

  return {
    receive: receive,
    picture: doomPicture,
    opened: opened,
    closed: closed,
    note: sayLine,
    offerReload: offerReload,
    snapshot: snapshot,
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

/** Which version of this file is running, filled in by the server as it sent
    it. The shell reads it after importing, because what it asked for and what
    it got are not always the same file. */
export const TAG = "__GOM_TAG__";

export function attach(ctx, saved) {
  live = makeApp(ctx, saved);
}

export function detach() {
  if (!live) return null;
  const saved = live.detach();
  live = null;
  return saved;
}

/** What the desktop is looking at, without taking it down: for a reload,
    which leaves nothing behind to take down. */
export function snapshot() {
  return live ? live.snapshot() : null;
}

export function receive(message) {
  if (live) live.receive(message);
}

/** A picture from a game of Doom, as the bytes it arrived as. */
export function picture(buffer) {
  if (live) live.picture(buffer);
}

export function opened(how) {
  if (live) live.opened(how);
}

export function closed() {
  if (live) live.closed();
}

export function note(text) {
  if (live) live.note(text);
}

export function offerReload(stubborn) {
  if (live) live.offerReload(stubborn);
}

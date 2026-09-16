#!/usr/bin/env python3
"""Write web/emoji.json — the table the picker searches.

Run it from the top of the tree:

    python3 tools/emoji.py

Everything it needs is already on a Linux desktop, which is the point. There is
no vendored dataset to keep in step with an upstream, nothing is downloaded, and
the two sources are ones that cannot disagree with the browser:

  * **Which characters are emoji** comes out of the colour emoji font itself.
    A font's cmap is the list of characters it can draw, so a glyph in that list
    is a glyph the person running the picker will see; anything else would be a
    cell with a box in it. The format 12 subtable is read here by hand rather
    than with a library, because it is a header and a list of ranges.

  * **What each one is called** comes from Python's own `unicodedata`, which is
    the Unicode character database. `unicodedata.name('\\U0001F600')` is
    "GRINNING FACE". Names are facts about the standard, so there is no licence
    question and nothing to attribute.

What is *not* here is CLDR's keyword lists — the ones that know "joy" finds 😂.
Those ship as XML with the CLDR release and are on no machine by default, so the
handful that matter are written into `app.js` beside the picker instead, where
they read as the editorial decision they are.
"""

import json
import struct
import sys
import unicodedata
from pathlib import Path

FONT = Path("/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf")
COUNTRIES = Path("/usr/share/iso-codes/json/iso_3166-1.json")
OUT = Path("web/emoji.json")

# The first regional indicator, "A". A country flag is two of these — GB is
# the letters G and B, and a font draws the pair as one picture.
FIRST_INDICATOR = 0x1F1E6

# Flags the font draws that ISO 3166-1 does not name, because they are not
# countries. Short enough to write down, and a flag with no name is a flag
# nothing can find.
ALSO_FLAGS = {
    "AC": "Ascension Island",
    "CP": "Clipperton Island",
    "DG": "Diego Garcia",
    "EA": "Ceuta & Melilla",
    "EU": "European Union",
    "IC": "Canary Islands",
    "TA": "Tristan da Cunha",
    "UN": "United Nations",
    "XK": "Kosovo",
}

# The tabs, in the order a phone shows them, and the code point ranges each
# holds. First match wins, so the order within this list matters: the ranges
# overlap because Unicode assigned emoji in the order they were accepted rather
# than by subject.
#
# The last entry is a catch-all. A block that nobody has sorted yet lands in
# Objects, which is the honest place for "a thing, and we have not said what
# kind" — and it is where a new Unicode release will put its additions until
# somebody comes back and files them.
GROUPS = [
    ("smileys", "Smileys", [
        (0x1F600, 0x1F64F), (0x1F910, 0x1F92F), (0x1F970, 0x1F97A),
        (0x1FAE0, 0x1FAE8), (0x263A, 0x263A), (0x2639, 0x2639),
    ]),
    ("people", "People", [
        (0x1F464, 0x1F487), (0x1F574, 0x1F57A), (0x1F645, 0x1F64F),
        (0x1F930, 0x1F93E), (0x1F9D0, 0x1F9DF), (0x1FAC0, 0x1FAC5),
        (0x1F440, 0x1F450), (0x1F590, 0x1F596), (0x1FAF0, 0x1FAF8),
        (0x270A, 0x270D), (0x261D, 0x261D),
    ]),
    ("nature", "Animals & Nature", [
        (0x1F400, 0x1F43F), (0x1F980, 0x1F9AE), (0x1F330, 0x1F344),
        (0x1F337, 0x1F343), (0x1FAB0, 0x1FABF), (0x1F54A, 0x1F54A),
        (0x1F577, 0x1F578), (0x2618, 0x2618), (0x1F41B, 0x1F42F),
    ]),
    ("food", "Food & Drink", [
        (0x1F32D, 0x1F37F), (0x1F950, 0x1F96F), (0x1F9C0, 0x1F9CB),
        (0x1FAD0, 0x1FADB), (0x2615, 0x2615),
    ]),
    ("activity", "Activity", [
        (0x1F3A0, 0x1F3CA), (0x1F3CF, 0x1F3F0), (0x1F93F, 0x1F94F),
        (0x26BD, 0x26BE), (0x26F7, 0x26FA), (0x1F004, 0x1F004),
        (0x1F0CF, 0x1F0CF), (0x1FA80, 0x1FA89),
    ]),
    ("travel", "Travel & Places", [
        (0x1F680, 0x1F6FF), (0x1F30D, 0x1F32C), (0x1F3E0, 0x1F3F0),
        (0x1F5FA, 0x1F5FF), (0x26F0, 0x26F5), (0x2708, 0x2708),
        (0x1F300, 0x1F32C), (0x26E9, 0x26EA),
    ]),
    ("objects", "Objects", [
        (0x1F4A1, 0x1F4FF), (0x1F50B, 0x1F53D), (0x1F6AA, 0x1F6BF),
        (0x1F9F0, 0x1F9FF), (0x1FA70, 0x1FA7F), (0x1FA90, 0x1FABF),
        (0x231A, 0x231B), (0x1F4BB, 0x1F4DF),
    ]),
    ("symbols", "Symbols", [
        (0x2600, 0x27BF), (0x1F500, 0x1F50A), (0x1F52E, 0x1F53D),
        (0x2B00, 0x2BFF), (0x2190, 0x21FF), (0x00A9, 0x00AE),
        (0x1F191, 0x1F19A), (0x1F900, 0x1F909),
    ]),
    ("flags", "Flags", [
        (0x1F1E6, 0x1F1FF), (0x1F3F3, 0x1F3F4), (0x1F6A9, 0x1F6A9),
        (0x1F38C, 0x1F38C), (0x1F3C1, 0x1F3C1),
    ]),
    ("objects", "Objects", [(0x0000, 0x10FFFF)]),
]


def covered(font: Path) -> set:
    """Every code point the font can draw, out of its cmap.

    Only the format 12 subtable is looked at. It is the one that reaches past
    the first 65,536 characters, which is where all but a handful of emoji live
    — a font that had only a format 4 table could not draw them at all.
    """
    data = font.read_bytes()
    tables = {}
    for i in range(struct.unpack(">H", data[4:6])[0]):
        at = 12 + i * 16
        tag = data[at:at + 4].decode("latin1")
        tables[tag] = struct.unpack(">II", data[at + 8:at + 16])
    if "cmap" not in tables:
        raise SystemExit(f"{font} has no cmap")

    start, _ = tables["cmap"]
    wide = None
    for i in range(struct.unpack(">H", data[start + 2:start + 4])[0]):
        record = start + 4 + i * 8
        _pid, _eid, offset = struct.unpack(">HHI", data[record:record + 8])
        sub = start + offset
        if struct.unpack(">H", data[sub:sub + 2])[0] == 12:
            wide = sub
            break
    if wide is None:
        raise SystemExit(f"{font} has no format 12 cmap, so it holds no emoji")

    points = set()
    for g in range(struct.unpack(">I", data[wide + 12:wide + 16])[0]):
        at = wide + 16 + g * 12
        low, high, _glyph = struct.unpack(">III", data[at:at + 12])
        points.update(range(low, high + 1))
    return points




# ---- Flags -----------------------------------------------------------------
#
# A country flag is not a character. It is two regional indicators — the
# letters of the country's code, drawn as letters by a font that does not know
# the pair and as one picture by a font that does. So the emoji table cannot
# find them the way it finds everything else, by walking the cmap: on that
# walk they are twenty-six letter tiles, which is what the Flags tab used to
# hold and why it was worthless.
#
# Which pairs the font can actually draw is written down in its GSUB table, as
# ligature substitutions. That is the same question asked of the same authority
# as everywhere else here — the font's own idea of what it can draw — and it
# means the tab cannot offer a flag that comes out as two letters.


def tables(data):
    out = {}
    for i in range(struct.unpack(">H", data[4:6])[0]):
        at = 12 + i * 16
        out[data[at:at + 4].decode("latin1")] = struct.unpack(">II", data[at + 8:at + 16])
    return out


def coverage(data, at):
    """The glyph ids a coverage table lists, in coverage-index order."""
    fmt = struct.unpack(">H", data[at:at + 2])[0]
    if fmt == 1:
        n = struct.unpack(">H", data[at + 2:at + 4])[0]
        return list(struct.unpack(">%dH" % n, data[at + 4:at + 4 + n * 2]))
    if fmt == 2:
        n = struct.unpack(">H", data[at + 2:at + 4])[0]
        out = []
        for i in range(n):
            s, e, _start = struct.unpack(">HHH", data[at + 4 + i * 6:at + 10 + i * 6])
            out.extend(range(s, e + 1))
        return out
    return []


def ligatures(data, start):
    """Every ligature in the GSUB, as (first_glyph, [components], result)."""
    _v, _script, _feature, lookup_off = struct.unpack(">IHHH", data[start:start + 10])
    lookups = start + lookup_off
    found = []
    for i in range(struct.unpack(">H", data[lookups:lookups + 2])[0]):
        off = struct.unpack(">H", data[lookups + 2 + i * 2:lookups + 4 + i * 2])[0]
        lookup = lookups + off
        kind, _flag, subs = struct.unpack(">HHH", data[lookup:lookup + 6])
        for j in range(subs):
            sub = lookup + struct.unpack(">H", data[lookup + 6 + j * 2:lookup + 8 + j * 2])[0]
            here = kind
            if here == 7:  # extension: the real one is behind a 32-bit offset
                _fmt, here, ext = struct.unpack(">HHI", data[sub:sub + 8])
                sub = sub + ext
            if here != 4:
                continue
            fmt = struct.unpack(">H", data[sub:sub + 2])[0]
            if fmt != 1:
                continue
            cov_off, set_count = struct.unpack(">HH", data[sub + 2:sub + 6])
            firsts = coverage(data, sub + cov_off)
            for k in range(set_count):
                lig_set = sub + struct.unpack(">H", data[sub + 6 + k * 2:sub + 8 + k * 2])[0]
                count = struct.unpack(">H", data[lig_set:lig_set + 2])[0]
                for m in range(count):
                    lig = lig_set + struct.unpack(
                        ">H", data[lig_set + 2 + m * 2:lig_set + 4 + m * 2])[0]
                    result, comps = struct.unpack(">HH", data[lig:lig + 4])
                    rest = list(struct.unpack(
                        ">%dH" % (comps - 1), data[lig + 4:lig + 4 + (comps - 1) * 2]))
                    if k < len(firsts):
                        found.append((firsts[k], rest, result))
    return found


def flag_names() -> dict:
    """Two-letter code to country name, from the ISO list on this machine."""
    names = dict(ALSO_FLAGS)
    if COUNTRIES.exists():
        listed = json.loads(COUNTRIES.read_text(encoding="utf-8"))["3166-1"]
        for one in listed:
            code = one.get("alpha_2", "")
            if code:
                names.setdefault(code, one.get("name", code))
    return names


def flags(data: bytes, where: dict) -> list:
    """Every two-letter flag the font can draw, with the country's name."""
    if "GSUB" not in where or "cmap" not in where:
        return []

    # Glyph id back to code point, so a ligature's parts can be read as letters.
    start, _ = where["cmap"]
    wide = None
    for i in range(struct.unpack(">H", data[start + 2:start + 4])[0]):
        record = start + 4 + i * 8
        _pid, _eid, offset = struct.unpack(">HHI", data[record:record + 8])
        if struct.unpack(">H", data[start + offset:start + offset + 2])[0] == 12:
            wide = start + offset
            break
    if wide is None:
        return []
    back = {}
    for g in range(struct.unpack(">I", data[wide + 12:wide + 16])[0]):
        at = wide + 16 + g * 12
        low, high, glyph = struct.unpack(">III", data[at:at + 12])
        for n, code in enumerate(range(low, high + 1)):
            back[glyph + n] = code

    named = flag_names()
    out = []
    for first, rest, _result in ligatures(data, where["GSUB"][0]):
        points = [back.get(first)] + [back.get(one) for one in rest]
        if len(points) != 2 or any(p is None for p in points):
            continue
        if not all(FIRST_INDICATOR <= p <= FIRST_INDICATOR + 25 for p in points):
            continue
        code = "".join(chr(ord("A") + p - FIRST_INDICATOR) for p in points)
        out.append(["".join(chr(p) for p in points), named.get(code, code).lower()])
    out.sort(key=lambda one: one[1])
    return out


def group_of(code: int) -> str:
    for key, _name, ranges in GROUPS:
        for low, high in ranges:
            if low <= code <= high:
                return key
    return "objects"


def main() -> int:
    if not FONT.exists():
        raise SystemExit(
            f"{FONT} is not here. Install fonts-noto-color-emoji, or point FONT\n"
            "at another colour emoji font — the cmap of any of them will do."
        )
    if not OUT.parent.is_dir():
        raise SystemExit(f"run this from the top of the tree; there is no {OUT.parent}/")

    raw = FONT.read_bytes()
    covered_tables = tables(raw)
    held = {key: [] for key, _name, _ranges in GROUPS}
    for code in sorted(covered(FONT)):
        character = chr(code)
        # Only the pictographs. A colour emoji font covers a good deal that is
        # not one: the ASCII digits and `#` and `*`, because those are the base
        # of the keycap sequences; the zero-width joiner and the variation
        # selector, which are the glue inside a family or a flag; and the
        # ninety-odd invisible tag characters. Unicode's own category tells
        # them apart — a thing you can see and press is `So`, "symbol, other",
        # and every one of the others is a mark, a format character or a digit.
        #
        # This is worth doing by category rather than by a list of exceptions:
        # the exceptions are what a new Unicode release adds more of.
        if unicodedata.category(character) != "So":
            continue
        # The twenty-six regional indicators are left out on purpose. Alone
        # each one is a letter in a box and means nothing; in pairs they are
        # the flags, which are added below as the sequences they really are.
        if FIRST_INDICATOR <= code <= FIRST_INDICATOR + 25:
            continue
        try:
            name = unicodedata.name(character).lower()
        except ValueError:
            # A code point the font draws and the standard has not named. Left
            # out rather than shown namelessly: search is what makes a table
            # this size usable, and a row nothing can find is a row in the way.
            continue
        held[group_of(code)].append([character, name])

    # And the flags, which are pairs rather than characters and so are not on
    # the walk above at all.
    held["flags"] = flags(FONT.read_bytes(), covered_tables) + held["flags"]

    # In the order the tabs stand in, and without the empty ones — a tab that
    # opens on nothing is a tab somebody presses once.
    seen, groups = set(), []
    for key, name, _ranges in GROUPS:
        if key in seen or not held[key]:
            continue
        seen.add(key)
        groups.append({"key": key, "name": name, "emoji": held[key]})

    table = {"version": 1, "groups": groups}
    OUT.write_text(
        json.dumps(table, ensure_ascii=False, separators=(",", ":")) + "\n",
        encoding="utf-8",
    )
    total = sum(len(one["emoji"]) for one in groups)
    print(f"{OUT}: {total} emoji in {len(groups)} groups, {OUT.stat().st_size} bytes")
    for one in groups:
        print(f"  {one['key']:9} {len(one['emoji']):4}  {''.join(e[0] for e in one['emoji'][:12])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

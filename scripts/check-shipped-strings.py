#!/usr/bin/env python3
"""No em dash and no emoji in what a person sees: the Rust sources of the crates and the site.

`check-prose.py` guards documents and comments; this guards the strings that reach a screen.
Box drawing, braille (qoop's dots), arrows, the dingbats and symbols terminals draw as text
(check marks, the prompt chevron, a warning sign) and Nerd Font private-use glyphs are allowed.
What is flagged is a pictograph (U+1F000 to U+1FAFF), a character that draws as a colour emoji
by default (a short list in the BMP, such as the green check box and the cross mark), and the
emoji presentation selector U+FE0F.

Rust tests are left out by a precise rule, not a blanket skip: a `#[cfg(test)]` module (from its
attribute at column 0 to the closing brace at column 0, which rustfmt guarantees), and the files
`tests.rs`, `*_tests.rs`, `*_test.rs`. A fixture there may carry any character a terminal can show.

Usage: check-shipped-strings.py [ROOT]   (ROOT defaults to the current directory)
"""

import pathlib
import re
import sys

# Code points, not literal characters, so this checker does not trip over itself.
EM = chr(0x2014)
# Pictographs, then the BMP characters whose default presentation is a colour emoji (Unicode
# Emoji_Presentation=Yes below U+1F000), then the selector that forces emoji presentation.
EMOJI_RANGES = [
    (0x1F000, 0x1FAFF),
    (0x231A, 0x231B), (0x23E9, 0x23EC), (0x23F0, 0x23F0), (0x23F3, 0x23F3),
    (0x25FD, 0x25FE), (0x2614, 0x2615), (0x2648, 0x2653), (0x267F, 0x267F),
    (0x2693, 0x2693), (0x26A1, 0x26A1), (0x26AA, 0x26AB), (0x26BD, 0x26BE),
    (0x26C4, 0x26C5), (0x26CE, 0x26CE), (0x26D4, 0x26D4), (0x26EA, 0x26EA),
    (0x26F2, 0x26F3), (0x26F5, 0x26F5), (0x26FA, 0x26FA), (0x26FD, 0x26FD),
    (0x2705, 0x2705), (0x270A, 0x270B), (0x2728, 0x2728), (0x274C, 0x274C),
    (0x274E, 0x274E), (0x2753, 0x2755), (0x2757, 0x2757), (0x2795, 0x2797),
    (0x27B0, 0x27B0), (0x27BF, 0x27BF), (0x2B1B, 0x2B1C), (0x2B50, 0x2B50),
    (0x2B55, 0x2B55), (0xFE0F, 0xFE0F),
]
EMOJI = re.compile("[" + "".join(f"{chr(a)}-{chr(b)}" for a, b in EMOJI_RANGES) + "]")
TEXT_SUFFIXES = {".html", ".css", ".js", ".md", ".json", ".txt", ".svg", ".yml", ".astro"}
TEST_FILE = re.compile(r"(^tests|_tests?)\.rs$")


def rust_lines(path):
    """The lines of a Rust file outside `#[cfg(test)] mod ... { }` blocks."""
    lines = path.read_text(errors="ignore").splitlines()
    skipping = False
    for n, line in enumerate(lines, 1):
        if not skipping and line.startswith("#[cfg(test)]"):
            skipping = n < len(lines) and lines[n].startswith("mod ")
        if skipping:
            if line.startswith("}"):
                skipping = False
            continue
        yield n, line


def site_lines(path):
    yield from enumerate(path.read_text(errors="ignore").splitlines(), 1)


root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
scans = [
    (p, rust_lines)
    for p in sorted(root.glob("crates/*/src/**/*.rs"))
    if not TEST_FILE.search(p.name)
] + [
    (p, site_lines)
    for p in sorted((root / "site").rglob("*"))
    if p.is_file() and p.suffix in TEXT_SUFFIXES
]

fail = []
for path, lines in scans:
    for n, line in lines(path):
        if EM in line:
            fail.append(f"{path.relative_to(root)}:{n}: em dash: {line.strip()[:90]}")
        for m in EMOJI.finditer(line):
            fail.append(
                f"{path.relative_to(root)}:{n}: emoji U+{ord(m.group()):04X}: {line.strip()[:90]}"
            )

if fail:
    for x in fail:
        print("FAIL " + x)
    sys.exit(1)
print(f"OK  {len(scans)} files, no em dash or emoji in shipped strings")

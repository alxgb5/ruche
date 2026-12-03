#!/usr/bin/env python3
"""Writes docs/configuration.md from .env.example, the one reference of the RUCHE_* variables.

Usage: scripts/config-reference.py           rewrite docs/configuration.md
       scripts/config-reference.py --check   fail when it is not up to date
       scripts/config-reference.py --self-test
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCE = ROOT / ".env.example"
TARGET = ROOT / "docs" / "configuration.md"

SECTION = re.compile(r"^# --- (.+) ---$")
VARIABLE = re.compile(r"^(RUCHE_[A-Z0-9_]+)=(.*)$")
# Read by the test suite only, never by the program.
SKIPPED = ("Tests only",)

HEAD = """\
<!-- Generated from .env.example by scripts/config-reference.py. Do not edit by hand. -->

# Configuration reference

Ruche is configured with environment variables only, from the process environment or from the file
`RUCHE_ENV_FILE` names. Ruche has **no built-in default**: a value shown here as an example is a
suggestion from [`.env.example`](../.env.example). When a required variable is missing, Ruche does
not start and names it. `ruche check-config` checks a configuration without starting anything.
"""


def parse(text):
    """[(section, [(comment lines, [(name, example)])])]"""
    sections, comments, group = [], [], None
    for number, line in enumerate(text.splitlines(), 1):
        title = SECTION.match(line)
        variable = VARIABLE.match(line)
        if title:
            sections.append((title.group(1), []))
            comments, group = [], None
        elif not sections:
            continue  # the header of the file
        elif line.startswith("#"):
            comments.append(line[2:] if line.startswith("# ") else line[1:])
            group = None
        elif variable:
            if group is None:
                if not comments:
                    raise ValueError(f"line {number}: {variable.group(1)} has no comment")
                group = (comments, [])
                sections[-1][1].append(group)
                comments = []
            group[1].append((variable.group(1), variable.group(2)))
        elif line.strip():
            raise ValueError(f"line {number}: neither a comment, a variable nor a section")
        else:
            group = None
    return sections


def prose(text):
    """Plain text of a comment as Markdown: no accidental HTML, variable names as code."""
    text = re.sub(r"(?<![\w(])_FILE\b", "`_FILE`", text)
    # Addresses and variable names (with their value, if given) become code spans.
    code = r"https?://[^\s,;()]*[^\s,;().]|RUCHE_[A-Z0-9_]*[A-Z0-9](?:\(_FILE\)|=[a-z]+)?"
    text = re.sub(code, lambda m: f"`{m.group(0)}`", text)
    parts = text.split("`")
    for i in range(0, len(parts), 2):  # outside code spans
        parts[i] = parts[i].replace("<", "&lt;").replace(">", "&gt;").replace("*", "\\*")
    return "`".join(parts)


def paragraphs(comments):
    """Lines indented under a comment become list items; the others are joined."""
    blocks = []
    for line in comments:
        if line.startswith("  "):
            if blocks and blocks[-1][0] == "item" and not re.match(r"\s+\S+:\s", line):
                blocks[-1][1].append(line.strip())
            else:
                blocks.append(("item", [line.strip()]))
        elif blocks and blocks[-1][0] == "text":
            blocks[-1][1].append(line.strip())
        else:
            blocks.append(("text", [line.strip()]))
    out, previous = [], None
    for kind, lines in blocks:
        text = prose(" ".join(lines))
        if kind == "item":
            out.append(("\n" if previous == "item" else "\n\n") + "- " + text)
        else:
            out.append(("\n\n" if out else "") + text)
        previous = kind
    return "".join(out).strip()


def render(sections):
    out = [HEAD]
    for title, groups in sections:
        if title.startswith(SKIPPED):
            continue
        out.append(f"\n## {prose(title)}\n")
        for comments, variables in groups:
            out.append("\n### " + ", ".join(f"`{name}`" for name, _ in variables) + "\n")
            out.append("\n" + paragraphs(comments) + "\n")
            examples = [f"{name}={value}" for name, value in variables if value]
            if examples:
                out.append("\nExample:\n\n```sh\n" + "\n".join(examples) + "\n```\n")
    return "".join(out)


def self_test():
    sample = (
        "# header\n\n# --- Core ---\n# Required: <dir> of RUCHE_X.\nRUCHE_X=/path\nRUCHE_Y=\n"
        "# At https://h/<o>/x and RUCHE_X=jit.\n# Choose.\n#   a: one\n#   b: two\nRUCHE_Z=\n"
        "# --- Tests only (never read) ---\n# t\nRUCHE_TEST_A=\n"
    )
    page = render(parse(sample))
    for expected in (
        "## Core",
        "### `RUCHE_X`, `RUCHE_Y`",
        "Required: &lt;dir&gt; of `RUCHE_X`.",
        "RUCHE_X=/path",
        "- a: one\n- b: two",
        "`https://h/<o>/x` and `RUCHE_X=jit`.",
    ):
        assert expected in page, expected
    assert "RUCHE_TEST_A" not in page and "header" not in page
    for broken in ("# --- A ---\nRUCHE_X=\n", "# --- A ---\n# c\nOTHER=1\n"):
        try:
            parse(broken)
        except ValueError:
            continue
        raise AssertionError(f"accepted: {broken!r}")
    print("configuration reference self-test: ok")


def main(argv):
    if argv == ["--self-test"]:
        self_test()
        return 0
    page = render(parse(SOURCE.read_text(encoding="utf-8")))
    if argv == ["--check"]:
        if not TARGET.exists() or TARGET.read_text(encoding="utf-8") != page:
            print("docs/configuration.md is not up to date: run scripts/config-reference.py", file=sys.stderr)
            return 1
        print("configuration reference: up to date")
        return 0
    if argv:
        print(__doc__, file=sys.stderr)
        return 2
    TARGET.write_text(page, encoding="utf-8")
    print(f"wrote {TARGET.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

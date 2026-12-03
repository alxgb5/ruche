#!/usr/bin/env python3
"""Builds and checks the public site (site/README.md). It writes files, it publishes nothing.

Usage: scripts/site.py build <outdir>   landing page at the root, documentation under docs/
       scripts/site.py check <outdir>   broken links and anchors, anything loaded from elsewhere
       scripts/site.py check-sources    every document is placed, the examples agree
       scripts/site.py --self-test

`build` reads SITE_REPO_URL, SITE_REF, SITE_URL (required) and MDBOOK (optional).
"""
import html.parser
import os
import pathlib
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
MARKER = ".ruche-site"

# Documents of the site, and the name of their page. site/SUMMARY.md orders them.
PAGES = {
    "docs/installation.md": "installation.md",
    "docs/first-setup.md": "first-setup.md",
    "docs/github-connection.md": "github-connection.md",
    "docs/docker.md": "docker.md",
    "docs/operations.md": "operations.md",
    "docs/state-formats.md": "state-formats.md",
    "docs/configuration.md": "configuration.md",
    "docs/security-review.md": "security-review.md",
    "docs/architecture.md": "architecture.md",
    "docs/acceptance.md": "acceptance.md",
    "docs/releasing.md": "releasing.md",
    "SECURITY.md": "security-policy.md",
    "CHANGELOG.md": "changelog.md",
    "CONTRIBUTING.md": "contributing.md",
}
# Working notes: readable in the repository, not pages of the site.
NOT_PAGES = {"docs/measurements.md", "docs/real-github-replay.md", "docs/assets/README.md"}

LINK = re.compile(r"(!?)\[((?:[^\[\]]|\[[^\[\]]*\])*)\]\(([^()\s]+)\)")
DOCUMENT = re.compile(r"`([A-Za-z0-9_./-]+\.md)(#[A-Za-z0-9_-]+)?`")
FENCE = re.compile(r"^[ \t]*(`{3,}|~{3,})[ \t]*([A-Za-z0-9_-]*)")


class Broken(Exception):
    pass


def resolve(source, target):
    """The file of the repository a relative reference of `source` names, or None."""
    path = posixpath.normpath(posixpath.join(posixpath.dirname(source), target))
    if path.startswith("..") or not (ROOT / path).exists():
        return None
    return path


def rewrite_prose(source, text, repo_url, ref):
    links = []

    def keep(result):
        links.append(result)
        return f"\0{len(links) - 1}\0"

    def link(match):
        image, label, url = match.groups()
        if urllib.parse.urlsplit(url).scheme or url.startswith("#"):
            return keep(match.group(0))
        target, _, anchor = url.partition("#")
        path = resolve(source, target)
        if path is None:
            raise Broken(f"{source}: no such file: {url}")
        anchor = "#" + anchor if anchor else ""
        if path in PAGES:
            return keep(f"{image}[{label}]({PAGES[path]}{anchor})")
        kind = "tree" if (ROOT / path).is_dir() else "blob"
        return keep(f"{image}[{label}]({repo_url}/{kind}/{ref}/{path}{anchor})")

    def document(match):
        target, anchor = match.group(1), match.group(2) or ""
        # `docs/x.md` is written from the root, `x.md` next to the file.
        path = target if target in PAGES else resolve(source, target)
        if path not in PAGES or path == source:
            return match.group(0)
        return f"[{match.group(0)}]({PAGES[path]}{anchor})"

    text = LINK.sub(link, text)
    text = DOCUMENT.sub(document, text)
    return re.sub(r"\0(\d+)\0", lambda m: links[int(m.group(1))], text)


def rewrite(source, text, repo_url, ref):
    """The text of one document as a page: links between files fixed, code left as it is."""
    out, prose, fence, mermaid = [], [], None, False

    def flush():
        if prose:
            out.append(rewrite_prose(source, "".join(prose), repo_url, ref))
            prose.clear()

    for line in text.splitlines(keepends=True):
        found = FENCE.match(line)
        if fence is None and found:
            flush()
            fence, mermaid = found.group(1), found.group(2) == "mermaid"
            if mermaid:
                out.append(f"*Diagram: [drawn on GitHub]({repo_url}/blob/{ref}/{source}).*\n")
                continue
        elif fence is not None and line.strip().startswith(fence) and not line.strip().strip(fence[0]):
            fence = None
            if mermaid:
                mermaid = False
                continue
        elif fence is None:
            prose.append(line)
            continue
        if not mermaid:
            out.append(line)
    flush()
    if fence is not None:
        raise Broken(f"{source}: a code block is not closed")
    return "".join(out)


def example(path):
    """The complete jit example of a document."""
    for block in re.findall(r"^```sh\n(.*?)^```$", (ROOT / path).read_text(encoding="utf-8"), re.M | re.S):
        if "RUCHE_MODE=jit\n" in block:
            return block
    return None


def check_sources(repo_url="repo", ref="ref"):
    problems = []
    found = {p.relative_to(ROOT).as_posix() for p in (ROOT / "docs").rglob("*.md")}
    for path in sorted(found - set(PAGES) - NOT_PAGES):
        problems.append(f"{path}: add it to PAGES (and site/SUMMARY.md) or to NOT_PAGES")
    summary = (SITE / "SUMMARY.md").read_text(encoding="utf-8")
    for source, page in PAGES.items():
        if f"]({page})" not in summary:
            problems.append(f"site/SUMMARY.md does not list {page}")
        try:
            rewrite(source, (ROOT / source).read_text(encoding="utf-8"), repo_url, ref)
        except (Broken, OSError) as e:
            problems.append(str(e))
    quick, install = example("README.md"), example("docs/installation.md")
    if quick is None or quick != install:
        problems.append("the jit example of README.md and of docs/installation.md differ")
    return problems


def settings():
    values = {}
    for name in ("SITE_REPO_URL", "SITE_REF", "SITE_URL"):
        values[name] = os.environ.get(name, "").strip()
        if not values[name]:
            raise Broken(f"{name} is required (see site/README.md)")
    for name in ("SITE_REPO_URL", "SITE_URL"):
        parts = urllib.parse.urlsplit(values[name])
        if parts.scheme not in ("http", "https") or not parts.netloc or re.search(r'[\s"<>\\]', values[name]):
            raise Broken(f"{name} must be a web address")
    if not re.fullmatch(r"[A-Za-z0-9._/-]+", values["SITE_REF"]):
        raise Broken("SITE_REF must be a branch or a tag name")
    values["SITE_REPO_URL"] = values["SITE_REPO_URL"].rstrip("/")
    values["SITE_URL"] = values["SITE_URL"].rstrip("/") + "/"
    return values


def build(out):
    env = settings()
    repo_url, ref, url = env["SITE_REPO_URL"], env["SITE_REF"], env["SITE_URL"]
    base = urllib.parse.urlsplit(url).path
    problems = check_sources(repo_url, ref)
    if problems:
        raise Broken("\n".join(problems))
    if out.exists() and any(out.iterdir()) and not (out / MARKER).exists():
        raise Broken(f"{out} is not empty and was not made by this script")
    if out.exists():
        shutil.rmtree(out)
    (out / "assets").mkdir(parents=True)
    (out / MARKER).touch()

    for name in ("index.html", "404.html", "style.css"):
        text = (SITE / name).read_text(encoding="utf-8")
        for key, value in (("@SITE_URL@", url), ("@REPO_URL@", repo_url), ("@BASE_PATH@", base)):
            text = text.replace(key, value)
        (out / name).write_text(text, encoding="utf-8")
    for image in sorted((SITE / "assets").glob("*.png")):
        shutil.copy(image, out / "assets" / image.name)
    for name in ("logo-512.png", "social-preview.png"):
        shutil.copy(ROOT / "docs" / "assets" / name, out / "assets" / name)

    with tempfile.TemporaryDirectory(prefix="ruche-site-", dir=out.parent) as tmp:
        book = pathlib.Path(tmp)
        (book / "src").mkdir()
        shutil.copy(SITE / "SUMMARY.md", book / "src" / "SUMMARY.md")
        shutil.copy(SITE / "ruche.css", book / "ruche.css")
        (book / "theme").mkdir()
        shutil.copy(ROOT / "docs" / "assets" / "logo-512.png", book / "theme" / "favicon.png")
        config = (SITE / "book.toml").read_text(encoding="utf-8")
        config += f'git-repository-url = "{repo_url}"\nsite-url = "{base}docs/"\n'
        (book / "book.toml").write_text(config, encoding="utf-8")
        for source, page in PAGES.items():
            text = (ROOT / source).read_text(encoding="utf-8")
            (book / "src" / page).write_text(rewrite(source, text, repo_url, ref), encoding="utf-8")
        program = os.environ.get("MDBOOK") or "mdbook"
        try:
            run = subprocess.run(
                [program, "build", str(book), "--dest-dir", str((out / "docs").resolve())],
                capture_output=True, text=True,
            )
        except OSError as e:
            raise Broken(f"mdBook does not run ({e}): set MDBOOK (site/README.md)") from None
        said = run.stdout + run.stderr
        if run.returncode or re.search(r"^\s*(WARN|ERROR)\b", said, re.M):
            raise Broken("mdBook:\n" + said)
    print(f"site built in {out}")


class Page(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids, self.links, self.resources, self.base = set(), [], [], None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if a.get("id"):
            self.ids.add(a["id"])
        if tag == "base" and a.get("href"):
            self.base = a["href"]
        elif tag == "a":
            if a.get("name"):
                self.ids.add(a["name"])
            if a.get("href") is not None:
                self.links.append(a["href"])
        elif tag == "link":
            if a.get("href") and a.get("rel") != "canonical":
                self.resources.append(a["href"])
        elif tag == "form" and a.get("action"):
            self.resources.append(a["action"])
        else:
            for name in ("src", "data", "poster"):
                if a.get(name):
                    self.resources.append(a[name])
            if a.get("srcset"):
                self.resources += [part.split()[0] for part in a["srcset"].split(",") if part.split()]


def check(out):
    out = out.resolve()
    pages, problems = {}, []
    for path in out.rglob("*.html"):
        page = Page()
        page.feed(path.read_text(encoding="utf-8"))
        pages[path] = page
    if not pages:
        return [f"{out}: no page"]
    # The addresses are under the base path of the site: the 404 pages say which it is.
    root_base = pages.get(out / "404.html", Page()).base or "/"

    def local(path, page, reference):
        parts = urllib.parse.urlsplit(reference)
        name = urllib.parse.unquote(parts.path)
        directory = path.parent
        if page.base and page.base.startswith("/"):
            directory = out / page.base[len(root_base):] if page.base.startswith(root_base) else out
        if name.startswith("/"):
            if not name.startswith(root_base):
                return None, parts.fragment
            target = out / name[len(root_base):]
        elif name:
            target = directory / name
        else:
            return path, parts.fragment
        target = pathlib.Path(os.path.normpath(target))
        if target != out and out not in target.parents:
            return None, parts.fragment
        return (target / "index.html" if target.is_dir() else target), parts.fragment

    for path, page in sorted(pages.items()):
        where = path.relative_to(out).as_posix()
        for reference in page.resources:
            parts = urllib.parse.urlsplit(reference)
            if parts.scheme == "data":
                continue
            if parts.scheme or parts.netloc:
                problems.append(f"{where}: loaded from elsewhere: {reference}")
                continue
            target, _ = local(path, page, reference)
            if target is None or not target.is_file():
                problems.append(f"{where}: missing file: {reference}")
        for reference in page.links:
            parts = urllib.parse.urlsplit(reference)
            if parts.scheme or parts.netloc:
                continue
            target, fragment = local(path, page, reference)
            if target is None or not target.is_file():
                problems.append(f"{where}: broken link: {reference}")
            elif fragment and target in pages and urllib.parse.unquote(fragment) not in pages[target].ids:
                problems.append(f"{where}: no such anchor: {reference}")
    for path in out.rglob("*.css"):
        if re.search(r"""(url\(\s*|@import\s+)['"]?(https?:)?//""", path.read_text(encoding="utf-8")):
            problems.append(f"{path.relative_to(out).as_posix()}: loads from elsewhere")
    return problems


def self_test():
    repo = "https://example.org/o/r"
    page = rewrite(
        "docs/docker.md",
        "[a](state-formats.md#x) [`b`](../CHANGELOG.md) [c](../Cargo.toml) [d](https://example.org)\n"
        "`docs/operations.md` `operations.md#y` `docker.md` `measurements.md`\n"
        "```sh\n`docs/operations.md` [e](nothing.md)\n```\n```mermaid\nflowchart LR\n```\nend\n",
        repo, "main",
    )
    for expected in (
        "[a](state-formats.md#x)",
        "[`b`](changelog.md)",
        f"[c]({repo}/blob/main/Cargo.toml)",
        "[`docs/operations.md`](operations.md)",
        "[`operations.md#y`](operations.md#y)",
        " `docker.md` `measurements.md`",
        "```sh\n`docs/operations.md` [e](nothing.md)\n```\n",
        f"*Diagram: [drawn on GitHub]({repo}/blob/main/docs/docker.md).*\nend\n",
    ):
        assert expected in page, (expected, page)
    assert "flowchart" not in page
    for broken in ("[a](nothing.md)\n", "```\nopen\n"):
        try:
            rewrite("docs/docker.md", broken, repo, "main")
        except Broken:
            continue
        raise AssertionError(f"accepted: {broken!r}")

    with tempfile.TemporaryDirectory(prefix="ruche-site-test-") as tmp:
        out = pathlib.Path(tmp)
        (out / "docs").mkdir()
        (out / "a.css").write_text("x{}")
        (out / "404.html").write_text('<base href="/p/"><a href="./">h</a><a href="docs/">d</a>')
        (out / "docs" / "index.html").write_text('<h1 id="t">T</h1><a href="../index.html#s">s</a>')
        good = '<link rel="stylesheet" href="a.css"><h2 id="s">S</h2><a href="docs/index.html#t">t</a><a href="https://example.org">e</a>'
        (out / "index.html").write_text(good)
        assert check(out) == [], check(out)
        for bad in (
            '<a href="none.html">x</a>', '<a href="docs/index.html#none">x</a>', '<a href="../out.html">x</a>',
            '<a href="/elsewhere/">x</a>', '<script src="https://example.org/x.js"></script>',
            '<img src="//example.org/x.png">', '<img src="none.png">',
        ):
            (out / "index.html").write_text(good + bad)
            assert check(out), f"accepted: {bad}"
        (out / "index.html").write_text(good)
        (out / "a.css").write_text("x{background:url(https://example.org/x.png)}")
        assert check(out), "accepted: a remote url in a style sheet"
    print("site script self-test: ok")


def main(argv):
    try:
        if argv == ["--self-test"]:
            self_test()
            return 0
        if argv == ["check-sources"]:
            problems = check_sources()
        elif len(argv) == 2 and argv[0] == "build":
            build(pathlib.Path(argv[1]).resolve())
            return 0
        elif len(argv) == 2 and argv[0] == "check":
            problems = check(pathlib.Path(argv[1]))
        else:
            print(__doc__, file=sys.stderr)
            return 2
    except Broken as e:
        print(f"site: {e}", file=sys.stderr)
        return 1
    for problem in problems:
        print(f"site: {problem}", file=sys.stderr)
    if not problems:
        print(f"site {argv[0]}: ok")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

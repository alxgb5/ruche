#!/usr/bin/env python3
"""Builds and checks the public site (site/README.md). It writes files, it publishes nothing.

Usage: scripts/site.py build <outdir>   landing page at the root, documentation under docs/,
                                        the French site under fr/
       scripts/site.py check <outdir>   broken links and anchors, anything loaded from elsewhere,
                                        the French pages against the English ones
       scripts/site.py check-sources    every document is placed, the examples agree, the translations
                                        follow their source
       scripts/site.py stamp <page>     the first line of a French page (its source's fingerprint)
       scripts/site.py --self-test

`build` reads SITE_REPO_URL, SITE_REF, SITE_URL (required) and MDBOOK (optional).
"""
import hashlib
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
FR = SITE / "fr"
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
# Pages that have no French version, and why. The French site shows a short page that points to the
# English one. A page that is neither translated (site/fr/docs/) nor listed here fails the check, and
# so does one that is both: translating a page means removing it from this list.
UNTRANSLATED = {
    "docker.md": "not translated yet",
    "operations.md": "not translated yet",
    "state-formats.md": "not translated yet",
    "configuration.md": "generated from .env.example, whose comments are English",
    "security-review.md": "not translated yet",
    "architecture.md": "not translated yet",
    "acceptance.md": "not translated yet",
    "releasing.md": "not translated yet",
    "security-policy.md": "not translated yet",
    "changelog.md": "the history of the project, kept in English",
    "contributing.md": "not translated yet",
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


def page_href(path, anchor, lang, done):
    """Where a link to the page of `path` goes, from a page of the `lang` site."""
    page = PAGES[path]
    if lang == "fr" and page not in done:
        # Not translated: the English page, whose anchors are the ones the text names.
        return "../../docs/" + page[: -len(".md")] + ".html" + anchor
    return page + anchor


def rewrite_prose(source, text, repo_url, ref, lang, done):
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
            return keep(f"{image}[{label}]({page_href(path, anchor, lang, done)})")
        kind = "tree" if (ROOT / path).is_dir() else "blob"
        return keep(f"{image}[{label}]({repo_url}/{kind}/{ref}/{path}{anchor})")

    def document(match):
        target, anchor = match.group(1), match.group(2) or ""
        # `docs/x.md` is written from the root, `x.md` next to the file.
        path = target if target in PAGES else resolve(source, target)
        if path not in PAGES or path == source:
            return match.group(0)
        return f"[{match.group(0)}]({page_href(path, anchor, lang, done)})"

    text = LINK.sub(link, text)
    text = DOCUMENT.sub(document, text)
    return re.sub(r"\0(\d+)\0", lambda m: links[int(m.group(1))], text)


DIAGRAM = {
    "en": "*Diagram: [drawn on GitHub]({url}).*\n",
    "fr": "*Schéma : [dessiné sur GitHub]({url}).*\n",
}


def rewrite(source, text, repo_url, ref, lang="en", done=frozenset()):
    """The text of one document as a page: links between files fixed, code left as it is.

    `source` is the English document; for the French site `text` is its translation, whose links
    are the same ones, and `done` the pages that have a French version."""
    out, prose, fence, mermaid = [], [], None, False

    def flush():
        if prose:
            out.append(rewrite_prose(source, "".join(prose), repo_url, ref, lang, done))
            prose.clear()

    for line in text.splitlines(keepends=True):
        found = FENCE.match(line)
        if fence is None and found:
            flush()
            fence, mermaid = found.group(1), found.group(2) == "mermaid"
            if mermaid:
                out.append(DIAGRAM[lang].format(url=f"{repo_url}/blob/{ref}/{source}"))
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


MARK = re.compile(r"<!-- translated from (\S+), sha256 ([0-9a-f]{64}) -->")
ATTRIBUTES = re.compile(r"^#{1,6}\s.*\{\s*#[A-Za-z0-9_-]+(\s+[.#][A-Za-z0-9_-]+)*\s*\}\s*$")


def fingerprint(path):
    """What a translation says it was made from: the sha256 of the English document."""
    return hashlib.sha256((ROOT / path).read_bytes()).hexdigest()


def stamp(page):
    """The first line of the French version of `page`."""
    source = next((src for src, name in PAGES.items() if name == page), None)
    if source is None:
        raise Broken(f"{page}: no such page of the site")
    return f"<!-- translated from {source}, sha256 {fingerprint(source)} -->"


def translated():
    """The pages that have a French version (site/fr/docs/)."""
    return {p.name for p in (FR / "docs").glob("*.md")} if (FR / "docs").is_dir() else set()


def summary_pages(text):
    """The (title, page) lines of a SUMMARY.md, in order."""
    return re.findall(r"^[ \t]*[-*][ \t]+\[([^\]]+)\]\(([^()\s]+)\)", text, re.M)


def outline(text):
    """What a translation must keep: the level of every heading, and every code block as it is."""
    heads, blocks, fence, current = [], [], None, []
    for line in text.splitlines():
        found = FENCE.match(line)
        if fence is None:
            if found:
                fence, current = found.group(1), [line]
                continue
            heading = re.match(r"(#{1,6})\s", line)
            if heading:
                heads.append(len(heading.group(1)))
        else:
            current.append(line)
            if line.strip().startswith(fence) and not line.strip().strip(fence[0]):
                blocks.append("\n".join(current))
                fence = None
    return heads, blocks


def check_translation(name, english, french, expected):
    """What is wrong with the French text of a page, against its English source."""
    where = f"site/fr/docs/{name}"
    first, _, body = french.partition("\n")
    found = MARK.fullmatch(first.strip())
    if not found or found.group(1) != expected[0]:
        return [f"{where}: the first line must be `{stamp(name)}`"]
    if found.group(2) != expected[1]:
        return [
            f"{where}: the English page changed since it was translated: update the translation, "
            f"then its first line (scripts/site.py stamp {name})"
        ]
    problems = []
    en_heads, en_blocks = outline(english)
    fr_heads, fr_blocks = outline(body)
    if en_heads != fr_heads:
        problems.append(f"{where}: the headings are not those of the English page (levels {fr_heads}, expected {en_heads})")
    if en_blocks != fr_blocks:
        problems.append(f"{where}: the code blocks differ from the English page: they are copied as they are")
    fence = None
    for line in body.splitlines():
        found = FENCE.match(line)
        if fence is None and found:
            fence = found.group(1)
        elif fence is not None:
            if line.strip().startswith(fence) and not line.strip().strip(fence[0]):
                fence = None
        elif re.match(r"#{1,6}\s", line) and not ATTRIBUTES.match(line):
            problems.append(f"{where}: a heading without its anchor, written `{{ #the-english-anchor }}`: {line.strip()}")
    return problems


def check_translations():
    problems = []
    done, known = translated(), set(PAGES.values())
    for name in sorted(done - known):
        problems.append(f"site/fr/docs/{name}: not a page of the site")
    for name in sorted(set(UNTRANSLATED) - known):
        problems.append(f"UNTRANSLATED lists {name}, which is not a page of the site")
    for name in sorted(known - done - set(UNTRANSLATED)):
        problems.append(f"{name}: no French page: add site/fr/docs/{name} or list it in UNTRANSLATED")
    for name in sorted(done & set(UNTRANSLATED)):
        problems.append(f"{name}: translated, so remove it from UNTRANSLATED")
    english = summary_pages((SITE / "SUMMARY.md").read_text(encoding="utf-8"))
    try:
        french = summary_pages((FR / "SUMMARY.md").read_text(encoding="utf-8"))
    except OSError as e:
        return problems + [f"site/fr/SUMMARY.md: {e.strerror}"]
    if [page for _, page in english] != [page for _, page in french]:
        problems.append("site/fr/SUMMARY.md does not list the pages of site/SUMMARY.md, in the same order")
    for source, name in PAGES.items():
        if name in done and name in known:
            problems += check_translation(
                name,
                (ROOT / source).read_text(encoding="utf-8"),
                (FR / "docs" / name).read_text(encoding="utf-8"),
                (source, fingerprint(source)),
            )
    return problems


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
            if page in translated():
                rewrite(source, (FR / "docs" / page).read_text(encoding="utf-8"), repo_url, ref, "fr", translated())
        except (Broken, OSError) as e:
            problems.append(str(e))
    problems += check_translations()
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


SWITCH = {
    "en": '<p class="lang-switch"><span lang="en">English</span> · <a lang="fr" hreflang="fr" href="../fr/docs/{page}.html">Français</a></p>\n\n',
    "fr": '<p class="lang-switch"><a lang="en" hreflang="en" href="../../docs/{page}.html">English</a> · <span lang="fr">Français</span></p>\n\n',
}
STUB = {
    "fr": "# {title}\n\n> Cette page n'est pas encore traduite : elle n'existe qu'en anglais.\n>\n> [Lire la page en anglais](../../docs/{page}.html)\n",
}


def stage_book(lang, book, repo_url, ref, base):
    """The sources of the documentation of one language, ready for mdBook, in the directory `book`."""
    done = translated()
    home = SITE if lang == "en" else FR
    (book / "src").mkdir()
    shutil.copy(home / "SUMMARY.md", book / "src" / "SUMMARY.md")
    shutil.copy(SITE / "ruche.css", book / "ruche.css")
    (book / "theme").mkdir()
    shutil.copy(ROOT / "docs" / "assets" / "logo-512.png", book / "theme" / "favicon.png")
    site_url = base + ("docs/" if lang == "en" else "fr/docs/")
    config = (home / "book.toml").read_text(encoding="utf-8")
    config += f'git-repository-url = "{repo_url}"\nsite-url = "{site_url}"\n'
    (book / "book.toml").write_text(config, encoding="utf-8")
    titles = {page: title for title, page in summary_pages((home / "SUMMARY.md").read_text(encoding="utf-8"))}
    for source, page in PAGES.items():
        name = page[: -len(".md")]
        if lang == "en":
            text = rewrite(source, (ROOT / source).read_text(encoding="utf-8"), repo_url, ref)
        elif page in done:
            text = rewrite(source, (FR / "docs" / page).read_text(encoding="utf-8"), repo_url, ref, lang, done)
        else:
            text = STUB[lang].format(title=titles[page], page=name)
        (book / "src" / page).write_text(SWITCH[lang].format(page=name) + text, encoding="utf-8")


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
    (out / "fr").mkdir()
    (out / MARKER).touch()

    for source, target in (
        (SITE / "index.html", "index.html"), (SITE / "404.html", "404.html"),
        (SITE / "style.css", "style.css"), (FR / "index.html", "fr/index.html"),
    ):
        text = source.read_text(encoding="utf-8")
        for key, value in (("@SITE_URL@", url), ("@REPO_URL@", repo_url), ("@BASE_PATH@", base)):
            text = text.replace(key, value)
        (out / target).write_text(text, encoding="utf-8")
    for image in sorted((SITE / "assets").glob("*.png")):
        shutil.copy(image, out / "assets" / image.name)
    for name in ("logo-512.png", "social-preview.png"):
        shutil.copy(ROOT / "docs" / "assets" / name, out / "assets" / name)

    program = os.environ.get("MDBOOK") or "mdbook"
    for lang, target in (("en", out / "docs"), ("fr", out / "fr" / "docs")):
        with tempfile.TemporaryDirectory(prefix="ruche-site-", dir=out.parent) as tmp:
            book = pathlib.Path(tmp)
            stage_book(lang, book, repo_url, ref, base)
            try:
                run = subprocess.run(
                    [program, "build", str(book), "--dest-dir", str(target.resolve())],
                    capture_output=True, text=True,
                )
            except OSError as e:
                raise Broken(f"mdBook does not run ({e}): set MDBOOK (site/README.md)") from None
            said = run.stdout + run.stderr
            if run.returncode or re.search(r"^\s*(WARN|ERROR)\b", said, re.M):
                raise Broken(f"mdBook ({lang}):\n" + said)
    print(f"site built in {out}")


# What a French page must have in common with its English page: the same blocks, in the same order.
BLOCKS = {
    "h1", "h2", "h3", "h4", "h5", "h6", "p", "ul", "ol", "li", "dl", "dt", "dd", "table", "tr", "th", "td",
    "pre", "blockquote", "figure", "picture", "img", "section", "article", "hr",
}


class Track:
    """What one part of a page holds that a translation must keep."""

    def __init__(self):
        self.shape, self.heads, self.pres, self.codes, self.links, self.files = [], [], [], [], [], []


class Page(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids, self.links, self.resources, self.base = set(), [], [], None
        # The part that is compared with the other language: all of a landing page, the text of a book page.
        self.tracks = {"body": Track(), "main": Track()}
        self.inside = {"body": False, "main": False}
        self.buffer = None  # [kind, text] while inside <pre> or an inline <code>

    def active(self):
        return [self.tracks[name] for name, on in self.inside.items() if on]

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag in self.inside:
            self.inside[tag] = True
        for track in self.active():
            if tag in BLOCKS:
                track.shape.append(tag)
            if tag in ("h1", "h2", "h3", "h4", "h5", "h6") and a.get("id"):
                track.heads.append(a["id"])
            if tag == "a" and a.get("href") is not None and "hreflang" not in a:
                track.links.append(a["href"])
            if tag == "img" and a.get("src"):
                track.files.append(a["src"])
            if tag == "source" and a.get("srcset"):
                track.files += [part.split()[0] for part in a["srcset"].split(",") if part.split()]
        if tag == "pre":
            self.buffer = ["pre", ""]
        elif tag == "code" and self.buffer is None:
            self.buffer = ["code", ""]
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

    def handle_data(self, data):
        if self.buffer is not None:
            self.buffer[1] += data

    def handle_endtag(self, tag):
        if tag in self.inside:
            self.inside[tag] = False
        if self.buffer is not None and self.buffer[0] == tag:
            for track in self.active():
                (track.pres if tag == "pre" else track.codes).append(self.buffer[1].strip())
            self.buffer = None


def reference(out, root_base, path, page, ref):
    """Where a reference of the page at `path` points: (file under `out` or None, fragment)."""
    parts = urllib.parse.urlsplit(ref)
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


def difference(label, english, french):
    if english == french:
        return []
    for i, (a, b) in enumerate(zip(english, french)):
        if a != b:
            return [f"{label} differ at no. {i + 1}: French {b!r}, English {a!r}"]
    return [f"{label} differ: {len(french)} in French, {len(english)} in English"]


def parity(out, root_base, pairs, pages):
    """The French pages against the English ones: same blocks, anchors, code, links and images."""
    problems = []

    def key(path, ref):
        """A reference without the language: `fr/docs/a.html#b` and `docs/a.html#b` are the same."""
        parts = urllib.parse.urlsplit(ref)
        if parts.scheme or parts.netloc:
            return ref
        target, fragment = reference(out, root_base, path, pages[path], ref)
        if target is None:
            return ref
        name = target.relative_to(out).as_posix()
        name = name[len("fr/"):] if name.startswith("fr/") else name
        return name + ("#" + urllib.parse.unquote(fragment) if fragment else "")

    for english, french, scope in pairs:
        a, b = pages[english].tracks[scope], pages[french].tracks[scope]
        found = []
        found += difference("blocks", a.shape, b.shape)
        found += difference("anchors", a.heads, b.heads)
        found += difference("code blocks", a.pres, b.pres)
        found += difference("inline code", sorted(a.codes), sorted(b.codes))
        found += difference("links", sorted(key(english, r) for r in a.links), sorted(key(french, r) for r in b.links))
        found += difference("images", sorted(key(english, r) for r in a.files), sorted(key(french, r) for r in b.files))
        where = french.relative_to(out).as_posix()
        problems += [f"{where}: against the English page, {f}" for f in found]
    return problems


def check(out, translated_pages=None, french=True):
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

    def local(path, page, ref):
        return reference(out, root_base, path, page, ref)

    for path, page in sorted(pages.items()):
        where = path.relative_to(out).as_posix()
        for ref in page.resources:
            parts = urllib.parse.urlsplit(ref)
            if parts.scheme == "data":
                continue
            if parts.scheme or parts.netloc:
                problems.append(f"{where}: loaded from elsewhere: {ref}")
                continue
            target, _ = local(path, page, ref)
            if target is None or not target.is_file():
                problems.append(f"{where}: missing file: {ref}")
        for ref in page.links:
            parts = urllib.parse.urlsplit(ref)
            if parts.scheme or parts.netloc:
                continue
            target, fragment = local(path, page, ref)
            if target is None or not target.is_file():
                problems.append(f"{where}: broken link: {ref}")
            elif fragment and target in pages and urllib.parse.unquote(fragment) not in pages[target].ids:
                problems.append(f"{where}: no such anchor: {ref}")
    for path in out.rglob("*.css"):
        if re.search(r"""(url\(\s*|@import\s+)['"]?(https?:)?//""", path.read_text(encoding="utf-8")):
            problems.append(f"{path.relative_to(out).as_posix()}: loads from elsewhere")
    if french:
        if translated_pages is None:
            translated_pages = translated()
        first = summary_pages((SITE / "SUMMARY.md").read_text(encoding="utf-8"))[0][1]
        problems += check_french(out, root_base, pages, translated_pages, first)
    return problems


def check_french(out, root_base, pages, translated_pages, first):
    """The French site has the pages of the English one, and the translated ones keep their shape."""
    problems, pairs = [], []
    if (out / "fr" / "index.html") not in pages:
        problems.append("fr/index.html: no French landing page")
    else:
        pairs.append((out / "index.html", out / "fr" / "index.html", "body"))
    names = {p.stem for p in (out / "docs").glob("*.html") if p.stem not in ("404", "print", "toc")}
    for name in sorted(names):
        english, french = out / "docs" / f"{name}.html", out / "fr" / "docs" / f"{name}.html"
        if french not in pages:
            problems.append(f"fr/docs/{name}.html: no French page")
        # index.html of a book is a copy of its first page.
        elif (first if name == "index" else f"{name}.md") in translated_pages:
            pairs.append((english, french, "main"))
    return problems + parity(out, root_base, [p for p in pairs if p[0] in pages and p[1] in pages], pages)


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
        assert check(out, french=False) == [], check(out, french=False)
        for bad in (
            '<a href="none.html">x</a>', '<a href="docs/index.html#none">x</a>', '<a href="../out.html">x</a>',
            '<a href="/elsewhere/">x</a>', '<script src="https://example.org/x.js"></script>',
            '<img src="//example.org/x.png">', '<img src="none.png">',
        ):
            (out / "index.html").write_text(good + bad)
            assert check(out, french=False), f"accepted: {bad}"
        (out / "index.html").write_text(good)
        (out / "a.css").write_text("x{background:url(https://example.org/x.png)}")
        assert check(out, french=False), "accepted: a remote url in a style sheet"
    self_test_french()
    print("site script self-test: ok")


def self_test_french():
    # Links of a French page: a translated page next to it, an English one otherwise.
    page = rewrite(
        "docs/installation.md", "[a](docker.md#x) [b](state-formats.md#y) `docs/docker.md`\n```mermaid\nx\n```\n",
        "https://example.org/o/r", "main", "fr", {"docker.md"},
    )
    for expected in (
        "[a](docker.md#x)", "[b](../../docs/state-formats.html#y)", "[`docs/docker.md`](docker.md)",
        "*Schéma : [dessiné sur GitHub](https://example.org/o/r/blob/main/docs/installation.md).*",
    ):
        assert expected in page, (expected, page)

    # The text of a translation, against its source.
    english = "# T\n\nText.\n\n```sh\nls\n```\n\n## U\n"
    mark = "<!-- translated from docs/installation.md, sha256 " + "a" * 64 + " -->\n"
    expected = ("docs/installation.md", "a" * 64)
    good = mark + "# Titre { #t }\n\nTexte.\n\n```sh\nls\n```\n\n## Un { #u }\n"
    assert check_translation("installation.md", english, good, expected) == []
    for bad in (
        good.replace("a" * 64, "b" * 64),                      # the source changed
        "# Titre { #t }\n" + good.partition("\n")[2],          # no first line
        good.replace("## Un { #u }", "## Un"),                  # an anchor that follows the title
        good.replace("## Un", "### Un"),                       # another level
        good.replace("ls\n", "ls -l\n"),                       # another code block
        good.replace("```sh\nls\n```\n", ""),                 # a code block missing
    ):
        assert check_translation("installation.md", english, bad, expected), f"accepted: {bad!r}"

    # The built pages, English and French.
    def tree(out, english, french, landing_fr="<body><h1>Titre</h1></body>"):
        for name, text in (("docs/a.html", english), ("fr/docs/a.html", french)):
            (out / name).parent.mkdir(parents=True, exist_ok=True)
            (out / name).write_text(text)
        (out / "index.html").write_text("<body><h1>T</h1></body>")
        (out / "fr" / "index.html").write_text(landing_fr)
        (out / "docs" / "index.html").write_text("<main><p>x</p></main>")
        (out / "fr" / "docs" / "index.html").write_text("<main><p>y</p></main>")
        pages = {}
        for path in out.rglob("*.html"):
            page = Page()
            page.feed(path.read_text())
            pages[path] = page
        return pages

    page_en = (
        '<nav><a href="elsewhere.html">side</a></nav><main><h1 id="t">Title</h1><p>A <code>X=1</code> <a href="a.html#t">t</a>'
        ' <a href="https://example.org">e</a></p><pre><code>ls\n</code></pre><a lang="fr" hreflang="fr" href="../fr/docs/a.html">Français</a></main>'
    )
    page_fr = page_en.replace("Title", "Titre").replace("A ", "Un ").replace("../fr/docs/a.html", "../../docs/a.html").replace("hreflang=\"fr\"", "hreflang=\"en\"")
    with tempfile.TemporaryDirectory(prefix="ruche-site-test-") as tmp:
        out = pathlib.Path(tmp).resolve()
        pages = tree(out, page_en, page_fr)
        done, first = {"a.md"}, "a.md"
        assert check_french(out, "/", pages, done, first) == [], check_french(out, "/", pages, done, first)
        for bad in (
            page_fr.replace("<p>", "<p>x</p><p>"),                      # another block
            page_fr.replace('id="t"', 'id="titre"'),                    # another anchor
            page_fr.replace("ls\n", "ls -l\n"),                        # another code block
            page_fr.replace("X=1", "X=2"),                              # another inline code
            page_fr.replace("https://example.org", "https://example.net"),   # another link
            page_fr.replace('href="a.html#t"', 'href="b.html#t"'),      # another page
        ):
            pages = tree(out, page_en, bad)
            assert check_french(out, "/", pages, done, first), f"accepted: {bad}"
        # A page with no French version, a missing landing page.
        pages = tree(out, page_en, page_fr)
        (out / "fr" / "docs" / "a.html").unlink()
        del pages[out / "fr" / "docs" / "a.html"]
        assert check_french(out, "/", pages, done, first), "accepted: a missing French page"
        pages = tree(out, page_en, page_fr)
        (out / "fr" / "index.html").unlink()
        del pages[out / "fr" / "index.html"]
        assert check_french(out, "/", pages, done, first), "accepted: no French landing page"
        # The stamp of a page is its source's fingerprint.
        assert stamp("installation.md") == f"<!-- translated from docs/installation.md, sha256 {fingerprint('docs/installation.md')} -->"


def main(argv):
    try:
        if argv == ["--self-test"]:
            self_test()
            return 0
        if len(argv) == 2 and argv[0] == "stamp":
            print(stamp(argv[1]))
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

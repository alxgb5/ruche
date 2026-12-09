# The public site

A landing page (`index.html`, written by hand) and the documentation, built from `docs/` and a few
files of the root with [mdBook](https://github.com/rust-lang/mdBook). `docs/` stays the only source:
`scripts/site.py` copies it, turns references between files into links and checks the result.

`site.yml` builds and checks the site on every pull request and deploys nothing. Publishing is
`.github/workflows/pages.yml`, see *Publishing*.

## Build

You need `python3` and mdBook, in the version `.github/workflows/site.yml` pins.

| Variable | Holds | Example |
|---|---|---|
| `SITE_REPO_URL` | web address of the repository, for links to files that are not pages | `https://github.com/<owner>/<repository>` |
| `SITE_REF` | branch or tag those links point to | `main` |
| `SITE_URL` | address the site will be served at | `https://<owner>.github.io/<repository>/` |
| `MDBOOK` | optional: the mdBook program, else `mdbook` of the `PATH` | `/path/to/mdbook` |

```sh
SITE_REPO_URL=... SITE_REF=main SITE_URL=... scripts/site.py build target/site
scripts/site.py check target/site     # broken links, anchors, anything loaded from elsewhere
```

## Translations

The site is in English at the root and in French under `fr/`. English is the source of truth.

```
site/index.html, site/404.html        English landing page and 404 page
site/fr/index.html                    French landing page (written by hand, same sections)
site/fr/SUMMARY.md, site/fr/book.toml French table of contents, with the same pages in the same order
site/fr/docs/<page>.md                a translated page of the documentation
```

- **A translated page** starts with a line `<!-- translated from docs/<page>.md, sha256 ... -->` (the
  hash of the English text), and each heading keeps the anchor of the English one
  (`## Installation { #installation }`), so links from outside keep working in both languages. Code
  blocks and inline code are copied unchanged; interface labels that the program shows in English
  stay in English.
- **A page not translated yet** is listed in `UNTRANSLATED` in `scripts/site.py`. The build writes a
  short notice for it, in French, that links to the English page. The check refuses a page that is both
  translated and listed, or neither.
- **To translate a page**: write `site/fr/docs/<page>.md`, run `scripts/site.py stamp <page>.md`
  for its first line, remove the page from `UNTRANSLATED`.
- **When an English page changes**, `scripts/site.py check-sources` fails for its translation until it
  is updated and stamped again. This is on purpose: a French page must not say what the English one no
  longer says.
- `scripts/site.py check` also compares each French page with its English one (headings, code blocks,
  anchors, links) and the French landing page with the English one.

Not covered: the texts of mdBook itself (search box, buttons) stay in English, and the search of
the French book uses the English word stemming.

## Publishing

`pages.yml` builds the same site on every push to `main` (or by hand) and deploys it with GitHub
Pages. Only its `deploy` job holds the token that can publish. Once, in the repository settings
(maintainer), *Pages*, *Source*: **GitHub Actions** (the source "Deploy from a branch" would publish
the raw files of `docs/` instead). The address is `https://<owner>.github.io/<repository>/`, the one
the build is given as `SITE_URL`. To take the site down, set the source back or unpublish it in the
same page.

## Rules

No tracker, no cookie, no font or script from elsewhere. Every claim of the landing page must be
shown by the documentation or the tests, with the known limits next to it. The screenshots hold
made-up repositories only.

`docs/configuration.md` is generated from `.env.example` by `scripts/config-reference.py`.
Diagrams (`mermaid`) are not drawn on the site: the page links to GitHub, which draws them.

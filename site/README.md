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

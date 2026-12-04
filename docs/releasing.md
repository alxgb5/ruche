# Releases

Only the maintainer releases. Versions follow [Semantic Versioning](https://semver.org/)
(`CHANGELOG.md` says what the public interface is).

## What a release is

| Artefact | Content |
|---|---|
| `ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz` | the static binary, licence, README, changelog, `.env.example` |
| `SHA256SUMS` | the hash of the archive |
| `ghcr.io/<owner>/<repository>:X.Y.Z` | the container image |
| `ghcr.io/<owner>/<repository>:X.Y.Z-ci` | the same with build tools and browser libraries |
| `X.Y` and `X.Y-ci` | move to the newest published patch of a minor; there is no `latest` |

The archive and both images carry a **provenance attestation**: a signed statement that they came out
of this repository's release workflow. It is not a signature of the maintainer.

## Once, before the first tag

Repository settings, by the maintainer:

1. *Environments*: create `release` with the maintainer as **required reviewer**. The workflow refuses
   to release without it.
2. *Releases*: turn on **immutable releases** (a published release and its tag cannot be changed).
3. *Rules*: check that the tag rule on `v*` only lets the maintainer create tags.

After the first push of the images, make the package public (package settings) so that it can be
pulled without signing in.

## Each release

1. In a pull request: set the version in `Cargo.toml` (`cargo build` updates `Cargo.lock`), and rename
   *Unreleased* in `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD` with a new empty *Unreleased* above. A
   release candidate `X.Y.Z-rc.N` keeps the section *Unreleased*. Merge it.
2. Tag the merge commit and push the tag: `git tag -a vX.Y.Z -m "Ruche X.Y.Z" <commit>` then
   `git push origin vX.Y.Z`.
3. In *Actions*, approve the `release` environment when the workflow asks. It pushes the images
   `X.Y.Z` and `X.Y.Z-ci` and creates a **draft** release. Approving is already publishing the images:
   with a public package they can be pulled from then on, before the release itself is published.
4. Read the draft and its files, then publish it. Publishing moves `X.Y` and `X.Y-ci` (not for a
   release candidate).
5. In a pull request: set the version of `Cargo.toml` to the next one with `-dev`, so that `main`
   is never mistaken for a released version: `0.1.1-dev` after `0.1.0`, and still `0.1.0-dev` after a
   candidate `0.1.0-rc.N`. A `-dev` version is only a mark and is never tagged (Semantic Versioning
   sorts it before the candidates).

If the workflow fails after the tag, fix the cause in a new pull request and release the next patch or
candidate number: a pushed tag is not moved.

## Checking what you downloaded

```sh
sha256sum -c SHA256SUMS
gh attestation verify ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz --repo <owner>/<repository>
gh attestation verify oci://ghcr.io/<owner>/<repository>:X.Y.Z --repo <owner>/<repository>
```

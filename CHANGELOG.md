# Changelog

All notable changes to this project are written here, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow
[Semantic Versioning](https://semver.org/). What counts as the public interface: the `RUCHE_*`
variables, the files of the data directory, `/api/v1/status` and the subcommands. Below 1.0, a minor
release may break it (see *Migration*); a patch release does not.

## [Unreleased]

No stable version has been released yet. This is what the first one, 0.1.0, will contain.

### Added

- Installation guide, configuration reference (generated from `.env.example`) and the sources of a
  public site with its build. The site is not published.
- Just-in-time runners (`jit`): one disposable runner per job, and supervision of a runner configured
  by hand (`persistent`).
- A `bubblewrap` sandbox for each runner and its jobs, with an optional private network (`pasta`).
- Limits (niceness, I/O priority, CPU cores, job time), a memory guard, restart with backoff, clean
  shutdown, one instance per data directory, reload on `SIGHUP`.
- A web interface with a sidebar, usable on a phone: an overview (running jobs, connected
  repositories, summary of the runners), the jobs with the output of a runner beside them (find,
  follow, full screen), the other repositories with search, settings, first setup. Dark by default,
  with other themes.
- Optional list of recent jobs (`RUCHE_UI_RECENT_JOBS`), kept in memory only.
- GitHub connection through an App created from the interface, or a fine-grained token.
- "Prepare CI": which jobs of a repository could move to your runners, and an optional draft pull
  request that changes `runs-on` only.
- Updates of the official runner, checked against the SHA-256 of its release notes.
- Optional notice of a newer release of Ruche on the dashboard and in `/api/v1/status`
  (`RUCHE_RELEASES_API_URL`); nothing is installed.
- Dockerfile and Compose file, with an optional image variant for jobs that build or run a browser.
- Release artifacts: a static x86-64 binary with `SHA256SUMS`, container images `X.Y.Z` and
  `X.Y.Z-ci`, and a provenance attestation for each.

### Changed

- `settings.json` now carries a format number.
- The Compose file gives Ruche 60 s to stop (`stop_grace_period`).

### Fixed

- Behind `pasta`, jobs ran as user 0 of their namespace, so that `tar` failed on archives made by
  another user ("Cannot change ownership", for example in `actions/setup-node`). They now run as the
  user Ruche runs as.
- Stopping the container no longer cuts Ruche off after Docker's default 10 s, before the 30 s it
  gives its runners (`RUCHE_SHUTDOWN_GRACE_SECS`).

### Security

- Behind `pasta`, jobs also held every capability of that namespace and could change the sandbox's
  own mounts. Jobs now hold no capability.
- The addresses of the releases (of the runner and of Ruche) must be `https`; `http` is only
  accepted for a loopback address. A redirect to another protocol is not followed.
- Secrets are only kept encrypted in the data directory and are removed from every log and message.

### Migration

- Only for builds made from `main` before this change: a `settings.json` saved from now on cannot be
  read by those older builds. Delete the file, or restore your copy, to go back to one.

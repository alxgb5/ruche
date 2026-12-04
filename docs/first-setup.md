# First setup and the settings screen

Ruche is configured with environment variables. Everything that decides what Ruche runs, mounts or
limits (paths, runner, sandbox, network, limits) comes from the environment only. Credentials and
identity can also be entered in the web UI; Ruche keeps them only in an encrypted store in its data
directory, never shows them again, and an environment variable always takes priority and is shown as
such in the settings screen.

## Starting without a password

Leave `RUCHE_UI_PASSWORD` and `RUCHE_UI_PASSWORD_FILE` unset and set
`RUCHE_PASSWORD_HASH_ITERATIONS` (see `.env.example`). At each start without a password Ruche prints a
line like

```
ruche: FIRST SETUP. Open the web UI and enter this setup code: K7QM-2XPD
```

on its console (in a container: `docker logs`). It is **not** written to the log file. Open the UI:
every page leads to the setup page, which asks for the code and the new password twice. The code is
single use and changes at each start. The password is stored as a salted slow hash, never in clear.

Who can read the console or the container log can finish the setup before you: on a shared host set
the password with `RUCHE_UI_PASSWORD_FILE` instead, or keep the UI on a loopback address.

## After the password: the list of first steps

In just-in-time mode the overview page opens with a **Getting started** list: your password (done), the
runner program (done), **create your GitHub App**, **sign in with GitHub**, **let Ruche reach your
repositories** (install the App on the repositories to manage), **connect a repository**, and a last
step that turns done when a runner is online. One step is marked as the next one and says what to do;
the boxes below it and the **Repositories** page are where you do it (`github-connection.md` has the details). The list moves on by
itself and disappears when a runner is waiting for jobs. With a token instead of an App there is no
App to create or sign in to. It is not shown in `persistent` mode.

## What the settings screen can change

| Setting | When it is editable |
|---|---|
| Administrator password | when it was not given by `RUCHE_UI_PASSWORD(_FILE)`; asks for the current one, ends the other sessions |
| GitHub token | `RUCHE_GITHUB_AUTH=token` and `RUCHE_GITHUB_TOKEN(_FILE)` unset |
| GitHub App id, slug and client secret | `RUCHE_GITHUB_AUTH=app`, no App set up yet and none given by variables (the other way is the *Create my GitHub App* button, see `github-connection.md`) |
| The runner settings (below) | every one that no environment variable sets |

### The runner settings

Under the credentials the page lists the settings that bound the load and the behaviour of Ruche, by
box: **Runners** (labels, idle runners, jobs at the same time, poll interval, runner group),
**Limits** (longest job, CPU cores, niceness, disk priority, the two memory thresholds, longest
pause), **Stopping and restarting**, **Runner updates** (on or off, interval) and **Web page and log**
(refresh, sign-in lifetime, repository list lifetime, log level). A value set by an environment
variable (or by the env file) is shown **read only, with its variable name**: the environment always
wins, change it there. The others are saved in `settings.json` in the data directory (no secret, mode
600) when you press *Save the settings*, **after the whole configuration was checked with them**: a
value Ruche would refuse is not saved and the message names the variable. An empty field forgets the
saved value.

Most apply to the runners started from then on (a running job is never interrupted); the ones marked
*next start* (the updater, the page and the log) are saved now and applied when Ruche restarts, and the
page shows what is saved next to what is in force. The memory thresholds also need `RUCHE_PROC_DIR` and
`RUCHE_WATCHDOG_INTERVAL_SECS` in the environment, and the updater switch needs the updater's variables.

Nothing else is editable there, on purpose: whatever decides what Ruche **runs, mounts or opens**, or
**where a token is sent** (the mode, the paths, the program, the whole sandbox, the listen address, the
public address, the GitHub addresses, the key of the store, ...) stays in the environment. A form that
could change those would turn a stolen session into code execution on your host.

## The key of the store

The store is sealed with a key. Give one in `RUCHE_TOKEN_STORE_KEY_FILE` (`ruche generate-key`, mode
0600, ideally outside the data directory), or Ruche creates `vault.key` next to the data at the first
start. A key next to the data protects against a copy of the store file alone, not against someone who
can read the data directory.

## Plain HTTP

What you type in the settings (passwords, tokens) travels to Ruche. On a non-loopback address use
HTTPS through a reverse proxy and set `RUCHE_UI_COOKIE_SECURE=true`; Ruche shows a warning on the setup
and settings pages when it is reached over plain HTTP on a non-loopback address.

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

## What the settings screen can change

| Setting | When it is editable |
|---|---|
| Administrator password | when it was not given by `RUCHE_UI_PASSWORD(_FILE)`; asks for the current one, ends the other sessions |
| GitHub token | `RUCHE_GITHUB_AUTH=token` and `RUCHE_GITHUB_TOKEN(_FILE)` unset |
| GitHub App id, slug and client secret | `RUCHE_GITHUB_AUTH=app`, no App set up yet and none given by variables (the other way is the *Create my GitHub App* button, see `github-connection.md`) |

Nothing else is editable there, on purpose: a form that could change a path, a bind or a limit would
turn a stolen session into code execution on your host.

## The key of the store

The store is sealed with a key. Give one in `RUCHE_TOKEN_STORE_KEY_FILE` (`ruche generate-key`, mode
0600, ideally outside the data directory), or Ruche creates `vault.key` next to the data at the first
start. A key next to the data protects against a copy of the store file alone, not against someone who
can read the data directory.

## Plain HTTP

What you type in the settings (passwords, tokens) travels to Ruche. On a non-loopback address use
HTTPS through a reverse proxy and set `RUCHE_UI_COOKIE_SECURE=true`; Ruche shows a warning on the setup
and settings pages when it is reached over plain HTTP on a non-loopback address.

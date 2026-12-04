# Replay against the real GitHub (checklist)

Purpose: show the GitHub App flow (create the App from the UI, sign in, install, connect, run a
workflow, disconnect) against the real GitHub, which the tests only do against a mock. Done once,
by people, with the maintainer's agreement, on his account, with the App installed on the sandbox
repository only.

## Rules of the replay

- The App is created on the maintainer's main account with Ruche's own button, **installed only on
  the sandbox repository** (*Only select repositories*), never on another repository.
- Runners use a label of their own (`ruche-e2e`) and a name prefix of their own. Nothing is
  connected on any other repository; the runner in service is not touched.
- No release, tag or publication.
- Secrets: nobody pastes a token or a secret in a chat. The setup code is typed by the operator.

## Who does what

| Who | What |
|---|---|
| Maintainer | signs in to GitHub in the browser tab that is driven (takeover), confirms the App page, authorizes, chooses the repository at installation; deletes the App at the end |
| Operator (a host with `bwrap`, a browser that reaches the UI) | runs Ruche, reads the setup code, drives the UI, checks the logs |
| Developer | pushes the commit that starts the workflow, checks GitHub through the sandbox repository token, reads the evidence |
| Coordinator | relays each request to the maintainer and the answers back |

## Setup (operator)

1. Build the binary from `main` at the merge commit to be tested; note its SHA-256.
2. Official runner in a directory; `ruche generate-key > store.key`, `chmod 600 store.key`.
3. An env file (`chmod 600`), no token variable:

```sh
RUCHE_MODE=jit
RUCHE_DATA_DIR=<empty directory>
RUCHE_LOG_LEVEL=info
RUCHE_LOG_FILE=<file outside the data directory>
RUCHE_SHUTDOWN_GRACE_SECS=30
RUCHE_RESTART_BACKOFF_MIN_SECS=2
RUCHE_RESTART_BACKOFF_MAX_SECS=60
RUCHE_RUNNER_DIR=<official runner>
RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener
RUCHE_RUNNER_ARGS=run
RUCHE_RUNNER_CHECK_ARGS=--version
RUCHE_RUNNER_NAME_PREFIX=ruche-replay-
RUCHE_RUNNER_LABELS=self-hosted,Linux,X64,ruche-e2e
RUCHE_SANDBOX=bwrap        # + the usual bwrap variables of the operator's host
RUCHE_GITHUB_AUTH=app
RUCHE_PUBLIC_URL=http://127.0.0.1:<port>
RUCHE_GITHUB_WEB_URL=https://github.com
RUCHE_GITHUB_API_URL=https://api.github.com
RUCHE_GITHUB_API_VERSION=2022-11-28
RUCHE_GITHUB_HTTP_TIMEOUT_SECS=20
RUCHE_GITHUB_REPO_LIST_TTL_SECS=60
RUCHE_GITHUB_RUNNER_GROUP_ID=1
RUCHE_POLL_INTERVAL_SECS=10
RUCHE_IDLE_RUNNERS=1
RUCHE_MAX_CONCURRENT_JOBS=1
RUCHE_BIND_ADDR=127.0.0.1:<port>
RUCHE_TOKEN_STORE_KEY_FILE=<store.key>
RUCHE_PASSWORD_HASH_ITERATIONS=600000
RUCHE_UI_SESSION_TTL_SECS=3600
RUCHE_UI_LOGIN_MAX_FAILURES=5
RUCHE_UI_LOGIN_LOCK_SECS=60
RUCHE_UI_SSE_KEEPALIVE_SECS=15
RUCHE_UI_SSE_MAX_STREAMS=4
RUCHE_LOG_BUFFER_LINES=200
```

4. `ruche check-config` is valid, then `ruche run`; the console prints the setup code.
5. Open `http://127.0.0.1:<port>` in the driven browser tab, finish the first setup with the code.

## Steps

| # | Step | Expected | Checked by |
|---|---|---|---|
| 1 | Dashboard, section GitHub: *Create my GitHub App*, a unique name, organization empty | GitHub's own page opens (the maintainer must be signed in to GitHub in this tab) | operator |
| 2 | On GitHub's page the maintainer checks: name, **repository permissions Metadata read, Actions read, Administration read and write, Contents read, nothing else**, no webhook, not public; creates the App | GitHub redirects the tab to `/github/app/callback`; Ruche says the App exists; the dashboard shows its slug and *Connect GitHub* | maintainer + operator |
| 3 | In GitHub, the App's settings page: callback address is `<RUCHE_PUBLIC_URL>/github/callback`; webhook inactive; "Expire user authorization tokens" on | as stated; if "Expire" is off, note it and tell the author (the renewal path would not be exercised) | operator |
| 4 | *Connect GitHub*, the maintainer authorizes on GitHub | back on Ruche: "GitHub connected", the dashboard says "Connected to GitHub as <account>" | maintainer + operator |
| 5 | *Choose the repositories the App can reach*: install on the maintainer's account, **Only select repositories, the sandbox repository only** | back on the dashboard, *Refresh*: the list holds the sandbox repository and nothing else | maintainer + operator |
| 6 | *Connect* on the sandbox repository | an idle runner on the dashboard in under a minute; online on GitHub with the label `ruche-e2e` | operator; author checks through the API |
| 7 | The author pushes to the workflow branch of the sandbox repository | a run starts on that runner and succeeds; the runner is replaced | author |
| 8 | *Disconnect* the repository | nothing left on GitHub (runners list empty), nothing left in the slot directories | author; operator |
| 9 | Stop Ruche (SIGTERM), start it again | still connected without any click: the dashboard says "Connected to GitHub as ...", the repository list loads | operator |
| 10 | Optional, 4 hours or more: leave Ruche running | the log holds `GitHub token renewed` and the dashboard stays connected (user tokens live 8 h and are renewed at half) | operator |
| 11 | Settings, *Disconnect GitHub* | the log says `GitHub token revoked`; the dashboard shows *Connect GitHub* again; the store holds no tokens | operator |
| 12 | Settings, *Forget this App*, then the maintainer deletes the App on GitHub (its settings, Advanced) and removes the authorization (his settings, Applications) | the App no longer exists; the sandbox repository has no installation | maintainer |

## What to check in the files (operator and author)

- The log, the console output, the data directory and the store file contain **no** string starting
  with `ghu_`, `ghr_` or `ghs_`, no client secret, no PEM header. (`grep -r` over those; the store
  file is binary and must not contain the account name either.)
- `vault.bin` mode 600, the key file mode 600, the data directory not bound into any job.
- The sandbox repository's runners list is empty at the end; no runner exists on any other repository.

## If something fails

Stop at the failing step, keep the log (with the sandbox's values hidden), do not retry the creation of
the App more than once (names are unique): report the step, what the page said, and the log lines.
Cleanup in every case: *Disconnect* on Ruche, delete the App on GitHub, check that the sandbox
repository has no runner of this replay.

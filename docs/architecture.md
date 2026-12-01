# How Ruche works

Four diagrams, each checked against the code (module names are the files under `src/`). GitHub renders
them; the sandbox and the flows are specified in `SPEC.md` §4, §4.5 and §5.

## Overview

```mermaid
flowchart LR
  admin(["Administrator's browser"])
  gh[("GitHub: API and web")]
  subgraph ruche["one ruche process, a few MB of memory"]
    web["web: pages, live stream, auth, CSRF"]
    adminpw["admin: password, first setup"]
    ghauth["ghauth: App, sign-in, tokens"]
    github["github: API client"]
    runners["runners: pool, persistent, limits, guard"]
    updater["updater: runner updates"]
    sandbox["sandbox and selftest"]
    vault[("vault: encrypted store")]
    store[("store: state.json")]
    config["config and reload"]
  end
  listener["official runner and its jobs"]
  admin -->|HTTP| web
  web --> adminpw
  web --> ghauth
  web --> runners
  ghauth --> vault
  adminpw --> vault
  ghauth --> github
  runners --> github
  runners --> store
  runners --> sandbox
  updater --> runners
  config --> web
  config --> runners
  github -->|HTTPS| gh
  ghauth -->|HTTPS| gh
  updater -->|HTTPS| gh
  sandbox -->|"bwrap, pasta"| listener
  listener -->|HTTPS| gh
```

Everything is one binary and one process. The official runner is never reimplemented: Ruche starts it
in a sandbox and gives it a registration.

## Connecting GitHub from the UI

```mermaid
sequenceDiagram
  actor A as Administrator (browser)
  participant R as Ruche
  participant G as GitHub
  Note over A,G: 1. Create the App (once)
  A->>R: Create my GitHub App (CSRF checked)
  R-->>A: page with the manifest and a random state
  A->>G: posts the manifest (permissions: metadata, actions, administration)
  G-->>A: redirect with a one-time code and the state
  A->>R: GET /github/app/callback
  R->>G: exchange the code (no credential)
  G-->>R: client id, slug, client secret (the private key and webhook secret are never read)
  R->>R: seal the identity in the encrypted store
  Note over A,G: 2. Connect
  A->>R: Connect GitHub
  R-->>A: redirect to GitHub with a new state and a PKCE challenge
  A->>G: authorize the App
  G-->>A: redirect with a code and the state
  A->>R: GET /github/callback
  R->>G: exchange the code with the PKCE verifier
  G-->>R: user access token and refresh token (8 h, single use refresh)
  R->>R: write both sealed, then use them
  Note over R,G: 3. Keep it fresh
  loop at half of the token's life
    R->>G: renew with the refresh token
    G-->>R: new pair
    R->>R: write sealed before using, a stale renewal writes nothing
  end
```

The two callbacks are trusted only through their single-use `state`, not through the session cookie
(GitHub's redirect is a cross-site navigation).

## Life of a disposable runner (`jit` mode)

```mermaid
stateDiagram-v2
  [*] --> Wanted: repository connected, idle runner wanted or job queued
  Wanted --> Starting: generate-jitconfig, fresh empty slot directories, start in the sandbox
  Wanted --> Backoff: GitHub or start failed
  Backoff --> Wanted: delay doubles up to the maximum
  Starting --> Idle: runner prints "Listening for Jobs"
  Starting --> Backoff: ended before it was ready
  Idle --> Busy: "Running job"
  Busy --> Ended: job done, the runner exits (single use)
  Idle --> Stopping: restart, disconnect, update, shutdown
  Busy --> Stopping: forced restart, time limit, shutdown
  Stopping --> Ended
  Ended --> Cleaned: runner deleted on GitHub, slot directories wiped
  Cleaned --> Wanted: a replacement if still wanted
  Cleaned --> [*]: repository disconnected
```

A runner that cannot be deleted on GitHub is kept in a pending list in `state.json` and retried; at
start Ruche removes what a previous run left. While a job runs, the memory guard may pause the job's
processes (never the runner's own listener) and resumes them with hysteresis.

## Sandbox model

```mermaid
flowchart TB
  subgraph host["host: normal user, no root"]
    ruche["Ruche process<br/>token, password, store key, state, data directory"]
    subgraph netns["network namespace made by pasta, or the host network"]
      subgraph bwrap["bwrap: new PID, IPC and UTS namespaces, fresh /proc and /dev, empty environment"]
        ro["read-only: system, toolchains, the runner's own files"]
        rw["writable: this slot's home, tmp, _work and _diag only"]
        listener["official runner listener"]
        jobs["job processes"]
        listener --> jobs
      end
    end
  end
  ruche -.->|"starts and signals, never mounts"| bwrap
  jobs -->|Internet| out(("Internet"))
```

Not mounted in the sandbox, ever: the data directory, the env file, the log file, the secret files and
the store key (the configuration refuses a bind that would expose them).

With `pasta` the job has its own loopback and no way to the host's local services; with `host` it shares
the host network (stated as a limit). A start-up self-test refuses to start if the sandbox cannot run the
runner, or if the network isolation does not hold.

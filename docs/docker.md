# Docker, Compose and Coolify

> **Not tested by its author.** The development host has no Docker. `Dockerfile` and
> `docker-compose.yml` are written from the documented behaviour of Docker and of `bubblewrap`; the
> first person to run them should expect to adjust something and is asked to report it. Everything
> else in Ruche is covered by the checks in `scripts/check.sh`.

## What the files do

- `Dockerfile`: builds Ruche from source, downloads the **official runner** and checks its SHA-256
  against the value you give, and assembles a small Debian image with `bubblewrap`, `passt` (`pasta`),
  `git` and the libraries the runner needs. It runs as an unprivileged user. Add to the image what
  your jobs need (a toolchain, Node, ...): jobs only see what is in the image.
- `docker-compose.yml`: one service, an `env_file` named `ruche.env`, a volume for the data
  directory, the UI published on the loopback address of the host, a health check on `/health`.

The runner version and its hash have **no default**: take both from the release notes of
<https://github.com/actions/runner/releases> for your platform (the compose file refuses to build
without them).

## Settings for a container

Put these in `ruche.env` (see `.env.example` for all of them), besides the usual ones:

```sh
RUCHE_DATA_DIR=/data
RUCHE_RUNNER_DIR=/opt/ruche/runner     # its parent must stay writable by the ruche user (updates)
RUCHE_BIND_ADDR=0.0.0.0:8080          # the container's own interface; see "the UI" below
RUCHE_UI_ALLOW_NON_LOOPBACK=true
RUCHE_UI_COOKIE_SECURE=true           # when a TLS proxy is in front (Coolify's)
RUCHE_PUBLIC_URL=https://ruche.example.org     # only with RUCHE_GITHUB_AUTH=app
```

and for `docker compose`: `RUNNER_VERSION`, `RUNNER_SHA256`, `RUCHE_HOST_PORT` and
`RUCHE_CONTAINER_PORT` (the port in `RUCHE_BIND_ADDR`).

## `bubblewrap` inside a container: read this

`bwrap` isolates jobs with user namespaces. Docker's default seccomp and AppArmor profiles refuse
that, so the compose file sets `seccomp=unconfined` and `apparmor=unconfined` for this container. What
it means:

- The container is **less isolated from the host** than a default container: do not run other
  workloads in it, and run it on a host you dedicate to CI.
- The jobs are still isolated from Ruche and from each other by `bwrap` inside the container.
- Recent Ubuntu hosts set `kernel.apparmor_restrict_unprivileged_userns=1`, which refuses user
  namespaces to unconfined programs too: you may have to lift it on the host (not tried here).
- `pasta` needs `/dev/net/tun` in the container (the compose file passes it). Without it use
  `RUCHE_SANDBOX_NET=host`, with the limits that has.
- If your host forbids unprivileged user namespaces altogether (some hardened kernels), `bwrap` will
  fail at start and Ruche will refuse to start with the reason (its start-up self-test). There is no
  safe fallback: `RUCHE_SANDBOX=none` exists for tests only and lets jobs read Ruche's secrets.
- A custom seccomp profile that only allows the calls `bwrap` needs is better than `unconfined`; none
  is provided here because it could not be tested.

## The UI

Never publish the UI plainly on a network. Either keep the loopback publication of the compose file
and reach it through an SSH tunnel, or put a reverse proxy with TLS in front (Coolify does) and:
set `RUCHE_UI_COOKIE_SECURE=true`, forward the `Host` header unchanged, set `RUCHE_UI_TRUSTED_PROXY` to
the proxy's address, and **turn off response buffering for `/events`** (the live stream). The GitHub
connection from the UI needs `RUCHE_PUBLIC_URL` to be the address your browser uses.

## Coolify

1. New resource, Docker Compose, from this repository (or your fork).
2. Add the variables above as Coolify environment variables, and the content of your `ruche.env` as
   the file the compose file expects (or turn the `env_file` line into `environment:` entries).
3. Give the service a domain: Coolify's proxy terminates TLS.
4. Deploy, open the domain, enter the setup code printed in the **container** log (standard error of
   the running container, not the build log), set your password
   (`docs/first-setup.md`), connect GitHub.

The data volume holds the state and the encrypted store: back it up. Keep the key of the store
(`RUCHE_TOKEN_STORE_KEY_FILE`) in a separate secret mount if you can.

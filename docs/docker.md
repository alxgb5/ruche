# Docker, Compose and Coolify

> **Little tested.** The development host has no Docker. The CI builds both images and starts them
> (the program runs, `bwrap` and `pasta` are there, a command sandboxed behind `pasta` is not root
> and unpacks an archive) when what makes a release changes; it does not run a workflow job in them. `Dockerfile`, `docker-compose.yml` and
> `docker-compose.local.yml` are written from the documented behaviour of Docker, of Coolify and of
> `bubblewrap`. The maintainer has deployed them on Coolify, which led to several fixes, and reports
> that a workflow then succeeded there. Not reported: the `-ci` image, the volumes after a redeploy,
> the live page behind the proxy, memory use. Expect to adjust something, and please report it. What *is* checked on every change (`scripts/check-compose.sh`):
> every variable the compose file sets is documented, and the values it writes are a valid
> configuration for the real binary. Everything else in Ruche is covered by `scripts/check.sh`.

## What the files do

- `Dockerfile`: builds Ruche from source and assembles a small Debian image with `bubblewrap`,
  `passt` (`pasta`), `git` and the libraries the runner needs. It runs as an unprivileged user. The
  image holds **no runner**: Ruche installs the official one at its first start and keeps it current
  (see "The runner" below). Add to the image what your jobs need (a toolchain, Node, ...): jobs only
  see what is in the image.
- `docker-compose.yml`: one service. **Every value a container needs is written in it, in plain
  sight**: the paths inside the container, the address the web page listens on, the sandbox, the
  limits, the GitHub App mode, the runner updater. Ruche itself has no built-in default; the compose
  file is where the defaults of the container live, so there is nothing to type into a file or into
  Coolify (the 82 variables of `.env.example` are the reference, not a form to fill in).
- `docker-compose.local.yml`: for a plain `docker compose` without a proxy, publishes the page on the
  loopback address of the host (plain HTTP).

What stays as a variable of the platform, each with a default you can leave alone:

| Variable | Default | When to set it |
|---|---|---|
| `RUCHE_PUBLIC_URL` | Coolify's generated address of the service (`SERVICE_URL_RUCHE_8080`), else `http://127.0.0.1:8080` | Only if the address your browser uses is not the one Coolify generated (a domain you set later is followed). With plain `docker compose` behind your own proxy, set it to the proxy's address. |
| `IMAGE_CI_TOOLS` | `false` | `true` when your jobs compile native code or run a headless browser (see "Build tools and a headless browser"). A build setting, not a Ruche variable. |
| `RUCHE_SANDBOX_NET` | `pasta` | `host` if names do not resolve inside the jobs (see "Network of the jobs"). |
| `RUCHE_IDLE_RUNNERS` | `1` | Runners kept waiting for each connected repository (see "Load and memory"). `0`: a runner starts only when a job is queued. |
| `RUCHE_MAX_CONCURRENT_JOBS` | `unlimited` | A number to cap the jobs running together. |
| `RUCHE_RAM_LOW_MB`, `RUCHE_RAM_HIGH_MB` | `1024`, `1536` | The memory guard, in MB of free memory of the host. |
| `RUCHE_PAUSE_MAX_SECS` | `600` | Longest pause of the memory guard. |
| `RUCHE_UI_TRUSTED_PROXY` | empty | The address of the reverse proxy in front, when you want the login throttle to see real clients (see "The web page"). |

What the sandbox runs, what it mounts, what the page listens on and where tokens go are **not**
variables of the platform and are not meant to be editable from the web page: they are what keeps a
stolen session from running code outside the sandbox. To change one, edit the compose
file.

The runner labels are a variable of the platform too: `RUCHE_RUNNER_LABELS` (default
`self-hosted,Linux,X64`), a comma-separated list you can extend with a label of your own. They apply to
every connected repository; redeploy to change them.

The rest of the load settings is changed **on the settings page** (`docs/first-setup.md`): the poll
interval, the limits (longest job, CPU cores, niceness, disk priority), the delays, the runner
updates, the log level. Values you set there live in the `ruche-data` volume; a variable given by the
compose file or the platform wins over them and shows as read only on the page.

## Load and memory

**The compose file sets no limit on the number of jobs** (`RUCHE_MAX_CONCURRENT_JOBS=unlimited`): each
queued job of a connected repository gets a runner, and each repository keeps
`RUCHE_IDLE_RUNNERS` (1) runner waiting. With a number instead, the repositories share that many
slots: queued jobs are served first, and a queued job takes the slot of an idle runner of another
repository (never of a runner with a job).

The protection left is the **memory guard**: while the free memory is under `RUCHE_RAM_LOW_MB` no new
runner starts and the running jobs are paused, until it is back above `RUCHE_RAM_HIGH_MB` or
`RUCHE_PAUSE_MAX_SECS` have passed. The dashboard says when it holds back a runner.

**This does not rule out running out of memory:**

- a paused job keeps the memory it holds;
- the memory is read before a runner starts, but its job takes its memory later: many jobs queued at
  once can all start while there is still room;
- when the machine runs out, the Linux kernel kills processes, which may belong to other services.

**It reads the free memory the kernel shows in `/proc`, which inside a container is the host's, not
the limit of the container** (a memory limit set on the container is enforced by Docker, not seen by
the guard): set the thresholds for the host. On a small host, a low threshold close to its whole
memory means no runner ever starts.

**Too many jobs at once slow each other down.** Every job has the whole machine, so with many
running together each gets a fraction of the processors and of the disk: steps that take seconds
alone (unpacking a toolchain, installing dependencies) take minutes, and a job with a time limit, or
tests with a timeout, fail for a reason that has nothing to do with their code. The symptom is the
same job passing with few jobs around and failing when many run. No limit is the default; if you see
this, set `RUCHE_MAX_CONCURRENT_JOBS` to a number near the number of cores of the host (a few less
if it runs other things).

If the host runs other things, or your jobs are heavy, set `RUCHE_MAX_CONCURRENT_JOBS` to a number. The
guard cannot be removed by an empty value (the default applies): `RUCHE_RAM_LOW_MB=1` with
`RUCHE_RAM_HIGH_MB=2` makes it never act.

## The runner

The image has no runner. At the first start the data of the `ruche-runner` volume is empty and Ruche
installs the latest official runner there (the same updater that later keeps it current: it reads the
latest release, takes the SHA-256 published in its notes, checks the archive against it, unpacks it
safely, then asks the new program for its version). If that fails (no route to GitHub, a release
without a hash) Ruche refuses to start and says why. The hash comes from the notes of the same
release, over TLS: it protects against a corrupted download, not against someone who controls the
release itself.

To pin a version instead, give both values at build time (take them from the release notes of
<https://github.com/actions/runner/releases>, for your platform) and the image will carry it into a
fresh volume: `docker build --build-arg RUNNER_VERSION=<x.y.z> --build-arg RUNNER_SHA256=<hash> -t ruche .`
A volume that already exists keeps the runner it has (and the updater, which is on, keeps it current:
set `RUCHE_RUNNER_AUTO_UPDATE: "false"` in the compose file to stop that). The archive name in the
compose file is for `x64`. Only x86-64 is supported: nothing was tried on another architecture.

## Tool cache (optional)

A runner of `jit` mode lives for one job and its directories are wiped with it, so the tool cache of
the official runner (`_work/_tool`, where `actions/setup-node`, `setup-python` and the like put what
they download) starts empty every time: each job downloads and unpacks its Node again. The compose
file mounts a volume, `ruche-toolcache`, at `/toolcache`, but nothing uses it until you set two
variables (the same ones as in `docs/configuration.md`):

```
RUCHE_SANDBOX_RW_BINDS=/toolcache
RUCHE_SANDBOX_EXTRA_ENV=RUNNER_TOOL_CACHE=/toolcache
```

The first gives the jobs the directory, the second tells the runner to use it (it reads
`RUNNER_TOOL_CACHE` from its environment). On Coolify: add both as environment variables of the
service and redeploy. Both empty or absent: nothing is shared. Set only one of them and the cache
does not work (the directory without the variable is never used; the variable without the directory
points at a place the job cannot write).

**What it costs in isolation:** the directory is writable by every job of every connected
repository, so a job can change a tool that another job runs later (a Node binary, say), and the
changed tool stays there until the volume is emptied. Turn it on only when all the repositories you
connect are yours and equally trusted, **never** with a public repository whose pull requests run on
these runners. It is not a cache of dependencies (`npm`, `cargo`): those are the workflows' own
business.

**Limits, not tried:** nothing has run in a deployment with it. When several jobs ask for the same
tool at once while it is not in the cache yet, they may unpack it at the same time into the same
place and one may leave it incomplete: run one job that uses each tool first, and if a tool misbehaves
afterwards, empty the volume (`docker volume rm`, after stopping the service). The cache only grows:
remove old versions the same way.

## Build tools and a headless browser (optional)

A job runs as the image's own user, holds no capability, sees only what is in the image and has
**no root**: `apt-get`, or
`npx playwright install --with-deps`, cannot work inside it. `IMAGE_CI_TOOLS=true` puts into the
image beforehand:

- build tools: `build-essential` (gcc, g++, make), `pkg-config`, `python3`, `unzip`, `xz-utils`;
- the system libraries, fonts and virtual screen (`xvfb`) that Playwright lists for Chromium on
  Debian 13. The browser itself is not in the image: the job downloads it
  (`npx playwright install chromium`, without `--with-deps`), every time, since each job starts from
  an empty home directory.

**Size:** about **630 MB more** on disk (about 170 MB to download at build time), estimated from the
Debian package index, not measured on a built image. Off by default.

**On Coolify:** in the service, add the environment variable `IMAGE_CI_TOOLS` with the value `true`
(it must be available at build time, Coolify's default), then **redeploy** so that the image is built
again. **With Docker Compose:** `IMAGE_CI_TOOLS=true docker compose build`, then `docker compose up -d`.
Any value other than `true` or `false` stops the build.

Not tried: no image has been built with it. A Playwright release older than Debian 13 support may
download a build made for another system. Anything else your jobs need (a toolchain such as Rust or
Java) is either set up by the workflow itself in its own directory, or added to the `Dockerfile`.

## `bubblewrap` inside a container: read this

`bwrap` isolates jobs with user namespaces and gives each one a procfs of its own; `pasta` gives it a
network of its own. A default Docker container refuses that in three ways, and the compose file lifts
each one in `security_opt`:

- `seccomp=unconfined` and `apparmor=unconfined`: Docker's default profiles refuse the namespace
  calls `bwrap` needs.
- **`systempaths=unconfined`**: by default Docker *masks* some paths of `/proc` and `/sys` (with
  `/dev/null`) and mounts others **read-only** (`/proc/sys` among them). The kernel then refuses to
  mount a fresh procfs inside a namespace of the container, and `pasta` cannot write
  `/proc/sys/net/ipv4/ping_group_range`. The signature of this in the container log is:

  ```
  the new runner does not start: the command failed in the sandbox (exit code 1)
  Could not open /proc/sys/net/ipv4/ping_group_range: Read-only file system
  bwrap: open /proc/<n>/ns/...: No such file or directory
  ```

  This was seen on the first real Docker deployment of these files. There is **no narrower Docker
  option**: `systempaths=unconfined` is all or nothing for these paths. To check that it is applied:
  `docker inspect <container> --format '{{.HostConfig.MaskedPaths}} {{.HostConfig.ReadonlyPaths}}'`
  prints `[] []` (`SecurityOpt` does not list `systempaths`, the two empty lists are the check).

- **A `pasta` of 2025 or newer (the image is Debian 13).** `pasta` starts the job in a new PID
  namespace. The releases before 2025 (Debian 12's `0.0~git20230309`) do so **without a fresh
  `/proc`**: `bwrap` is then process 1 of a namespace whose `/proc` it does not have, and stops with
  `bwrap: open /proc/2/ns/ns failed: No such file or directory`, whatever Docker masks or not. Seen on
  a real deployment with the masking lifted: `bwrap` alone worked, `pasta` alone worked, the two
  together failed. The 2025 release mounts the `/proc` of the new namespace. (On a plain host the
  same old `pasta` does not show it, because process 2 exists there and `bwrap` reads the wrong one.)

What it means:

- The container is **less isolated from the host** than a default container: do not run other
  workloads in it, and run it on a host you dedicate to CI. It is **not privileged** and gets **no
  extra capability**; Ruche runs as an unprivileged user and the jobs run in `bwrap`, in user
  namespaces, under it. What `systempaths=unconfined` removes is Docker's hiding of kernel
  information (for example the files that describe the host's scheduler, timers and firmware) and of
  its read-only protection of `/proc/sys` for whoever can write there, which an unprivileged user
  cannot.
- The jobs are still isolated from Ruche and from each other by `bwrap` inside the container.
- Recent Ubuntu hosts set `kernel.apparmor_restrict_unprivileged_userns=1`, which refuses user
  namespaces to unconfined programs too: you may have to lift it on the host (not tried here).
- `pasta` needs `/dev/net/tun` in the container (the compose file passes it). Without it use
  `RUCHE_SANDBOX_NET=host`, with the limits that has (jobs reach the container's loopback, including
  Ruche's own page).
- **A fallback that needs no `systempaths=unconfined`**: the reviewer reproduced the failure by
  imitating Docker's masking of `/proc`, and found that `pasta` with `bwrap` fails (`Couldn't mount
  /proc: Operation not permitted`) while `bwrap` alone with the host network (`RUCHE_SANDBOX_NET=host`)
  starts even with the masking. So on a host where you do not want to unmask `/proc`, remove the
  `systempaths=unconfined` line from the compose file and set `RUCHE_SANDBOX_NET=host`: the jobs lose
  their private network (see above) but the container keeps Docker's masking. Edit the file, not a
  platform variable; `scripts/check-compose.sh` of this repository expects the shipped file, with the
  option.
- If your host forbids unprivileged user namespaces altogether (some hardened kernels), `bwrap` will
  fail at start. There is no safe fallback: `RUCHE_SANDBOX=none` exists for tests only and lets jobs
  read Ruche's secrets; run Ruche outside Docker on such a host.
- A custom seccomp profile that only allows the calls `bwrap` needs is better than `unconfined`; none
  is provided here because it could not be tested.

**When the sandbox does not work, Ruche does not exit.** If the first runner cannot be installed or
the start-up self-test fails and the web page is configured (it is, in the compose file), Ruche starts
with the **runners off** and says why: a **Runners are off** box at the top of the dashboard holds the
reason (when paths of `/proc` are mounted over, as Docker's masking does, a **Note** line says it may be
the cause and gives the way out), the first step of *Getting started* points at it, `/api/v1/status` carries it as
`runtime_problem`, and the health check stays green because the page works (so **a green container
does not mean the runners work**: look at the dashboard, or watch the log for "the runners are off";
the status is behind the sign-in, so it is for a script that has a session). The log has the same
reason. Nothing runs your jobs until you fix the cause and restart Ruche. Without a web page there is
nobody to tell, so Ruche exits with the reason as before. To try the sandbox by hand inside a running
container: `docker exec -it <container> ruche sandbox-exec /usr/bin/id`. **This needs a runner that is
already installed**: while the first install fails it only says `the runner directory is empty` and
tests nothing; try the tools by themselves and together then:

```sh
B='bwrap --unshare-pid --die-with-parent --ro-bind / / --proc /proc --dev /dev /usr/bin/id'
docker exec <container> $B
docker exec <container> pasta --config-net --no-map-gw -- /usr/bin/id
docker exec <container> pasta --config-net --no-map-gw -- $B
```

### Network of the jobs

With `pasta` (the default) each job gets a network of its own: the container's loopback, Ruche's page
included, is out of its reach, and the start-up self-test checks it. `pasta` copies the resolver list
of the container, and inside a Docker user-defined network (Coolify's) that list is Docker's embedded
resolver on a loopback address, which a network of its own cannot reach. The compose file therefore
sets `RUCHE_SANDBOX_DNS_FORWARD`: `pasta` answers at that address (a link-local one nothing else
uses), asks the container's resolver for the job, and each job's resolver file names the address.
`Couldn't get any nameserver address`, `No external routable interface for IPv6` and `Failed to send
... to syslog` are warnings of `pasta`, not failures. The author has not run this under Docker: if the
self-test says it cannot resolve `github.com`, report it.

**A job still reaches the other containers of the same Docker network** and the cloud metadata
address, with `pasta` too: a job runs the code of anybody who can open a pull request on a connected
repository. **Give Ruche a Docker network of its own with nothing else on it** (on Coolify, not the
shared `coolify` network) and connect repositories you trust only.

**Fallback: `RUCHE_SANDBOX_NET=host`** (one of the variables of the platform). The jobs then share the
container's network: no `pasta`, names resolve as in the container, and on top of the above they
reach the container's own loopback, Ruche's page included (it asks for the password, throttles
failures and checks the origin of every change; the first-setup code is never on the network).

## The web page

Never publish it plainly on a network. On Coolify its proxy terminates TLS and reaches the container
on port 8080 (the compose file's `SERVICE_URL_RUCHE_8080` tells Coolify which port). With plain
`docker compose`, either use `docker-compose.local.yml` and an SSH tunnel, or put a reverse proxy
with TLS in front and: keep `RUCHE_UI_COOKIE_SECURE` true (it is), forward the `Host` header
unchanged, set `RUCHE_PUBLIC_URL`, and **turn off response buffering for `/events`** (the live stream).

Set `RUCHE_UI_TRUSTED_PROXY` to the address the proxy connects from (`docker network inspect` on
the network it shares with Ruche shows it) so that a failed login is counted against the real
client. Left empty, every client looks like the proxy: the wrong passwords of anybody count against
everybody and lock the page for all (the lockout is in the compose file). That is safe, not
comfortable, and Ruche says so in its log at start (and in `check-config`) while the page is open to
a network and the variable is empty.

## Coolify

1. New resource, Docker Compose, from this repository (or your fork). Nothing to add in the
   variables: Coolify shows `RUCHE_PUBLIC_URL`, `RUCHE_SANDBOX_NET` and `RUCHE_UI_TRUSTED_PROXY`
   with their defaults; leave them.
2. Give the service a domain (Coolify generates one if you do not); its proxy terminates TLS.
3. Deploy, open the domain, enter the setup code printed in the **container** log (standard error of
   the running container, not the build log), set your password (`docs/first-setup.md`), connect
   GitHub (`docs/github-connection.md`).

What to look at at the first deployment, and to report if it differs:

1. The build finishes (the Rust build needs a few GB of memory and several minutes).
2. The container log shows the runner being installed, then `sandbox self-test passed`. If instead
   the dashboard shows a **Runners are off** box (and the log the same reason), read the reason:
   a namespace or `/proc` error is "`bubblewrap` inside a container". If it says it cannot
   resolve `github.com`: see "Network of the jobs". A warning about `RUCHE_UI_TRUSTED_PROXY` is
   expected until you set it.
3. `RUCHE_PUBLIC_URL` in the container is the domain you see in the browser (the page "GitHub" shows
   the callback address it will give to GitHub).
4. The health check turns healthy in under a minute.
5. After a redeploy the password, the App and the runner are still there (the two volumes).

Before upgrading to a new minor version, stop Ruche and copy the `ruche-data` volume
([state files and upgrades](state-formats.md)).

The `ruche-data` volume holds the state, the encrypted store **and the key of the store** (Ruche
creates the key next to the data at the first start). That protects against a copy of the store file
alone, not against someone who can read the volume: back the volume up as a secret, or keep the key
elsewhere (a secret file mounted read-only, and `RUCHE_TOKEN_STORE_KEY_FILE` pointing at it; add the
variable and the mount to the compose file). The `ruche-runner` volume holds only the public runner.

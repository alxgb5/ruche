# Ruche

Ruche is a small, fast supervisor written in Rust for **self-hosted GitHub Actions runners**.
The runners are the bees, Ruche is the hive: it registers them on your repositories, runs them
in a sandbox, keeps them alive and limits the resources they use. A small web UI lets you set up
new repositories without copying registration tokens by hand.

> Status: early design. Nothing is stable yet.

## Goals

- Run the official GitHub Actions runner binary (Ruche does not replace it).
- Create registration tokens or just-in-time (ephemeral) runner configs through the GitHub API.
- Isolate each job (for example with `bubblewrap` on Linux, no root needed).
- Keep the host healthy: CPU pinning, low priority, memory watchdog that pauses jobs when RAM is low.
- Restart runners automatically.
- Offer a small web UI: list repositories, enable or disable CI, see status and logs.
- Stay light: one static binary, a few MB of RAM.

## Configuration: environment variables only

**Every setting comes from an environment variable. Nothing is hardcoded** (no path, URL, name,
label or limit in the source code). Copy `.env.example` to `.env` for local use, or set the
variables in your service manager. Variables are documented in `.env.example`.

Secrets (GitHub tokens, UI password) are **never** committed, logged or written to disk in clear by
Ruche. Provide them through your secret store or the environment of the process. The one exception
is the GitHub connection made from the web UI (`RUCHE_GITHUB_AUTH=app`, see
`docs/github-connection.md`): what it produces is kept only in an encrypted store in the data
directory.

## Usage (milestone M4a)

```
ruche check-config   # validate the RUCHE_* variables, print them with secrets hidden
ruche run            # start the web UI; in jit mode also the runners of the connected repositories
ruche sandbox-exec   # run a command in the configured sandbox, to check what a job can do
```

The UI listens on `RUCHE_BIND_ADDR` and asks for the password set in `RUCHE_UI_PASSWORD` or
`RUCHE_UI_PASSWORD_FILE`. Run `scripts/check.sh` before opening a pull request. See `SPEC.md` for the
design, `docs/operations.md` to run it (cron lines, reload, limits) and `docs/measurements.md`
for the figures.

## Security notes

A self-hosted runner executes the code of your workflows. Use it for private repositories, or for
public ones only with approval for outside contributors. Prefer a dedicated machine and a dedicated
user. Sandboxing reduces the risk, it does not remove it.

## License

MIT, see `LICENSE`.

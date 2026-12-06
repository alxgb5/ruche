# Connecting GitHub

Ruche needs a credential to list your repositories and to create runners. You choose how with
`RUCHE_GITHUB_AUTH`.

| Value | What you do | When to use it |
|---|---|---|
| `token` | Create a fine-grained token and give it in `RUCHE_GITHUB_TOKEN` (or a file in `RUCHE_GITHUB_TOKEN_FILE`). | Headless set-ups, automation, the quickest start. |
| `app` | Create a GitHub App of your own, from Ruche's web UI, and sign in with GitHub. | Day-to-day use: no token to copy, you pick the repositories at installation, tokens renew themselves. |

There is no GitHub App owned by the project: every Ruche creates its own, so nothing depends on
anyone else's account.

## Token mode

1. On GitHub: Settings, Developer settings, Fine-grained tokens, Generate new token.
2. Resource owner: you (or the organization). Repository access: only the repositories you want to
   manage.
3. Repository permissions: **Administration: Read and write**, **Actions: Read-only** (Metadata:
   Read-only is added for you). Add **Contents: Read-only** for "Prepare CI" on private repositories.
4. Put it in a file readable only by you (`chmod 600`) and set `RUCHE_GITHUB_AUTH=token` and
   `RUCHE_GITHUB_TOKEN_FILE=/path/to/that/file`, plus the other variables of `.env.example`.

## App mode, from zero

1. **Choose the address of the UI** that your browser will use. GitHub sends your browser back to
   Ruche after the App is created and after you sign in, so Ruche must know it:
   - on the same machine: `RUCHE_PUBLIC_URL=http://127.0.0.1:8080` (the loopback IP address is the
     only case where `http` is accepted) with `RUCHE_BIND_ADDR=127.0.0.1:8080`;
   - on a server, behind a reverse proxy with TLS: `RUCHE_PUBLIC_URL=https://ruche.example.org`,
     and keep `RUCHE_BIND_ADDR` on the loopback address the proxy talks to. Forward the `Host`
     header unchanged.
   GitHub itself never connects to Ruche: no port needs to be open to the Internet.
2. Set the variables (see `.env.example`): `RUCHE_GITHUB_AUTH=app`, `RUCHE_PUBLIC_URL`,
   `RUCHE_GITHUB_WEB_URL=https://github.com` (your Enterprise host if you have one),
   `RUCHE_GITHUB_API_URL`, `RUCHE_GITHUB_API_VERSION`, and the UI password. Do **not** set a token.
3. **Choose where the key of the encrypted store lives.** Ruche keeps what the connection produces
   (the App's client secret, your access and refresh tokens) in an encrypted file in its data
   directory. Create a key with `ruche generate-key`, save it in a file readable only by you and give
   its path in `RUCHE_TOKEN_STORE_KEY_FILE`, ideally outside the data directory (another volume, a
   secret mount). If you set nothing, Ruche creates a key next to the data at the first start and says
   so in its log: that protects against a copy of the store file alone, not against someone who can
   read the data directory.
4. Start Ruche and sign in to the UI. In the **GitHub** section press **Create my GitHub App**, give
   the App a name (GitHub App names are unique across GitHub) and, for an organization, its name.
5. GitHub shows a page to confirm: check the name and the permissions (Metadata read, Actions read,
   Administration read and write, Contents read; no webhook) and create it. GitHub sends you back to
   Ruche. The optional box of the form also asks for the rights to write that "Prepare CI" can use
   (see below); leave it unchecked if you do not want them.
6. Press **Connect GitHub**, authorize on GitHub. You are back on the dashboard, connected.
7. Press **Choose the repositories the App can reach** and install the App on the repositories you
   want (choose "Only select repositories"). The repository list in Ruche shows exactly those.

Once connected, the dashboard keeps one line about GitHub; *Disconnect GitHub* and *Forget this App*
are in the settings screen (*Manage*).

The App is yours: GitHub's settings page for it lets you rename, transfer or delete it. *Disconnect*
(and *Forget this App*) drop the tokens in Ruche and ask GitHub to revoke the access token (the App
authenticates itself with its client secret). That request is best effort: if GitHub cannot be reached
the log says so and the token simply expires; you can also revoke the authorization in your GitHub
settings, Applications.

### An App you created by hand

Create a GitHub App (Settings, Developer settings, GitHub Apps, New): homepage `RUCHE_PUBLIC_URL`,
callback address `{RUCHE_PUBLIC_URL}/github/callback`, "Expire user authorization tokens" on, webhook
inactive, repository permissions Metadata read, Actions read, Administration read and write, Contents
read. Then set
`RUCHE_GITHUB_APP_CLIENT_ID`, `RUCHE_GITHUB_APP_SLUG` and `RUCHE_GITHUB_APP_CLIENT_SECRET` (or `_FILE`)
together; the UI then skips the creation step.

## Prepare CI

On a connected repository, **Prepare CI** reads `.github/workflows` on the default branch and shows
which jobs could run on Ruche. It only runs when you press it. The only thing it ever changes is the
`runs-on` of a job, set to the labels of `RUCHE_RUNNER_LABELS`; a `runs-on` that is an expression, a
runner group or a reusable workflow, and a job that needs Windows, macOS, ARM or Docker, are left to
you. Steps likely to fail here (`sudo`, `apt`, Docker) are pointed out. Check the result before
merging: a job can still miss a tool of the runner image (`docs/docker.md`).

| Rights of the App on the repository | What you get |
|---|---|
| Metadata, Actions, Administration only | Public repositories can be read; private ones cannot. |
| + Contents: Read-only (default for a new App) | The analysis, the new content of each file to copy, and a link to edit it on GitHub. |
| Contents, Pull requests and Workflows: Read and write (optional) | The same, and a button that opens a **draft** pull request from a new `ruche/prepare-ci-...` branch. |

Ruche never writes to the default branch and never merges. This is a promise of Ruche's code, not a
limit of the permission: Contents and Workflows write let whoever holds Ruche's access change your
code and your workflows. Protect your default branch, and grant them only if you want the button.

**Public repositories.** GitHub advises against self-hosted runners on a public repository: a pull
request from anyone can run code on your server. Ruche warns, and asks you to confirm before it opens
a pull request.

### Adding the permissions to an App that already exists

No second App is needed.

1. On GitHub, open the settings of the account or organization that owns the App: Developer settings,
   GitHub Apps, **Edit**, **Permissions & events**.
2. Under Repository permissions set **Contents** to Read-only. For the optional button set
   **Contents**, **Pull requests** and **Workflows** to Read and write. Save changes.
3. Each account where the App is installed must **approve** the new permissions (GitHub asks it by
   e-mail and in the installation's settings). Until then the old ones stay, and Ruche keeps working.
4. Open "Prepare CI" again. If GitHub still refuses, press *Disconnect GitHub* in the settings, then *Connect GitHub* on the dashboard.

In token mode Ruche only shows the changes, without a link to edit.

## What is kept, and where

| What | Where | Protection |
|---|---|---|
| App client id, slug, client secret; access and refresh tokens | `vault.bin` in the data directory | ChaCha20-Poly1305, key in its own file, mode 0600 |
| The key | `RUCHE_TOKEN_STORE_KEY_FILE`, or `vault.key` in the data directory | mode 0600 |
| The App's private key and webhook secret (given by GitHub when it creates the App) | nowhere | discarded at once, never read, logged or stored |

Jobs cannot see any of it: the data directory and the key file are refused as sandbox binds. Access
tokens are renewed at half of their life; the new pair is written to the store before it is used.
After a restart Ruche uses the stored connection again without you. If GitHub refuses the renewal
(revoked, unused for months) the dashboard says so and asks you to connect again.

## When something goes wrong

- *"this return from GitHub is not one this Ruche started"*: the page was opened twice, or took longer
  than the session lifetime. Start again from the dashboard.
- *GitHub says the redirect address does not match*: `RUCHE_PUBLIC_URL` is not the address in your
  browser's address bar. Fix it (or the App's callback address) and restart.
- *"cannot be read: wrong key or damaged file"* at start: the key is not the one that sealed the store.
  Nothing was changed; restore the key, or delete `vault.bin` yourself to start over.

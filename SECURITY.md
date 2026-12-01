# Security policy

## Reporting a vulnerability

**Please do not open a public issue.** Report it privately through GitHub: the repository's *Security*
tab, then *Report a vulnerability* (private vulnerability reporting). That form is read only by the
maintainers. If the button is missing, the feature is not switched on yet: open a public issue that
says only "I need a private security contact", without any detail, and we will give you one.

Please include: what you found, how to reproduce it (a configuration, a request, a workflow), the
version or commit, and what you think the impact is. We will answer, say whether we agree it is a
vulnerability, and work with you on a fix and on when to disclose it. Please give us a reasonable time
before you publish.

## Supported versions

Ruche has no release yet (it is pre-release). Until one exists, only the `main` branch is supported.
After the first release this section will say which versions get fixes.

## What is in scope

Anything that lets someone:

- read or change what the sandbox is supposed to hide from a job (Ruche's secrets, the data
  directory, other slots, the host's files);
- reach the web UI without the password, or perform an action without the session and token checks;
- read a GitHub token, the encrypted store, the key of the store, or a password from a page, a log, an
  error message or a file;
- make Ruche install a runner that was not checked, or write outside its directories;
- crash Ruche or exhaust its resources with a request from outside.

## What is not

- A hostile owner of the host, or an attacker who already has the Ruche user's account: Ruche runs as a
  normal user and does not defend against its own user.
- Vulnerabilities in the kernel, `bubblewrap`, `pasta` or the official runner themselves (report those
  upstream; we will help if Ruche's use of them is the problem).
- Findings that need `RUCHE_SANDBOX=none` (tests only) or `RUCHE_SANDBOX_NET=host` (documented as less
  isolated).
- Self-inflicted exposure, such as publishing the UI on a network over plain HTTP.

## What we already know

`SPEC.md` §8 and `docs/security-review.md` list the threats considered, what shows each mitigation and
the known limits. Reports that go beyond them are the most useful.

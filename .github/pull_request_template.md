## What and why

<!-- One subject. What changes, and why. -->

## Proof

<!-- Output of `scripts/check.sh`. A real run if this touches GitHub or the sandbox. -->

## Not proven

<!-- What you could not check, honestly. -->

## Checklist

- [ ] `scripts/check.sh` passes
- [ ] Tests added or updated (a bug fix has a test that fails without it)
- [ ] No value hardcoded: new settings are `RUCHE_*` variables in `.env.example` and `SPEC.md`
- [ ] No secret and no personal data in the diff, the logs or the messages
- [ ] `SPEC.md` and `docs/` updated where the change touches them
- [ ] `CHANGELOG.md`: a line under Unreleased if a user would notice, with Migration if needed

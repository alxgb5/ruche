# State files and upgrades

What Ruche keeps in its data directory (`RUCHE_DATA_DIR`), what a new or an older version does with
it, and how to keep a copy.

## The files

| File | Holds | Format number |
|---|---|---|
| `state.json` | connected repositories, runner slots, deletions still to do | `version` in the file: 1 |
| `settings.json` | what was changed on the settings page | `format` in the file: 1 (a file without it is 1) |
| `vault.bin` | GitHub App identity, tokens, password hash, encrypted | the marker at the start of the file: `RGV1` |
| `vault.key` | the key of the vault, unless `RUCHE_TOKEN_STORE_KEY_FILE` names another file | 64 hexadecimal characters |

`ruche.lock` holds nothing, and the directories of the runner slots are recreated: neither needs a
format.

## The rules

1. **A newer Ruche reads every earlier format.** Upgrading never asks you to start again.
2. **Every change of what is written gets a new format number**, and a line under *Migration* in
   [`CHANGELOG.md`](../CHANGELOG.md), also when only a field is added.
3. **Going back is guaranteed between patch releases only** (`0.1.2` to `0.1.1`). An older minor
   release may refuse the files of a newer one, or drop what it does not know in `state.json` and
   `vault.bin`: restore the copy you made before upgrading.
4. **Copy the data directory before a minor upgrade.** Stop Ruche first. The copy holds the key and
   therefore everything the vault protects: keep it as a secret.

While Ruche is below 1.0, a minor release may change formats or variables; a patch release does not.

## For contributors

`tests/formats/` has one directory per published version, with one sample of each file (the vault as
the text it holds before encryption; the tests seal it with a key of their own). Tests read every set
with the current code, and check that writing the newest one again changes nothing. When that second
test fails, the format changed:

1. give the file its next format number and keep reading the earlier ones;
2. add `tests/formats/<next version>/` with the three samples;
3. write the change under *Migration* in `CHANGELOG.md`.

Never edit the set of a version that has been published.

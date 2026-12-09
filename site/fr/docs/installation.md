<!-- translated from docs/installation.md, sha256 831f4d9b7655a33e07445d59becd19bea0222610d5fabbdc973b0a20899825a8 -->
# Installation { #installation }

> **Première version (0.1.0).** Parmi les instructions pour une archive de release, l'étape de la somme
> de contrôle a été essayée sur une version candidate ; `gh attestation verify` ne l'a pas été, et
> personne n'a encore installé Ruche depuis une archive.

Cette page mène un hôte Linux de zéro jusqu'à un premier runner en ligne. Pour un conteneur, lisez plutôt
[Docker, Compose et Coolify](docker.md) (peu testé).

## Ce qu'il vous faut { #what-you-need }

- Un hôte Linux x86-64 et un utilisateur ordinaire. À l'exécution, Ruche n'a besoin ni de root, ni de
  Docker, ni d'une session systemd utilisateur.
- [`bubblewrap`](https://github.com/containers/bubblewrap) (`bwrap`), avec les espaces de noms
  utilisateur autorisés pour les utilisateurs ordinaires. En option, [`passt`](https://passt.top/)
  (`pasta`), pour donner à chaque job un réseau à lui. L'installation de ces paquets est la seule étape
  qui peut demander un administrateur (sur Debian et Ubuntu : `sudo apt-get install bubblewrap passt`).
- Le [runner officiel de GitHub Actions](https://github.com/actions/runner/releases).
- Un compte GitHub qui administre les dépôts sur lesquels vous voulez des runners.

## Récupérer Ruche { #get-ruche }

### Depuis les sources { #from-source }

Avec une chaîne d'outils Rust stable récente ([`rustup`](https://rustup.rs/)) et un compilateur C :

```sh
git clone https://github.com/alxgb5/ruche && cd ruche
cargo build --release --locked     # the binary is target/release/ruche
```

### Depuis une release { #from-a-release }

Téléchargez `ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz` (un binaire statique) et `SHA256SUMS` depuis
la page des releases, puis vérifiez-les avant de lancer quoi que ce soit :

```sh
sha256sum -c SHA256SUMS
gh attestation verify ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz --repo alxgb5/ruche
tar -xzf ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz
```

L'attestation dit que le fichier sort du workflow de release de ce dépôt. Ce n'est pas la signature du
mainteneur ([versions](releasing.md)).

## Récupérer le runner { #get-the-runner }

Téléchargez l'archive Linux x64 du runner officiel, comparez son SHA-256 à celui des notes de version, et
extrayez-la dans un dossier à part. Ruche le lance depuis là : n'exécutez pas son `config.sh` pour le mode
`jit`.

## Configurer { #configure }

Chaque réglage est une variable d'environnement `RUCHE_*` ([référence de la configuration](configuration.md)).
Gardez-les dans un seul fichier que vous seul pouvez lire :

```sh
install -m 600 /dev/null ruche.env     # an empty file, mode 600
```

Mettez-y l'exemple complet ci-dessous, pour le mode `jit` recommandé avec un jeton, la page web sur le
loopback et `bwrap` partageant le réseau de l'hôte. Ne partez pas d'une copie de `.env.example` : il
documente toutes les variables, avec des valeurs d'exemple que Ruche refuse. Adaptez les chemins et **la
liste des dossiers système à votre hôte** : chaque entrée doit exister. Si un runner ne peut pas démarrer
dans le bac à sable, Ruche dit pourquoi au démarrage. Cet ensemble passe `ruche check-config` et
l'autotest de démarrage sur un Ubuntu x86-64, où `/lib64` existe.

```sh
RUCHE_MODE=jit
RUCHE_DATA_DIR=/path/to/ruche/data
RUCHE_LOG_LEVEL=info
RUCHE_SHUTDOWN_GRACE_SECS=30
RUCHE_RESTART_BACKOFF_MIN_SECS=2
RUCHE_RESTART_BACKOFF_MAX_SECS=300
RUCHE_RUNNER_DIR=/path/to/actions-runner
RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener
RUCHE_RUNNER_ARGS=run
RUCHE_RUNNER_CHECK_ARGS=--version
RUCHE_RUNNER_NAME_PREFIX=myhive-
RUCHE_RUNNER_LABELS=self-hosted,linux
RUCHE_SANDBOX=bwrap
RUCHE_BWRAP_PATH=/usr/bin/bwrap
RUCHE_SANDBOX_NET=host
RUCHE_SANDBOX_RO_BINDS=/usr,/lib,/lib64,/bin,/etc
RUCHE_SANDBOX_PATH=/usr/local/bin:/usr/bin:/bin
RUCHE_GITHUB_AUTH=token
RUCHE_GITHUB_TOKEN_FILE=/path/to/ruche/token
RUCHE_GITHUB_API_URL=https://api.github.com
RUCHE_GITHUB_API_VERSION=2022-11-28
RUCHE_GITHUB_HTTP_TIMEOUT_SECS=20
RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
RUCHE_GITHUB_RUNNER_GROUP_ID=1
RUCHE_POLL_INTERVAL_SECS=20
RUCHE_IDLE_RUNNERS=1
RUCHE_MAX_CONCURRENT_JOBS=2
RUCHE_BIND_ADDR=127.0.0.1:8080
RUCHE_UI_SESSION_TTL_SECS=28800
RUCHE_UI_LOGIN_MAX_FAILURES=5
RUCHE_UI_LOGIN_LOCK_SECS=300
RUCHE_UI_SSE_KEEPALIVE_SECS=15
RUCHE_UI_SSE_MAX_STREAMS=8
RUCHE_LOG_BUFFER_LINES=200
RUCHE_PASSWORD_HASH_ITERATIONS=600000
```

Le jeton est un [jeton à granularité fine](https://github.com/settings/personal-access-tokens) limité à vos
dépôts, avec *Administration: read and write* et *Actions: read*. Mettez-le seul dans le fichier que
nomme `RUCHE_GITHUB_TOKEN_FILE`, en mode 600. Pour utiliser plutôt une GitHub App à vous qu'un jeton,
voir [Connexion à GitHub](github-connection.md).

Avec `RUCHE_SANDBOX_NET=host`, un job peut joindre les services du loopback de l'hôte. Une fois `pasta`
installé, préférez `RUCHE_SANDBOX_NET=pasta`. Il coupe le loopback seulement, pas votre réseau local
([réseau avec pasta](operations.md#network-with-pasta)).

## Vérifier et démarrer { #check-and-start }

```sh
RUCHE_ENV_FILE=ruche.env target/release/ruche check-config   # names every problem, never a secret
RUCHE_ENV_FILE=ruche.env target/release/ruche run
```

Depuis une archive de release, le binaire est `./ruche` dans le dossier extrait.

Sans `RUCHE_UI_PASSWORD`, Ruche affiche sur sa console un **code d'installation** à usage unique. Ouvrez
<http://127.0.0.1:8080>, saisissez le code et choisissez votre mot de passe
([premier réglage](first-setup.md)). Sur un hôte distant, passez par un tunnel SSH
(`ssh -L 8080:127.0.0.1:8080 <user>@<host>`) plutôt que de publier la page.

Connectez ensuite un dépôt dans la page. Un runner apparaît comme *idle* quand il attend des jobs, et un
workflow le choisit avec les labels que vous avez retenus :

```yaml
jobs:
  test:
    runs-on: [self-hosted, linux]
```

Réservez les runners auto-hébergés aux dépôts privés, ou, pour des dépôts publics, à la seule condition
d'exiger une approbation pour les contributeurs extérieurs : un job exécute sur votre machine le code de
vos workflows.

## Le garder en marche { #keep-it-running }

Ruche reste au premier plan. Pour le relancer après un redémarrage ou un plantage, deux lignes de votre
crontab suffisent ([faire tourner Ruche](operations.md#surviving-a-reboot-or-a-crash-user-crontab)).

## Mettre à jour { #upgrade }

Arrêtez Ruche, copiez son dossier de données, remplacez le binaire, relancez-le
([fichiers d'état et mises à jour](state-formats.md)).

## Désinstaller { #uninstall }

1. Déconnectez les dépôts dans la page web.
2. Arrêtez Ruche (`SIGTERM`) et retirez les lignes de la crontab.
3. Supprimez le dossier de données, le fichier d'environnement et le fichier du jeton.
4. Sur GitHub, révoquez le jeton, ou supprimez la GitHub App que vous avez créée.

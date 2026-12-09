<!-- translated from docs/first-setup.md, sha256 af64d7ddb7ddb75ee25184bdd0bca642a65e4b905b8e3fb3642975850838fda7 -->
# Premier réglage et écran des paramètres { #first-setup-and-the-settings-screen }

Ruche se configure avec des variables d'environnement. Tout ce qui décide de ce que Ruche lance, monte
ou limite (chemins, runner, bac à sable, réseau, limites) vient de l'environnement seul. Les identifiants
et l'identité peuvent aussi être saisis dans la page web ; Ruche ne les garde que dans un coffre chiffré
du dossier de données, ne les réaffiche jamais, et une variable d'environnement a toujours priorité et
est présentée comme telle dans l'écran des paramètres.

## Démarrer sans mot de passe { #starting-without-a-password }

Laissez `RUCHE_UI_PASSWORD` et `RUCHE_UI_PASSWORD_FILE` non définis et réglez
`RUCHE_PASSWORD_HASH_ITERATIONS` (voir `.env.example`). À chaque démarrage sans mot de passe, Ruche
affiche une ligne comme

```
ruche: FIRST SETUP. Open the web UI and enter this setup code: K7QM-2XPD
```

sur sa console (dans un conteneur : `docker logs`). Elle n'est **pas** écrite dans le fichier de log.
Ouvrez la page : toutes les pages mènent à la page d'installation, qui demande le code et le nouveau mot
de passe deux fois. Le code ne sert qu'une fois et change à chaque démarrage. Le mot de passe est stocké
sous forme d'un hash lent salé, jamais en clair.

Quiconque peut lire la console ou le log du conteneur peut finir l'installation avant vous : sur un hôte
partagé, définissez plutôt le mot de passe avec `RUCHE_UI_PASSWORD_FILE`, ou gardez la page sur une adresse
loopback.

## Après le mot de passe : la liste des premiers pas { #after-the-password-the-list-of-first-steps }

En mode juste-à-temps, la page d'aperçu s'ouvre sur une liste **Getting started** : votre mot de passe
(fait), le programme du runner (fait), **create your GitHub App**, **sign in with GitHub**, **let Ruche
reach your repositories** (installer l'App sur les dépôts à gérer), **connect a repository**, et une
dernière étape qui passe à fait quand un runner est en ligne. Une étape est marquée comme la suivante et
dit quoi faire ; les cadres en dessous et la page **Repositories** sont l'endroit où le faire
(`github-connection.md` donne les détails). La liste avance toute seule et disparaît quand un runner attend
des jobs. Avec un jeton plutôt qu'une App, il n'y a ni App à créer ni connexion à faire. Elle n'est pas
affichée en mode `persistent`.

## Ce que l'écran des paramètres peut changer { #what-the-settings-screen-can-change }

| Paramètre | Quand il est modifiable |
|---|---|
| Mot de passe d'administrateur | s'il n'a pas été donné par `RUCHE_UI_PASSWORD(_FILE)` ; demande l'actuel, ferme les autres sessions |
| Jeton GitHub | `RUCHE_GITHUB_AUTH=token` et `RUCHE_GITHUB_TOKEN(_FILE)` non définis |
| Id, slug et secret client de l'App GitHub | `RUCHE_GITHUB_AUTH=app`, aucune App encore installée et aucune donnée par des variables (l'autre voie est le bouton *Create my GitHub App*, voir `github-connection.md`) |
| Les réglages du runner (ci-dessous) | tous ceux qu'aucune variable d'environnement ne fixe |

### Les réglages du runner { #the-runner-settings }

Sous les identifiants, la page liste les réglages qui bornent la charge et le comportement de Ruche,
par cadre : **Runners** (labels, runners inactifs, jobs simultanés, intervalle d'interrogation, groupe de
runners), **Limits** (job le plus long, cœurs de CPU, niceness, priorité disque, les deux seuils de
mémoire, pause la plus longue), **Stopping and restarting**, **Runner updates** (activées ou non,
intervalle) et **Web page and log** (rafraîchissement, durée de connexion, durée de la liste des dépôts,
niveau de log). Une valeur fixée par une variable d'environnement (ou par le fichier d'environnement) est
affichée **en lecture seule, avec le nom de sa variable** : l'environnement l'emporte toujours, changez-la
là. Les autres sont enregistrées dans `settings.json` du dossier de données (sans secret, mode 600)
quand vous appuyez sur *Save the settings*, **après vérification de toute la configuration avec elles** :
une valeur que Ruche refuserait n'est pas enregistrée et le message nomme la variable. Un champ vide
fait oublier la valeur enregistrée.

La plupart s'appliquent aux runners lancés à partir de là (un job en cours n'est jamais interrompu) ;
ceux marqués *next start* (la mise à jour, la page et le log) sont enregistrés tout de suite et appliqués
au redémarrage de Ruche, et la page montre ce qui est enregistré à côté de ce qui est en vigueur. Les
seuils de mémoire demandent aussi `RUCHE_PROC_DIR` et `RUCHE_WATCHDOG_INTERVAL_SECS` dans l'environnement,
et l'interrupteur de mise à jour demande les variables de l'outil de mise à jour.

Rien d'autre n'y est modifiable, exprès : tout ce qui décide de ce que Ruche **lance, monte ou ouvre**,
ou **où un jeton est envoyé** (le mode, les chemins, le programme, tout le bac à sable, l'adresse
d'écoute, l'adresse publique, les adresses de GitHub, la clé du coffre, ...) reste dans l'environnement.
Un formulaire qui pourrait les changer ferait d'une session volée une exécution de code sur votre hôte.

## La clé du coffre { #the-key-of-the-store }

Le coffre est scellé par une clé. Donnez-en une dans `RUCHE_TOKEN_STORE_KEY_FILE` (`ruche generate-key`,
mode 0600, de préférence hors du dossier de données), ou Ruche crée `vault.key` à côté des données au
premier démarrage. Une clé à côté des données protège contre la copie du seul fichier du coffre, pas
contre quelqu'un qui peut lire le dossier de données.

## HTTP simple { #plain-http }

Ce que vous saisissez dans les paramètres (mots de passe, jetons) voyage jusqu'à Ruche. Sur une adresse
non loopback, utilisez HTTPS derrière un reverse proxy et réglez `RUCHE_UI_COOKIE_SECURE=true` ; Ruche
affiche un avertissement sur les pages d'installation et de paramètres quand on l'atteint en HTTP simple
sur une adresse non loopback.

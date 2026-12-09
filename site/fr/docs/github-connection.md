<!-- translated from docs/github-connection.md, sha256 6a69b15b3636d173037dfc5015f9e34e898ed24f3eb7dec12d0527796fa9e322 -->
# Connexion à GitHub { #connecting-github }

Ruche a besoin d'un identifiant pour lister vos dépôts et créer des runners. Vous choisissez comment avec
`RUCHE_GITHUB_AUTH`.

| Valeur | Ce que vous faites | Quand l'utiliser |
|---|---|---|
| `token` | Créez un jeton à granularité fine et donnez-le dans `RUCHE_GITHUB_TOKEN` (ou un fichier dans `RUCHE_GITHUB_TOKEN_FILE`). | Installations sans écran, automatisation, démarrage le plus rapide. |
| `app` | Créez votre propre GitHub App, depuis la page web de Ruche, et connectez-vous avec GitHub. | Usage de tous les jours : pas de jeton à copier, vous choisissez les dépôts à l'installation, les jetons se renouvellent seuls. |

Le projet ne possède aucune GitHub App : chaque Ruche crée la sienne, donc rien ne dépend du compte de
quelqu'un d'autre.

## Mode jeton { #token-mode }

1. Sur GitHub : Settings, Developer settings, Fine-grained tokens, Generate new token.
2. Resource owner : vous (ou l'organisation). Repository access : seulement les dépôts que vous voulez
   gérer.
3. Repository permissions : **Administration: Read and write**, **Actions: Read-only** (Metadata :
   Read-only est ajouté pour vous). Ajoutez **Contents: Read-only** pour « Prepare CI » sur les dépôts
   privés.
4. Mettez-le dans un fichier lisible par vous seul (`chmod 600`) et réglez `RUCHE_GITHUB_AUTH=token` et
   `RUCHE_GITHUB_TOKEN_FILE=/path/to/that/file`, plus les autres variables de `.env.example`.

## Mode App, depuis zéro { #app-mode-from-zero }

1. **Choisissez l'adresse de la page** que votre navigateur utilisera. GitHub renvoie votre navigateur
   vers Ruche après la création de l'App et après la connexion, donc Ruche doit la connaître :
   - sur la même machine : `RUCHE_PUBLIC_URL=http://127.0.0.1:8080` (l'adresse IP loopback est le seul
     cas où `http` est accepté) avec `RUCHE_BIND_ADDR=127.0.0.1:8080` ;
   - sur un serveur, derrière un reverse proxy avec TLS : `RUCHE_PUBLIC_URL=https://ruche.example.org`,
     et gardez `RUCHE_BIND_ADDR` sur l'adresse loopback à laquelle parle le proxy. Transmettez l'en-tête
     `Host` sans le modifier.
   GitHub lui-même ne se connecte jamais à Ruche : aucun port n'a besoin d'être ouvert sur Internet.
2. Réglez les variables (voir `.env.example`) : `RUCHE_GITHUB_AUTH=app`, `RUCHE_PUBLIC_URL`,
   `RUCHE_GITHUB_WEB_URL=https://github.com` (votre hôte Enterprise si vous en avez un),
   `RUCHE_GITHUB_API_URL`, `RUCHE_GITHUB_API_VERSION`, et le mot de passe de la page. Ne définissez
   **pas** de jeton.
3. **Choisissez où vit la clé du coffre chiffré.** Ruche garde ce que produit la connexion (le secret
   client de l'App, vos jetons d'accès et de renouvellement) dans un fichier chiffré de son dossier de
   données. Créez une clé avec `ruche generate-key`, enregistrez-la dans un fichier lisible par vous seul
   et donnez son chemin dans `RUCHE_TOKEN_STORE_KEY_FILE`, de préférence hors du dossier de données (un
   autre volume, un montage de secret). Si vous ne réglez rien, Ruche crée une clé à côté des données au
   premier démarrage et le dit dans son log : cela protège contre la copie du seul fichier du coffre, pas
   contre quelqu'un qui peut lire le dossier de données.
4. Démarrez Ruche et connectez-vous à la page. Dans la section **GitHub**, appuyez sur **Create my GitHub
   App**, donnez un nom à l'App (les noms d'App GitHub sont uniques sur tout GitHub) et, pour une
   organisation, son nom.
5. GitHub affiche une page de confirmation : vérifiez le nom et les permissions (Metadata en lecture,
   Actions en lecture, Administration en lecture et écriture, Contents en lecture ; pas de webhook) et
   créez-la. GitHub vous renvoie vers Ruche. La case facultative du formulaire demande aussi les droits
   d'écriture que « Prepare CI » peut utiliser (voir plus bas) ; laissez-la décochée si vous n'en voulez
   pas.
6. Appuyez sur **Connect GitHub**, autorisez sur GitHub. Vous revenez sur le tableau de bord, connecté.
7. Appuyez sur **Choose the repositories the App can reach** et installez l'App sur les dépôts voulus
   (choisissez « Only select repositories »). La liste des dépôts dans Ruche montre exactement ceux-là.

Une fois connecté, le tableau de bord garde une ligne sur GitHub ; *Disconnect GitHub* et *Forget this
App* sont dans l'écran des paramètres (*Manage*).

L'App est à vous : la page de paramètres de GitHub pour elle vous permet de la renommer, de la
transférer ou de la supprimer. *Disconnect* (et *Forget this App*) font oublier les jetons dans Ruche et
demandent à GitHub de révoquer le jeton d'accès (l'App s'authentifie avec son secret client). Cette
demande est faite au mieux : si GitHub est injoignable, le log le dit et le jeton finit simplement par
expirer ; vous pouvez aussi révoquer l'autorisation dans vos paramètres GitHub, Applications.

### Une App créée à la main { #an-app-you-created-by-hand }

Créez une GitHub App (Settings, Developer settings, GitHub Apps, New) : homepage `RUCHE_PUBLIC_URL`,
adresse de callback `{RUCHE_PUBLIC_URL}/github/callback`, « Expire user authorization tokens » activé,
webhook inactif, permissions du dépôt Metadata en lecture, Actions en lecture, Administration en lecture
et écriture, Contents en lecture. Réglez ensuite
`RUCHE_GITHUB_APP_CLIENT_ID`, `RUCHE_GITHUB_APP_SLUG` et `RUCHE_GITHUB_APP_CLIENT_SECRET` (ou `_FILE`)
ensemble ; la page saute alors l'étape de création.

## Prepare CI { #prepare-ci }

Sur un dépôt connecté, **Prepare CI** lit `.github/workflows` sur la branche par défaut et montre quels
jobs pourraient tourner sur Ruche. Il ne s'exécute que quand vous appuyez dessus. La seule chose qu'il
change jamais est le `runs-on` d'un job, mis aux labels de `RUCHE_RUNNER_LABELS` ; un `runs-on` qui est
une expression, un groupe de runners ou un workflow réutilisable, et un job qui a besoin de Windows, de
macOS, d'ARM ou de Docker, vous sont laissés. Les étapes susceptibles d'échouer ici (`sudo`, `apt`,
Docker) sont signalées. Vérifiez le résultat avant de fusionner : un job peut encore manquer un outil de
l'image du runner (`docs/docker.md`).

| Droits de l'App sur le dépôt | Ce que vous obtenez |
|---|---|
| Metadata, Actions, Administration seulement | Les dépôts publics peuvent être lus ; les privés non. |
| + Contents: Read-only (par défaut pour une nouvelle App) | L'analyse, le nouveau contenu de chaque fichier à copier, et un lien pour le modifier sur GitHub. |
| Contents, Pull requests et Workflows : Read and write (facultatif) | La même chose, et un bouton qui ouvre une pull request **draft** depuis une nouvelle branche `ruche/prepare-ci-...`. |

Ruche n'écrit jamais sur la branche par défaut et ne fusionne jamais. C'est une promesse du code de
Ruche, pas une limite de la permission : Contents et Workflows en écriture permettent à celui qui détient
l'accès de Ruche de changer votre code et vos workflows. Protégez votre branche par défaut, et ne les
accordez que si vous voulez le bouton.

**Dépôts publics.** GitHub déconseille les runners auto-hébergés sur un dépôt public : une pull request
de n'importe qui peut exécuter du code sur votre serveur. Ruche avertit, et vous demande de confirmer
avant d'ouvrir une pull request.

### Ajouter les permissions à une App qui existe déjà { #adding-the-permissions-to-an-app-that-already-exists }

Pas besoin d'une seconde App.

1. Sur GitHub, ouvrez les paramètres du compte ou de l'organisation qui possède l'App : Developer
   settings, GitHub Apps, **Edit**, **Permissions & events**.
2. Sous Repository permissions, réglez **Contents** sur Read-only. Pour le bouton facultatif, réglez
   **Contents**, **Pull requests** et **Workflows** sur Read and write. Save changes.
3. Chaque compte où l'App est installée doit **approuver** les nouvelles permissions (GitHub le lui
   demande par e-mail et dans les paramètres de l'installation). Jusque-là les anciennes restent, et
   Ruche continue de fonctionner.
4. Rouvrez « Prepare CI ». Si GitHub refuse encore, appuyez sur *Disconnect GitHub* dans les paramètres,
   puis sur *Connect GitHub* sur le tableau de bord.

En mode jeton, Ruche ne montre que les changements, sans lien pour modifier.

## Ce qui est gardé, et où { #what-is-kept-and-where }

| Quoi | Où | Protection |
|---|---|---|
| Id client de l'App, slug, secret client ; jetons d'accès et de renouvellement | `vault.bin` dans le dossier de données | ChaCha20-Poly1305, clé dans son propre fichier, mode 0600 |
| La clé | `RUCHE_TOKEN_STORE_KEY_FILE`, ou `vault.key` dans le dossier de données | mode 0600 |
| La clé privée de l'App et le secret du webhook (donnés par GitHub à la création de l'App) | nulle part | jetés aussitôt, jamais lus, journalisés ni stockés |

Les jobs ne voient rien de tout cela : le dossier de données et le fichier de clé sont refusés comme
montages du bac à sable. Les jetons d'accès sont renouvelés à la moitié de leur durée de vie ; la
nouvelle paire est écrite dans le coffre avant d'être utilisée. Après un redémarrage, Ruche reprend la
connexion stockée sans vous. Si GitHub refuse le renouvellement (révoqué, inutilisé depuis des mois), le
tableau de bord le dit et vous demande de vous reconnecter.

## Quand quelque chose ne va pas { #when-something-goes-wrong }

- *« this return from GitHub is not one this Ruche started »* : la page a été ouverte deux fois, ou a pris
  plus de temps que la durée de la session. Recommencez depuis le tableau de bord.
- *GitHub dit que l'adresse de redirection ne correspond pas* : `RUCHE_PUBLIC_URL` n'est pas l'adresse de
  la barre d'adresse de votre navigateur. Corrigez-la (ou l'adresse de callback de l'App) et redémarrez.
- *« cannot be read: wrong key or damaged file »* au démarrage : la clé n'est pas celle qui a scellé le
  coffre. Rien n'a été modifié ; remettez la clé, ou supprimez `vault.bin` vous-même pour repartir de zéro.

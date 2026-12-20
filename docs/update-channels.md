# Canaux de distribution · Distribution channels

[Français](#français) · [English](#english)

## Français

### Canal du contrôleur

La branche `main` alimente le canal **test** après chaque qualification réussie. La CI construit et teste l’image Linux amd64 et les trois archives Debian 13 depuis le même commit. Le reçu associe le SHA Git, le numéro de qualification, le digest de l’image et les empreintes des archives. Le canal expose le tag `test` et garde le tag immuable `test-<numéro>-<commit>` pour retrouver le candidat.

William choisit le candidat **stable** avec les identifiants du run, de la tentative, du SHA, du numéro et de l’artefact exacts dans le workflow `Public distribution channels`. La promotion vérifie le tag test et les archives correspondantes, puis affecte le tag `stable` au même digest. Les deux canaux utilisent les mêmes archives pour ce digest. `allow_rollback` est une autorisation distincte pour repointer le canal stable vers un numéro antérieur.

La qualification assemble et vérifie les artefacts en mode essai. Les écritures dans GHCR nécessitent que le mainteneur ait activé `DISPLAY_CONTROL_PUBLIC_CHANNELS` sur le dépôt. Pendant le portage cette activation reste désactivée. Le choix stable conserve `publish` décoché en mode essai.

### Canal d’un écran

Dans la fiche d’un écran appairé, choisir **Stable** ou **Test**. Stable est le réglage initial. Choisir Test sur l’écran de recette et vérifier sa version avant d’approuver stable. Le contrôleur transmet le choix sur la liaison d’agent appairée. Si plusieurs sorties partagent un même agent, elles doivent toutes confirmer le même canal avant qu’une mise à jour puisse s’appliquer à leur installation commune. Un ancien contrôleur qui ignore le choix, ou une confirmation périmée, suspend la mise à jour.

L’automatisation Debian de confiance de l’hôte lit `update-channel.json` dans le répertoire d’état de l’agent. Le lanceur Debian utilise `${DISPLAY_DATA_DIR}` s’il est fourni, sinon `${XDG_STATE_HOME:-$HOME/.local/state}/display-control` avec les valeurs habituelles de session. Configurer l’automatisation avec le chemin absolu de la session kiosque. Le canal reçu est une préférence. La provenance du candidat, l’installation et la décision d’un retour arrière restent sous le contrôle de l’opérateur privilégié.

### Préparer une mise à jour Debian

`sudo display-control update fetch test /chemin/prive/nouveau-candidat` récupère par HTTPS le digest du canal et les archives qualifiées qui lui sont directement associées. La commande vérifie le reçu, les tailles et les SHA-256. Le répertoire privé contient le reçu, son admission pour le canal et `debian/`. Tant qu’un canal n’a pas été alimenté, l’opérateur peut utiliser un artefact de qualification exact. Il conserve les fichiers sous son contrôle et fournit l’empreinte du reçu approuvé par `--qualified-receipt-sha256`.

Avec le reçu de l’installation et le nouveau candidat, vérifier le plan en lecture seule.

```bash
display-control update plan ecran-recette test /chemin/installe.json \
  /chemin/candidat/receipt.json /chemin/candidat/debian
```

Pour vérifier l’installation réelle, y compris une bêta sans reçu, lancer la commande privilégiée avec `--dry-run`.

```bash
sudo display-control update apply ecran-recette test /chemin/candidat/receipt.json \
  /chemin/candidat/debian --agent-channel /chemin/session/update-channel.json \
  --agent-uid 1000 --dry-run
```

Le mode d’essai vérifie l’état des paquets, les fichiers et la confirmation récente de l’agent pour l’UID de la session kiosque. Après validation, l’automatisation autorisée de l’hôte lance la même commande sans `--dry-run`. Elle met à jour les seuls rôles Debian déjà installés et vérifie leur version finale. Pour le serveur seul, utiliser `stable` sans les paramètres de l’agent. Un retour arrière exige `--authorize-downgrade` avec les SHA-256 du reçu installé et du reçu candidat, même après un passage de test à stable. L’opérateur organise l’application dans une fenêtre de maintenance, puis relance et contrôle le kiosque dans sa session X11.

## English

### Controller channel

Every successful qualification of `main` feeds the **test** channel. CI builds and tests the Linux amd64 image and all three Debian 13 archives from the same commit. The receipt binds the Git SHA, qualification number, image digest and archive hashes. The channel exposes the `test` tag and keeps an immutable `test-<number>-<commit>` tag for the candidate.

William selects the **stable** candidate in the `Public distribution channels` workflow using the exact run, attempt, SHA, number and artifact ID. Promotion verifies the matching test tag and archives, then points `stable` at the same image digest. Both channels use the same archives for that digest. The separate `allow_rollback` input explicitly allows the stable channel to move to an earlier qualification number.

Qualification assembles and verifies the artifacts in rehearsal mode. Writes to GHCR require the maintainer to enable `DISPLAY_CONTROL_PUBLIC_CHANNELS` on the repository. The switch stays off during the port. Leave `publish` unchecked to rehearse a stable selection.

### Display channel

On the paired display’s card, choose **Stable** or **Test**. Stable is the initial setting. Select Test on the trial display and check its version before approving stable. The controller sends the preference over the paired agent link. Outputs sharing an agent must all confirm the same channel before an update can apply to their shared installation. Older controllers that lack the preference and stale confirmations both pause updates.

The trusted host automation reads `update-channel.json` in the agent state directory. The Debian launcher uses `${DISPLAY_DATA_DIR}` when provided and `${XDG_STATE_HOME:-$HOME/.local/state}/display-control` for standard session settings. Configure the automation with the kiosk session’s absolute path. The file provides the preference. The privileged operator controls candidate provenance, installation and rollback approval.

### Prepare a Debian update

`sudo display-control update fetch test /private/path/new-candidate` retrieves the channel’s digest and its qualified archives over HTTPS. It verifies the receipt, archive sizes and SHA-256 values. The private output contains the receipt, the channel admission and `debian/`. Until a channel has been populated, the operator can use an exact qualification artifact. The operator keeps the files under their control and supplies the hash of the approved receipt with `--qualified-receipt-sha256`.

Use the installed receipt and the candidate to print a read-only plan.

```bash
display-control update plan trial-display test /path/installed.json \
  /path/candidate/receipt.json /path/candidate/debian
```

Use the privileged command with `--dry-run` to check the actual installation, including a beta installed before receipts were introduced.

```bash
sudo display-control update apply trial-display test /path/candidate/receipt.json \
  /path/candidate/debian --agent-channel /path/session/update-channel.json \
  --agent-uid 1000 --dry-run
```

The rehearsal checks the installed packages, the candidate files and a recent confirmation from the kiosk session’s UID. Once approved, trusted host automation can run the same command without `--dry-run`. It upgrades the installed Debian roles and verifies their final versions. For a controller-only host, use `stable` and omit the agent arguments. To roll back, supply `--authorize-downgrade` with the SHA-256 of both the installed and candidate receipts, including after switching from test to stable. The operator schedules the update in a maintenance window, then restarts and checks the kiosk in its X11 session.

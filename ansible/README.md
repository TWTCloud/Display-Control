# Déployer TWT Cast avec Ansible

Le playbook installe l’image Docker publique de TWT Cast sur des machines
Debian 13 x86-64. Il ne change pas le DNS et ne touche pas aux autres conteneurs.

**Le rôle n’a pas été rejoué sur de vraies machines d’affichage.** La CI installe un
contrôleur seul avec l’image publique, puis reprend une installation faite sous l’ancien
nom. Les agents n’ont eu qu’un contrôle de syntaxe et de rendu : essayer d’abord sur une
machine de test.

## Ce que fait le rôle

- Ouvre les ports nécessaires si UFW est présent : 8780 sur le contrôleur et 8781 sur les
  agents, pour le réseau d’administration ; UDP 5353 pour la découverte.
- Copie `compose/compose.yaml` et génère `.env` dans `/opt/twt-cast`.
- Télécharge l’image définie par `twt_cast_image`, épinglée par digest.
- Agents : ajoute le compte graphique au groupe `docker` et lance le conteneur à
  l’ouverture de la session X11. **Ce groupe donne des droits équivalents à ceux de
  `root`.**
- Contrôleur seul (`server`) : installe un service systemd.
- Ouvre la console web ; `twt_cast_console: false` garde les anciennes pages.
- Reprend une installation faite sous l’ancien nom, Display Control : voir plus bas.

Il ne règle ni l’accès depuis Internet, ni les e-mails, ni les écrans hors du réseau
local. Voir le [guide d’exploitation](../docs/exploitation.md).

## Préparer

Sur chaque machine : Debian 13 et Docker Compose v2. Pour un agent, il faut aussi une
session X11 dont le gestionnaire lance les entrées XDG autostart (sur i3,
`dex --autostart`). Lire le nom des sorties avec `xrandr --query`.

Sur le poste de contrôle :

```bash
cd ansible
```

```bash
cp inventory.example.ini inventory.ini && cp group_vars/all.yml.example group_vars/all.yml
```

```bash
cp host_vars/controller.yml.example host_vars/controller.yml
```

```bash
ansible-galaxy collection install -r requirements.yml
```

Créer aussi un fichier `host_vars/<nom>.yml` par agent, d’après `client.yml.example`.
Git ignore ces copies. Pour les garder dans un dépôt privé, placer `group_vars/` et
`host_vars/` à côté de l’inventaire et le désigner avec `-i` ; ne pas garder alors de
`group_vars/all.yml` ici, il aurait priorité.

Mettre le mot de passe administrateur (12 caractères au moins) dans un fichier chiffré,
hors de ce dépôt :

```bash
ansible-vault create /chemin/prive/twt-cast.yml
```

```yaml
vault_twt_cast_admin_password: mot-de-passe-long-et-unique
```

## Déployer

```bash
ansible-playbook playbook.yml --syntax-check
```

Le contrôleur d’abord, puis les agents :

```bash
ansible-playbook playbook.yml --limit twt_cast_controller -e @/chemin/prive/twt-cast.yml --ask-vault-pass
```

```bash
ansible-playbook playbook.yml --limit twt_cast_clients -e @/chemin/prive/twt-cast.yml --ask-vault-pass
```

Rouvrir ensuite la session X11 des agents. Après un changement de réglage sur un
contrôleur seul, relancer son service : `sudo systemctl restart twt-cast`.

Le mot de passe est écrit en Base64, donc lisible, dans `/opt/twt-cast/.env`
(`root:docker`, mode `0640`).

## Reprendre une installation Display Control

Si `/opt/display-control` existe, le rôle arrête l’ancien conteneur, déplace ses données
(`/var/lib/display-control` par défaut) vers `twt_cast_data_dir` et retire l’ancien
service, l’ancien lanceur et l’ancien `.env`. Les comptes et les écrans appairés sont
conservés. Un écran reste noir jusqu’à la réouverture de sa session X11.

Avant de lancer le playbook :

1. Sauvegarder `/opt/display-control` et le dossier de données de chaque machine, conteneur
   arrêté.
2. Renommer les groupes de l’inventaire et les variables : `display_control_…` devient
   `twt_cast_…`, y compris `vault_display_control_admin_password`.

## MQTT

Sur le contrôleur, définir `twt_cast_mqtt_enabled: true`,
`twt_cast_mqtt_broker`, `twt_cast_mqtt_username` et
`twt_cast_mqtt_password` (dans le fichier chiffré). Arrêter d’abord tout autre
programme qui utilise les topics `kiosk/…`.

## Vérifier

```bash
docker compose --env-file /opt/twt-cast/.env -f /opt/twt-cast/compose/compose.yaml ps
```

Ouvrir `https://<adresse du contrôleur>:8780/`, vérifier l’empreinte du certificat, puis
appairer chaque écran avec le code qu’il affiche.

# Déployer Display Control avec Ansible

Le playbook installe l’image Docker publique de Display Control sur des machines
Debian 13 x86-64. Il ne change pas le DNS et ne touche pas aux autres conteneurs.

**Le rôle n’a pas été rejoué sur de vraies machines avec l’image publique.** Les
contrôles faits se limitent à la syntaxe et au rendu des fichiers. L’essayer d’abord sur
une machine de test.

## Ce que fait le rôle

- Ouvre les ports nécessaires si UFW est présent : 8780 sur le contrôleur et 8781 sur les
  agents, pour le réseau d’administration ; UDP 5353 pour la découverte.
- Copie `compose/compose.yaml` et génère `.env` dans `/opt/display-control`.
- Télécharge l’image définie par `display_control_image`, épinglée par digest.
- Agents : ajoute le compte graphique au groupe `docker` et lance le conteneur à
  l’ouverture de la session X11. **Ce groupe donne des droits équivalents à ceux de
  `root`.**
- Contrôleur seul (`server`) : installe un service systemd.

Il ne règle ni l’accès depuis Internet, ni les e-mails, ni les écrans hors du réseau
local. Voir le [guide d’installation](../docs/installation.fr.md).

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
ansible-vault create /chemin/prive/display-control.yml
```

```yaml
vault_display_control_admin_password: mot-de-passe-long-et-unique
```

## Déployer

```bash
ansible-playbook playbook.yml --syntax-check
```

Le contrôleur d’abord, puis les agents :

```bash
ansible-playbook playbook.yml --limit display_control_controller -e @/chemin/prive/display-control.yml --ask-vault-pass
```

```bash
ansible-playbook playbook.yml --limit display_control_clients -e @/chemin/prive/display-control.yml --ask-vault-pass
```

Rouvrir ensuite la session X11 des agents. Après un changement de réglage sur un
contrôleur seul, relancer son service : `sudo systemctl restart display-control`.

Le mot de passe est écrit en Base64, donc lisible, dans `/opt/display-control/.env`
(`root:docker`, mode `0640`).

## MQTT

Sur le contrôleur, définir `display_control_mqtt_enabled: true`,
`display_control_mqtt_broker`, `display_control_mqtt_username` et
`display_control_mqtt_password` (dans le fichier chiffré). Arrêter d’abord tout autre
programme qui utilise les topics `kiosk/…`.

## Vérifier

```bash
docker compose --env-file /opt/display-control/.env -f /opt/display-control/compose/compose.yaml ps
```

Ouvrir `https://<adresse du contrôleur>:8780/`, vérifier l’empreinte du certificat, puis
appairer chaque écran avec le code qu’il affiche.

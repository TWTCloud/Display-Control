# Exploiter le relais HTTP expérimental

État au 25 octobre 2026 : T3–T9 sont proposés dans les branches de reprise,
non fusionnés. Les scénarios socket T9, matrice de repli et cas mixte LAN/distant
compris, passent sur ci-runner avec la suite entière et le build
(qualification séparée). Ce guide prépare T10 ; il ne prouve aucun
déploiement, domaine, certificat ou passage de recette publique. T11 et le
cadrage dans le lecteur web (4b) restent ouverts.

## Où exécuter quoi

| Environnement | Usage |
|---|---|
| GitHub / `ci-runner` | Source, tests, builds et image publiée par le workflow |
| Mac | Édition et revue ; aucun serveur, conteneur, volume ou image du projet |
| Dokploy | Présentation d'une image déjà construite par CI, sans build ni test ; VM jetable |
| Hôte agent d'écran | Configuration privée `relay.json` et accès aux cibles de son LAN |

Ne pas reprendre les anciennes commandes de recette locale des comptes rendus
historiques. Une installation Dokploy ne doit pas devenir l'unique copie de
code, configuration utile ou donnée métier. Une page d'aperçu se reconstruit
depuis GitHub ; aucune copie de précaution sur le Mac.

## Contrôleur et origines

Le relais est désactivé par défaut. Pour une future instance de présentation,
le contrôleur utilise `DISPLAY_RELAY_DOMAIN` (domaine ASCII sans schéma, port ou
chemin) et `DISPLAY_RELAY_PORT` (8784 par défaut). Le domaine doit exclure les
hôtes du contrôleur et du lecteur, y compris leurs sous-domaines. Préférer un
domaine enregistrable distinct de l'administration. Exemples illustratifs :

```dotenv
DISPLAY_PUBLIC_URL=https://control.example.test
DISPLAY_READER_URL=https://reader.example.test
DISPLAY_RELAY_DOMAIN=relay-example.test
DISPLAY_RELAY_PORT=8784
```

Chaque ressource reçoit un hôte `<étiquette>.relay-example.test`. Préparer un
DNS générique et un certificat de bord couvrant ce niveau, puis router cet
hôte vers le **listener relais HTTPS dédié**, jamais vers l'application
d'administration. Le backend présente le certificat d'instance ; le proxy doit
approuver sa CA et vérifier le nom adéquat. Ne pas désactiver sa vérification
TLS. Le listener écoute sur `0.0.0.0:8784` (ou le port configuré). Le Compose
de référence utilise le réseau host Linux : l'absence de section `ports:`
n'apporte aucune isolation. **Avant de le démarrer**, configurer un pare-feu
ou une ACL réseau permettant ce port aux seuls proxys prévus ; il ne doit pas
être accessible directement depuis Internet ou les autres réseaux.
`DISPLAY_PUBLIC_HOST` configure le certificat, pas l'adresse d'écoute.
Aucun DNS, certificat de bord ou tunnel n'est créé automatiquement.

Avec une zone Cloudflare en configuration complète, Universal SSL couvre la
racine et un niveau de sous-domaines ; un niveau supplémentaire exige une
couverture adaptée. Vérifier le certificat réel avant toute ouverture.
[Documentation Universal SSL](https://developers.cloudflare.com/ssl/edge-certificates/universal-ssl/).

Pour Cloudflare Tunnel, une règle d'hôte générique peut router tous les hôtes
de ressources vers le listener. Conserver le `Host` public, le chemin brut et
la query ; aucune réécriture vers un préfixe et aucun remplacement du Host par
celui du backend. Placer cette règle avant le catch-all et garder les routes
d'administration séparées. Le domaine racine du relais n'est pas une ressource.
[Règles ingress et wildcards](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/do-more-with-tunnels/local-management/configuration-file/).

Les proxys autorisés à fournir l'IP cliente sont déclarés avec
`DISPLAY_TRUSTED_PROXIES` et `DISPLAY_CLIENT_IP_HEADER`. Une requête directe ne
peut pas choisir son IP à l'aide d'un en-tête ; ne pas déclarer un réseau de
confiance plus large que les proxys réels.

## Aucune mise en cache du relais

La façade impose `Cache-Control: private, no-store`, y compris pour les erreurs
et le bootstrap. Ne créer aucune règle d'éligibilité au cache sur cette zone :
ni Cache Everything, TTL forcé, cache Worker, service worker ajouté ou cache
partagé devant ces hôtes. Si des règles héritées s'appliquent, les exclure
explicitement pour tous les hôtes du relais. Cloudflare propose « Bypass cache »
pour ces correspondances ; l'en-tête d'état peut alors être `DYNAMIC`.
[Paramètres de Cache Rules](https://developers.cloudflare.com/cache/how-to/cache-rules/settings/).

Lors de la recette externe, vérifier les headers réellement reçus et deux
sessions distinctes ; une réponse servie depuis un cache partagé invalide la
recette. Ce contrôle est à faire dans le workflow de recette sur ci-runner,
pas par un nouveau serveur local ou un test exécuté sur Dokploy.

## Catalogue privé de l'agent

Le fichier `<DISPLAY_DATA_DIR>/relay.json` est lu **une fois au démarrage**.
Avec le Compose de référence, le chemin dans le conteneur est
`/var/lib/display-control/relay.json`, fourni depuis le répertoire de données de
l'hôte agent. Le créer sur cet hôte avec les permissions privées et le bon UID ;
sur POSIX, aucun droit groupe/autres (`0600`). Aucun symlink, FIFO ou reload par
message distant. Après modification, redémarrer le processus agent concerné.

Exemple publiable, sans identifiants ni secrets :

```json
{
  "resources": [
    {
      "id": "grafana",
      "label": "Tableau Grafana",
      "url": "http://192.168.20.12:3000/d/kiosk",
      "paths": ["/d", "/public"],
      "methods": ["GET", "HEAD"],
      "networks": ["192.168.20.0/24"]
    }
  ]
}
```

L'adresse désigne une cible illustrative, pas un service découvert. Adapter
les chemins au contenu réellement nécessaire. Les réseaux par défaut sont
10/8, 172.16/12, 192.168/16 et fc00::/7 ; choisir une plage plus étroite lorsque
possible. Le loopback exige `allow_loopback: true`, à réserver à une cible
intentionnelle. Les ports de contrôle, métadonnées et classes d'adresses
interdites restent refusés même si un réseau large est déclaré. Pour une
cible HTTPS, `tls_fingerprint` est facultatif et privé ; ne jamais publier une
configuration réelle avec ses identifiants, clés ou adresses privées utiles.

Fichier absent : aucune capacité fournisseur. `{"resources":[]}` : annonce
vide explicite qui retire le catalogue précédent après négociation. Fichier
invalide : fournisseur désactivé, contrôle des écrans conservé. Limites de
chargement : 64 Kio, 16 ressources, annonce publique de 12 Kio.

`methods_by_path` et POST restent **non pris en charge** (Q6 ouverte) : une entrée
les contenant est refusée intégralement. Voici seulement le schéma de décision
de la spec, **à ne pas mettre dans relay.json aujourd'hui** :

```json
{"methods_by_path": {"/api/action": ["POST"]}}
```

Le relais transporte des réponses HTTP bornées (16 Mio, 60 s maximum), GET/HEAD
dans cette tranche. WebSocket de cible, SSE, vidéo continue et authentification
interactive ne sont pas livrés. Les CSP et X-Frame-Options de la cible restent
respectés ; ce relais ne rend pas automatiquement une page cadrable dans le
lecteur web. Sans directive `frame-ancestors` de la cible, le repli est `'self'`.

## Approbation et accès écran

Le fournisseur doit annoncer `relay.http.provide` et le contrôleur doit avoir
négocié `relay.http.broker`. La capacité n'est pas offerte sans façade relais.
Les agents v1 continuent leur contrôle habituel, sans devenir fournisseurs.

L'administrateur vérifie la cible, les réseaux et méthodes dans « Ressources
partagées », puis active le condensat affiché. Toute modification impose une
nouvelle approbation. « Afficher sur… » crée un accès propre à un écran distant
et lui envoie le bootstrap ; un écran v2 exige `content.navigate`. Le lien
contient une capacité dans son fragment : ne pas le copier dans une issue,
une capture ou les logs. Le tableau de bord masque ce lien.

La navigation bootstrap échange la capacité par POST contre un cookie hôte
`__Host-relay` ; chaque requête revalide l'approbation et le fournisseur courant.
Désactiver la ressource ou retirer l'accès invalide aussi les flux en cours.
Le contrôleur ne contacte jamais lui-même la cible LAN. Une navigation envoyée
ou un accusé d'application ne prouve pas le rendu à l'écran.

## Public Suffix List et limite SaaS

Un hôte distinct par ressource ne suffit pas à isoler les cookies JavaScript
entre sous-domaines frères. La spec prévoit l'inscription du domaine relais
SaaS à la section PRIVATE de la Public Suffix List, en complément des contrôles
Origin/Fetch et des cookies `__Host-`. Aucune inscription ni propagation n'est
réalisée ou démontrée par ce dépôt.

La demande doit venir du propriétaire du domaine. La PSL indique qu'elle
refuse généralement les petits projets expérimentaux ou entrées temporaires :
ne pas présenter son acceptation comme automatique. Le lancement SaaS multi
locataires attend une décision d'isolation et une preuve dans les navigateurs
cibles. [Procédure officielle PSL](https://publicsuffix.org/submit/).

## Qualification et limites

La CI publique vérifie le checkout exact : dépendances Python verrouillées,
tests applicatifs et contrat frontend, configuration Compose, construction
Linux amd64 et contrat relais dans le runtime Debian. Elle n’utilise aucun
service d’exploitation, identifiant réel ou environnement de préproduction.

La qualification externe reste distincte : DNS/TLS, Host, absence de cache,
bootstrap, GET/HEAD, coupure en cours de réponse et versions croisées. Elle
nécessite un environnement d’essai reçu séparément. Consigner le SHA, le run,
les résultats et les limites, sans cookie, capacité, pin ou dump.

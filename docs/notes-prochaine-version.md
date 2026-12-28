# Prochaine version de TWT Cast

**En préparation.** La version à installer est la [0.9.0-beta1](notes-0.9.0-beta1.md).

## À savoir avant de mettre à jour

- **Pages partagées par le relais expérimental** : elles s’affichent maintenant sur l’écran. Avec la
  0.9.0-beta1, il montrait « Accès refusé ». Une fois le contrôleur à jour, affichez-les de nouveau.
- **Page partagée modifiée** : une page modifiée reçoit une nouvelle
  adresse et repart d’un stockage vide. Si vous aviez déjà modifié une page avec la
  0.9.0-beta1, suivez [Approbation et accès écran](relay-operations.md#approbation-et-accès-écran).
- **Messages de l’écran en anglais** : `DISPLAY_LANGUAGE=en` sur l’agent, avec Docker, le paquet
  Debian ou Ansible. Sans ce réglage, un écran reste en français. La console l’ajoute aux lignes à
  copier pour un écran distant. [Régler la langue](installation.fr.md#langue-de-lécran).
- **Lecteur web** : il suit maintenant la langue du navigateur, français ou anglais. Un lecteur
  déjà associé dans un navigateur réglé en anglais passe donc en anglais ; la page affichée et
  l’association ne changent pas. Il a aussi le fond noir et la police des écrans.

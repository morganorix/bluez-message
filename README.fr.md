# bmessage (bluez-message)

[English](README.md) · **Français**

**SMS et appels d'un iPhone ou d'un Android sur un PC Linux, en Bluetooth uniquement** : aucun serveur tiers, aucun compte Apple ou
Google, aucune application à installer sur le téléphone. Écrit en Rust, interface egui.

Contrairement à KDE Connect / GSConnect, rien ne tourne sur le téléphone : le PC lui parle via les profils
Bluetooth standards (MAP, PBAP, HFP). Fonctionne avec l'**iPhone** comme avec Android.

[![Licence : MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/morganorix/bluez-message)](https://github.com/morganorix/bluez-message/releases)
[![CI](https://github.com/morganorix/bluez-message/actions/workflows/ci.yml/badge.svg)](https://github.com/morganorix/bluez-message/actions/workflows/ci.yml)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Soutenir-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/morganorix)

- **Assistant de configuration** : active l'adaptateur Bluetooth, trouve et appaire le téléphone (code confirmé
  des deux côtés), puis indique ce qu'il faut activer sur celui-ci ; désappairage d'un appareil depuis l'assistant ;
  plusieurs appareils, chacun avec son propre historique.
- **SMS** : lecture et envoi via le profil Bluetooth MAP (par `bluez-obex`), emojis en couleur,
  réactions, liens cliquables avec aperçus facultatifs (titre et image), renvoi en cas d'échec.
- **Conversations** : onglets SMS et Appels, recherche dans les noms et dans le texte de tous les messages,
  sourdine, archivage, suppression locale, export vers un fichier JSON.
- **Contacts** : synchronisés par PBAP (contrôle de la taille toutes les 5 min, lecture complète toutes les heures ; noms dans les conversations, recherche).
- **Appels** : sonnerie, décrocher, refuser, raccrocher, couper le micro, mise en attente, double appel, appels sortants,
  réponses rapides par SMS après un refus. L'audio (mSBC) passe par PipeWire/WirePlumber dans le rôle HFP mains libres.
- **Notifications de bureau** (SMS avec Répondre, appel entrant avec Décrocher / Refuser / Réponse rapide),
  même fenêtre fermée ; niveau de batterie de l'iPhone et voyants de liaison dans l'en-tête.
- **Confidentialité et robustesse** : historique SQLite local (sauvegardé avant chaque migration), journaux sans
  numéros, noms, textes ni adresses, attentes bornées sur chaque échange Bluetooth, service systemd cloisonné,
  interface traduisible (anglais, français), aucune police système requise.

![Conversation](docs/bmessage-conversation.png)
![Réglages](docs/bmessage-settings.png)

## Sommaire

- [Compatibilité](#compatibilité)
- [Composants](#composants)
- [Prérequis](#prérequis)
- [Installation](#installation)
- [Premiers pas](#premiers-pas)
- [Utilisation](#utilisation)
- [Fichiers](#fichiers)
- [Couleurs (matugen)](#couleurs-matugen)
- [Traductions](#traductions)
- [Organisation du code](#organisation-du-code)
- [Développement](#développement)
- [À propos de ce projet](#à-propos-de-ce-projet)
- [Soutien](#soutien)
- [Licence](#licence)

## Compatibilité

| | Statut |
|---|---|
| iPhone (iOS) | SMS, texte des MMS, appels, contacts. **Pas d'iMessage** (non exposé par MAP). |
| Android | SMS, appels, contacts. Autoriser le PC à accéder aux messages et aux contacts quand le téléphone le demande (le service MAP n'apparaît qu'une fois le partage autorisé). |
| Testé sur | Arch Linux, Hyprland, iPhone 11 et un téléphone Android |
| Autres distributions / bureaux | Paquets `.deb` / `.rpm` / Arch signés fournis ; tests communautaires bienvenus <!-- TODO : lister les configurations confirmées --> |

### Limites connues

- iOS n'expose pas iMessage via MAP (seulement les SMS/MMS).
- Les photos et vidéos reçues sur l'iPhone ne passent pas par MAP : elles s'affichent comme une bulle
  « 📷 Photo », l'image reste sur le téléphone.
- Les dossiers MAP `sent`/`outbox` sont vides sur l'iPhone : les messages envoyés depuis l'application sont donc enregistrés localement.
- Les réactions (tapbacks) sont envoyées comme de simples textes (« Liked “…” »).
- Si un téléphone oublie le PC, le désappairer aussi depuis l'assistant avant de réappairer.

## Composants

| Binaire | Rôle |
|---|---|
| `bluez-messaged` | Démon (service utilisateur systemd, dinit ou runit, ou lancé par la fenêtre) : MAP, PBAP, appels, notifications, historique, socket pour les clients. |
| `bluez-message` | Fenêtre principale (entrée de menu : **bmessage**), cliente du démon. |
| `bluez-msg-call` | Petite fenêtre d'appel en cours, lancée par le démon quand un appel est décroché. |
| `bluez-msg` | Outil en ligne de commande (tests MAP/HFP, fichiers de traduction). |

## Prérequis

- Linux avec BlueZ, `bluez-obex`, PipeWire et WirePlumber (≥ 0.5, service `org.pipewire.Telephony`).
- Un serveur de notifications (mako, dunst, swaync…) pour les notifications.
- Vulkan recommandé (rendu plus léger), repli sur OpenGL sinon.
- Aucune police à installer : les icônes (Material Design Icons) et les emojis (Twemoji) sont intégrés.
- Pour compiler : Rust ≥ 1.91 (édition 2024).

## Installation

### Arch Linux

Paquet précompilé (x86_64) depuis les [releases](https://github.com/morganorix/bluez-message/releases),
signé avec la clé `0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0`.

**Compatible avec :**
![Arch Linux](https://img.shields.io/badge/Arch_Linux-1793D1?logo=archlinux&logoColor=white)
![Manjaro](https://img.shields.io/badge/Manjaro-35BF5C?logo=manjaro&logoColor=white)
![EndeavourOS](https://img.shields.io/badge/EndeavourOS-7F7FFF?logo=endeavouros&logoColor=white)
![Garuda](https://img.shields.io/badge/Garuda-2974A8)
— et autres dérivées d'Arch. Sur un Arch sans systemd comme Artix, le paquet fonctionne aussi : installer ensuite le service comme dans [sans systemd](#sans-systemd).

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"

# Une seule fois : faire confiance à la clé de signature
curl -sL "$base/bluez-message.asc" | sudo pacman-key --add -
sudo pacman-key --lsign-key 0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0

# Installer
sudo pacman -U "$base/bluez-message-${VER}-1-x86_64.pkg.tar.zst"
```

Ou compiler depuis un clone du dépôt :

```sh
cd packaging/arch
makepkg -si
```

Le paquet installe les quatre binaires, le service `bluez-messaged` (activé pour chaque session
utilisateur), l'entrée de menu **bmessage**, l'icône et la configuration WirePlumber. Détails :
[`packaging/arch/README.md`](packaging/arch/README.md).

### Debian / Ubuntu (.deb)

Paquet `.deb` précompilé (x86_64) depuis les [releases](https://github.com/morganorix/bluez-message/releases),
signé GPG avec la clé `0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0`. Télécharge le paquet, sa
signature et la clé publique, vérifie, puis installe :

**Compatible avec :**
![Ubuntu](https://img.shields.io/badge/Ubuntu_24.04+-E95420?logo=ubuntu&logoColor=white)
![Debian](https://img.shields.io/badge/Debian_13+-A81D33?logo=debian&logoColor=white)
![Linux Mint](https://img.shields.io/badge/Linux_Mint-87CF3E?logo=linuxmint&logoColor=white)
![Pop!_OS](https://img.shields.io/badge/Pop!__OS-48B9C7?logo=popos&logoColor=white)
![elementary OS](https://img.shields.io/badge/elementary_OS-64BAFF?logo=elementary&logoColor=white)
— et autres dérivées Debian/Ubuntu (amd64).

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"
curl -LO "$base/bluez-message_${VER}-1_amd64.deb"
curl -LO "$base/bluez-message_${VER}-1_amd64.deb.sig"
curl -LO "$base/bluez-message.asc"

# Vérification (une fois : importer la clé)
gpg --import bluez-message.asc
gpg --verify "bluez-message_${VER}-1_amd64.deb.sig" "bluez-message_${VER}-1_amd64.deb"

# Installation (apt tire bluez, bluez-obexd, pipewire, wireplumber…)
sudo apt install "./bluez-message_${VER}-1_amd64.deb"
```

> **Version plus ancienne ?** Le `.deb` demande une glibc 2.35 ou plus récente (Ubuntu 22.04+,
> Debian 12+). Sur un système plus ancien, `apt` le refuse pour une dépendance `libc6` non
> satisfaite. Vérifier avec `ldd --version` ; si elle est plus ancienne,
> [construire le paquet soi-même](#construire-les-paquets-soi-même) sur ce système.

### Fedora (.rpm)

Paquet `.rpm` précompilé (x86_64) depuis les [releases](https://github.com/morganorix/bluez-message/releases),
signé GPG avec la même clé :

**Compatible avec :**
![Fedora](https://img.shields.io/badge/Fedora_40+-51A2DA?logo=fedora&logoColor=white)
![Nobara](https://img.shields.io/badge/Nobara-1E3A8A)
![RHEL](https://img.shields.io/badge/RHEL_10+-EE0000?logo=redhat&logoColor=white)
![Rocky Linux](https://img.shields.io/badge/Rocky_Linux-10B981?logo=rockylinux&logoColor=white)
![AlmaLinux](https://img.shields.io/badge/AlmaLinux-0D597F?logo=almalinux&logoColor=white)
— les clones RHEL nécessitent probablement EPEL pour certaines dépendances.

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"
curl -LO "$base/bluez-message-${VER}-1.x86_64.rpm"
curl -LO "$base/bluez-message-${VER}-1.x86_64.rpm.sig"
curl -LO "$base/bluez-message.asc"

# Vérification (une fois : importer la clé)
gpg --import bluez-message.asc
gpg --verify "bluez-message-${VER}-1.x86_64.rpm.sig" "bluez-message-${VER}-1.x86_64.rpm"

# Installation (dnf résout bluez, bluez-obexd, pipewire, wireplumber…)
sudo dnf install "./bluez-message-${VER}-1.x86_64.rpm"
```

> **Version plus ancienne ?** Le `.rpm` est construit sur Fedora 40 et demande une glibc 2.39
> ou plus récente (Fedora 40+, RHEL/Rocky/AlmaLinux 10+). Sur un système plus ancien, comme
> RHEL 9, `dnf` le refuse faute de `libc.so.6(GLIBC_2.39)`. Vérifier avec `ldd --version` ;
> si elle est plus ancienne, [construire le paquet soi-même](#construire-les-paquets-soi-même)
> sur ce système.

Comme le paquet Arch, les `.deb`/`.rpm` installent les quatre binaires, activent le service
utilisateur `bluez-messaged` pour chaque session, et ajoutent l'entrée de menu **bmessage**,
l'icône et la configuration WirePlumber.

> **Versions recommandées** (pour PipeWire Telephony / appels HFP) : Ubuntu 24.04+,
> Debian 13+, Fedora 40+. Les SMS (MAP) fonctionnent sur des versions plus anciennes ;
> seuls les appels nécessitent le PipeWire récent.

#### Construire les paquets soi-même

Nécessite un Rust récent via [`rustup`](https://rustup.rs) (le projet utilise l'édition 2024) :

```sh
# .deb — sur Debian/Ubuntu
sudo apt-get install -y pkg-config libsqlite3-dev libxkbcommon-dev libwayland-dev
cargo install cargo-deb && cargo deb                         # -> target/debian/*.deb

# .rpm — sur Fedora
sudo dnf install -y gcc pkgconf-pkg-config sqlite-devel libxkbcommon-devel wayland-devel
cargo install cargo-generate-rpm
cargo build --release --features gui && cargo generate-rpm   # -> target/generate-rpm/*.rpm
```

> Construis les paquets distribuables **sur la distribution cible** (ou via le workflow CI
> [Packages](.github/workflows/packages.yml)), pas sur un système rolling-release : un binaire
> lié à une glibc très récente ne tournera pas sur Debian/Ubuntu/Fedora stable.

### Autres distributions (compilation source)

N'importe quelle distribution peut faire tourner bmessage en compilant depuis les
sources — il faut Rust (édition 2024, via [`rustup`](https://rustup.rs)), les fichiers
de développement `sqlite`, `wayland` et `libxkbcommon`, et les services `bluez` +
`bluez-obex`, `pipewire` et `wireplumber`.

```sh
cargo build --release --all-features
install -Dm755 -t ~/.local/bin target/release/{bluez-msg,bluez-messaged,bluez-message,bluez-msg-call}

# Service utilisateur (ExecStart pointé sur ~/.local/bin/bluez-messaged)
install -Dm644 packaging/arch/bluez-messaged.service ~/.config/systemd/user/bluez-messaged.service
sed -i "s#/usr/bin/#$HOME/.local/bin/#" ~/.config/systemd/user/bluez-messaged.service

# Entrée de menu et icône
install -Dm644 packaging/arch/bluez-message.desktop ~/.local/share/applications/bluez-message.desktop
install -Dm644 packaging/arch/bluez-message.svg ~/.local/share/icons/hicolor/scalable/apps/bluez-message.svg

# Audio des appels (rôle HFP mains libres + gain sur l'audio reçu)
install -Dm644 -t ~/.config/wireplumber/wireplumber.conf.d packaging/arch/5{2,3}-*.conf
install -Dm644 -t ~/.local/share/wireplumber/scripts packaging/arch/bluez-message-call-gain.lua

systemctl --user daemon-reload
systemctl --user restart wireplumber
systemctl --user enable --now bluez-messaged
```

Après le redémarrage de WirePlumber, reconnecter l'iPhone (`bluetoothctl disconnect` puis `connect`).

Noms des dépendances et notes par distribution :

- ![Gentoo](https://img.shields.io/badge/Gentoo-54487A?logo=gentoo&logoColor=white) — `dev-db/sqlite`, `dev-libs/wayland`, `x11-libs/libxkbcommon`, `net-wireless/bluez` (avec le USE flag `obex`), `media-video/pipewire`, `media-video/wireplumber` ; Rust via `dev-lang/rust` ou rustup. Suivre les étapes ci-dessus.
- ![Alpine](https://img.shields.io/badge/Alpine_Linux-0D597F?logo=alpinelinux&logoColor=white) — `apk add rust cargo sqlite-dev wayland-dev libxkbcommon-dev bluez bluez-obexd pipewire wireplumber`. Alpine est basée sur musl : le CLI (`bluez-msg`) compile sans souci ; le GUI (wgpu/winit) peut demander du travail, et `gcompat` si une dépendance attend la glibc. Alpine utilise OpenRC : voir [sans systemd](#sans-systemd).
- ![NixOS](https://img.shields.io/badge/NixOS-5277C3?logo=nixos&logoColor=white) — la structure immuable ne convient pas aux `install -D`. Empaqueter en dérivation Nix (`rustPlatform.buildRustPackage` avec `sqlite`, `wayland`, `libxkbcommon` dans `buildInputs`), activer `hardware.bluetooth`, `services.pipewire` et WirePlumber au niveau système, et lancer `bluez-messaged` en service utilisateur via Home Manager. (Un flake pourra être fourni plus tard.)

### Sans systemd

Quand une fenêtre ne joint pas le démon, elle le démarre par le premier moyen qui fonctionne : le service
utilisateur systemd, puis le service utilisateur dinit (`dinitctl start`), puis un service runit surveillé par
ton propre `runsvdir` (`sv up`, cherché dans `$SVDIR`, `~/.config/service`, `~/service`), et en dernier un
lancement direct, détaché de la fenêtre, avec son journal dans `${XDG_STATE_HOME:-~/.local/state}/bluez-messaged.log`.
Deux démons ne tournent jamais ensemble : le second s'arrête aussitôt. Sans gestionnaire de services, un démon
planté est relancé à la prochaine perte de connexion d'une fenêtre ; avec un gestionnaire, c'est lui qui le relance.

Les fichiers de service visent `/usr/bin/bluez-messaged` ; après une compilation source, les pointer vers
`~/.local/bin` comme pour le service systemd (`sed -i "s#/usr/bin/#$HOME/.local/bin/#" <fichier>`).

**dinit** (Artix, Chimera). L'instance utilisateur de dinit doit tourner avec ta session graphique (turnstile ou
`dinit-user-spawn`), sinon le démon n'a ni le D-Bus de session (notifications) ni Wayland (fenêtre d'appel).

```sh
install -Dm644 packaging/dinit/bluez-messaged ~/.config/dinit.d/bluez-messaged
dinitctl enable bluez-messaged
```

**runit** (Artix, Void). runit n'a pas de gestionnaire par utilisateur lancé à la connexion : lancer ton propre
`runsvdir` depuis la session graphique, pour qu'il en reçoive l'environnement. Avec Hyprland, par exemple :
`exec-once = sh -c 'pkill -HUP -u "$USER" -xf "runsvdir $HOME/.config/service"; exec runsvdir "$HOME/.config/service"'`
(le `pkill` arrête le `runsvdir` laissé par une session précédente et ses services, qui gardent l'ancien affichage ;
cette ligne remplace toute ligne qui lance `bluez-messaged` lui-même, sinon ce démon tiendrait le verrou et runit
relancerait sa propre copie en boucle). Un `runsvdir` lancé au démarrage, comme dans le manuel Void, ne marche pas
tel quel : le démon a besoin de `XDG_RUNTIME_DIR` (un dossier 0700 à toi, qui n'existe pas avant la connexion) et de
`HOME`, à fournir dans le script `run` ; même alors, il n'a ni notifications ni fenêtre d'appel. Journaux : `svlogd`,
dans `${XDG_STATE_HOME:-~/.local/state}/bluez-messaged/current`.

```sh
mkdir -p ~/.config/service
cp -r packaging/runit/bluez-messaged ~/.config/service/
SVDIR=~/.config/service sv status bluez-messaged
```

**Autres** (OpenRC, s6, aucun). Rien à installer : ouvrir la fenêtre démarre le démon (lancement direct). Pour le
démarrer avec la session, lancer `bluez-messaged` depuis le démarrage automatique de ton compositeur.

### Volume des appels

L'audio reçu pendant un appel est amplifié de +18 dB (gain linéaire `8.0`), car l'iPhone l'envoie très bas
en HFP (environ -34 dBFS en crête). Pour le modifier, copier le script dans
`~/.local/share/wireplumber/scripts/bluez-message-call-gain.lua` (il est prioritaire sur
`/usr/share/wireplumber/scripts/`), éditer `local GAIN = 8.0` (`1.0` = aucun gain, `4.0` ≈ +12 dB), puis
`systemctl --user restart wireplumber` et reconnecter l'iPhone.

## Premiers pas

1. Ouvrir **bmessage** depuis le menu. Sans appareil configuré, l'assistant de configuration s'ouvre (également
   accessible depuis **Réglages > Appareils > Configurer un appareil**) :
   1. **Adaptateur Bluetooth** : l'activer si nécessaire.
   2. **Appareil** : rechercher, puis appairer le téléphone (confirmer le même code des deux côtés), ou choisir un
      appareil déjà appairé, ou saisir son adresse.
   3. **Réglages du téléphone** : sur iPhone, dans Réglages > Bluetooth > (i) à côté du PC, activer **Afficher
      les notifications** (MAP) et **Synchroniser les contacts** (PBAP) ; sur Android, autoriser l'accès aux messages et aux contacts
      pour le PC dans la demande d'appairage ou dans les réglages de l'appareil Bluetooth ; les voyants Appels (HFP), Messages (MAP) et Contacts (PBAP)
      passent au vert. iOS demande aussi une autorisation au premier accès.
   4. **Terminé**.

   Équivalent manuel : appairer avec `bluetoothctl` (`pair`, `trust`, `connect <adresse>`), écrire l'adresse
   `AA:BB:CC:DD:EE:FF` dans `~/.config/bluez-message/device`, puis `systemctl --user restart bluez-messaged`.

## Utilisation

### Fenêtre principale

- Colonne de gauche, « Contacts » : onglets **SMS** et **Appels** (demi-largeur chacun). Les fixes n'apparaissent que dans Appels,
  sous le nom du contact quand ils figurent dans le carnet d'adresses. Champ « Rechercher » (accents ignorés, format local ou `+33…` ;
  Entrée ouvre le premier résultat). Dès 2 caractères, il cherche aussi dans le texte de tous les messages
  (section « Messages », accents et casse ignorés) : un clic ouvre la conversation sur ce message.
- Clic droit sur une conversation : Sourdine (pas de notification de SMS, les appels sonnent toujours), Archiver (déplacée dans la
  section repliable « Archivées (N) » jusqu'au prochain SMS entrant), Supprimer.
- Fil de discussion : envoi, bouton emoji, bouton d'appel dans l'en-tête ; « Messages plus anciens » en haut charge le reste
  de l'historique. Les liens web (http/https) sont cliquables.
- Clic droit sur une bulle : réaction, Renvoyer, Copier, Supprimer (suppression locale uniquement, jamais sur l'iPhone).
- Un message en attente affiche une barre de progression ; si l'envoi échoue, un bouton le renvoie.
- En-tête : voyants Appels (HFP), Messages (MAP) et Contacts (PBAP), et niveau de batterie de l'iPhone (rouge
  sous 20 %).
- Notification de nouveau SMS : **Répondre** ouvre la fenêtre sur la conversation (lancée si elle était fermée).

Raccourcis : `↑`/`↓` + `Entrée` dans la liste, `Échap`, `Ctrl+F` (recherche), `Ctrl+,` (réglages).

### Appels

Quand le téléphone sonne, une notification propose **Décrocher** / **Refuser** et, pour un numéro de mobile,
**RÉPONSE RAPIDE** : elle refuse l'appel et ouvre la conversation (la fenêtre est lancée si besoin), avec les réponses
rapides sous forme de pastilles au-dessus de la zone de saisie : un clic la remplit, rien n'est envoyé automatiquement. Dans la fenêtre, le
bandeau d'appel propose les mêmes choix. Une fois l'appel établi, la fenêtre
`bluez-msg-call` affiche la durée et les boutons Muet, Attente, Raccrocher (plus Décrocher / Refuser /
Basculer pendant un double appel). Elle se ferme d'elle-même à la fin de l'appel.

### Réglages

Onglets :
- **Général** : langue (appliquée à chaud), pays du numéro de téléphone (Automatique : d'après la langue ou la
  locale ; sert à reconnaître les fixes et à regrouper un numéro écrit `06…` ou `+33…`), Aperçus de liens
  (désactivés par défaut : titre et image sous un lien, récupérés par la fenêtre en https, ce qui révèle votre
  adresse IP au site visé ; adresses privées refusées).
- **Notifications** : nouveaux SMS, appels entrants, masquer le texte des messages.
- **Appareils** : appareil Bluetooth, Connexion automatique, Configurer un appareil.
- **Historique** : durée de conservation (30 / 90 / 365 jours), Exporter l'historique (fichier JSON dans le dossier Téléchargements,
  ou le dossier personnel, lisible par vous seul, seul export de la fenêtre ; messages supprimés exclus), purger les messages supprimés, Effacer l'historique (double
  confirmation, les contacts sont conservés).
- **Réponses** : réponses rapides proposées sous forme de pastilles après **RÉPONSE RAPIDE** (5 au maximum, 160 caractères chacune).

### Ligne de commande

```sh
bluez-msg list <adresse> [inbox|sent|outbox|deleted]   # JSON, un message par ligne
bluez-msg send <adresse> <numéro> "<texte>"
bluez-msg watch <adresse> [--interval 5]
bluez-msg serve <adresse>                              # moteur piloté en JSON sur stdin/stdout
bluez-msg hfp <adresse> [--answer]                     # HFP RFCOMM brut, sans audio (hfp_hf désactivé)
bluez-msg export [--key <numéro>]                      # via le démon : tout l'historique ou une conversation
bluez-msg locale template | check <fichier>
bluez-message --open <numéro>                          # fenêtre sur cette conversation
```

## Fichiers

| Chemin | Contenu |
|---|---|
| `~/.config/bluez-message/device` | Adresse Bluetooth de l'iPhone (0600). |
| `~/.config/bluez-message/settings.json` | Réglages (écrits par le démon uniquement). |
| `~/.config/bluez-message/locales/<langue>.json` | Vos propres traductions. |
| `~/.local/share/bluez-message/history.db` | Historique SQLite (SMS, appels, contacts, marques de lecture). Les numéros sont indexés au format international ; une ancienne base est migrée au démarrage, après copie vers `history.db.bak` (format des clés), `history.db.v<N>.bak` (schéma) ou `history.db.tronques.bak` (réparation unique des envois enregistrés deux fois) ; ces copies sont supprimées au démarrage réussi suivant. Export : `bluez-message-<date>[-<n>].json` dans le dossier Téléchargements (`-2`…`-9` si le nom est pris). |
| `$XDG_RUNTIME_DIR/bluez-message.sock` | Socket du démon (lignes JSON). |
| `~/.config/bluez-message/colors.plm` | Facultatif : palette de couleurs (modèle matugen), rechargée à chaud. |

Variable `BLUEZ_MESSAGE_LANG` : force la langue (`fr`, `en`…).
Variable `BLUEZ_MESSAGE_LOG` : niveau de journalisation (`info` par défaut, sans numéros, noms, textes ni adresses ;
`debug` pour le dépannage, par ex. `systemctl --user edit bluez-messaged` → `Environment=BLUEZ_MESSAGE_LOG=debug`).

### Hyprland (facultatif)

Classes de fenêtres : `bluez-message` (principale ; suggéré : flottante, centrée, 900×640) et `bluez-msg-call`
(appel ; suggéré : flottante, épinglée, 420×150, haut de l'écran).
Quand une notification ouvre une conversation, la fenêtre reçoit le focus via `hyprctl dispatch` (syntaxe Lua).

## Couleurs (matugen)

La fenêtre principale et la popup d'appel lisent leur palette depuis
`~/.config/bluez-message/colors.plm` et la **rechargent à chaud** (sous ~5 s) à chaque
changement — elle peut donc suivre ton schéma Material You
[matugen](https://github.com/InioX/matugen) (généré depuis ton fond d'écran).

Le fichier est juste une liste de lignes `let <nom> = #RRGGBB`. Noms reconnus (le reste
est ignoré ; un nom absent garde sa valeur par défaut) :

| Nom | Rôle | Défaut |
|-----|------|--------|
| `accent` | accent principal | `#b0d18b` |
| `on_accent` | texte/icônes sur l'accent | `#1e3702` |
| `accent2` | accent secondaire | `#bfcbad` |
| `fg` | texte de premier plan | `#e2e3d8` |
| `bg` | fond | `#12140e` |
| `danger` | erreurs / destructif | `#ffb4ab` |

Pour le piloter depuis matugen, ajoute un template et dirige sa sortie vers ce fichier.

`~/.config/matugen/templates/bluez-message.plm` :

```
library Colors {
    let accent    = {{colors.primary.default.hex}}
    let on_accent = {{colors.on_primary.default.hex}}
    let accent2   = {{colors.secondary.default.hex}}
    let fg        = {{colors.on_surface.default.hex}}
    let bg        = {{colors.surface.default.hex}}
    let danger    = {{colors.error.default.hex}}
}
```

`~/.config/matugen/config.toml` :

```toml
[templates.bluez-message]
input_path = "~/.config/matugen/templates/bluez-message.plm"
output_path = "~/.config/bluez-message/colors.plm"
```

Puis `matugen image /chemin/vers/fond.jpg` (à relancer à chaque changement de fond) :
bmessage se repeint avec les nouvelles couleurs, sans redémarrage.

## Traductions

Les textes sont écrits en anglais dans le code et traduits à l'exécution depuis des fichiers JSON.
Pour ajouter une langue, voir [`locales/README.md`](locales/README.md).

## Organisation du code

```
src/
├── lib.rs, main.rs      bibliothèque (cinq couches ci-dessous) ; CLI bluez-msg
├── bin/
│   ├── bluez-messaged.rs        point d'entrée du démon (arguments, redémarrage) : lance controller::daemon
│   ├── bluez-message/main.rs    point d'entrée de la fenêtre principale (arguments, instance unique) : lance view::layout::ui
│   └── bluez-msg-call/main.rs   point d'entrée de la fenêtre d'appel : lance view::page::call
├── core/                socle sans métier : error, log (adresses masquées), i18n, config (socket, fichiers
│                        privés), paths (dossiers XDG), support/ (timestamp : dates MAP, process : pas
│                        de vidage mémoire du processus qui contient les SMS)
├── model/               types et règles partagés, sans accès extérieur : protocol (commandes Command / événements
│                        Out), sms, call, address, bmessage (encodage SMS), numbering, phone, settings,
│                        state/ (conversations, appel, envois, lectures, appareil, pages d'historique, effets),
│                        tapback (réactions), attachment (pièces jointes), protocol/validate (limites des
│                        commandes reçues)
├── service/             accès extérieurs : bluez (appareil, reconnexion), obex + map (MAP), pbap (contacts),
│                        telephony (appels PipeWire), hfp (RFCOMM brut, CLI uniquement), ipc/ (socket lignes JSON,
│                        état envoyé à la connexion, fenêtres ouvertes), setup (agent d'appairage), history/
│                        (SQLite : écriture, lecture, schéma et migrations, export, regroupement des numéros,
│                        réparation) + history_reads, device (iPhone enregistré),
│                        settings_store (settings.json), notify (notifications du bureau), window_launcher
│                        (lancement des fenêtres), daemon_launcher (démarrage du démon : systemd, dinit,
│                        runit ou direct), microphone (micro coupé pendant l'appel, via wpctl)
├── controller/          engine (interrogation MAP, envoi, appels), json_lines (moteur sur stdin/stdout),
│                        daemon/ (événements, commandes, contacts, surveillance de la liaison, batterie)
└── view/                egui : theme/ (thème, icônes MDI), widget/ (widgets, emojis Twemoji, aperçus
                         de liens, adresses publiques seulement), layout/ (fenêtre principale, focus
                         Hyprland), page/ (liste des conversations, fil,
                         saisie, réglages, assistant de configuration, fenêtre d'appel), démarrage
tests/layers.rs          chaque couche n'utilise qu'elle-même et celles placées au-dessus dans cette liste (view jamais controller)
tests/naming.rs          noms complets : aucune abréviation dans les identifiants ni les noms de fichiers
assets/mdi/              SVG Material Design Icons (blancs), LICENSE, NOTICE
assets/twemoji/          NOTICE (Twemoji CC-BY 4.0 ; les emojis viennent de la crate twemoji-assets)
locales/                 fr.json (intégré), template.json, README
packaging/arch/          PKGBUILD, service systemd, .desktop, icône, configuration WirePlumber
packaging/aur/           PKGBUILD AUR (sources depuis le tag GitHub)
packaging/debian/        scripts mainteneur .deb (activation du service utilisateur)
packaging/dinit/         service utilisateur dinit
packaging/runit/         service runit (run + journal svlogd) pour un runsvdir utilisateur
.github/workflows/       CI (clippy/tests, cargo-deny) et Packages (.deb/.rpm/Arch signés, sur tags)
deny.toml, .cargo/       règles cargo-deny et cargo-audit (alertes de sécurité, licences, sources)
clippy.toml, rustfmt.toml  réglages de l'analyse du code et du formatage
```

## Développement

```sh
cargo build --all-features
cargo test --all-features
cargo clippy --all-features --all-targets -- -D warnings
cargo deny check advisories licenses bans sources          # nécessite cargo-deny
```

Chaque nouvelle chaîne `translate!("…")` doit être ajoutée à `locales/template.json` (vérifié par le test
`template_matches_sources`).

## À propos de ce projet

« Vibe coded » : le code a été écrit par une IA ([Claude Code](https://claude.com/claude-code))
sous la direction de l'auteur, qui a fixé ses lignes directrices de structure, d'optimisation et de sécurité, et
l'a testé sur son propre matériel (iPhone 11 et un téléphone Android, Arch Linux, Hyprland).
Les rapports de bugs et retours sont bienvenus dans les [issues](https://github.com/morganorix/bluez-message/issues).

## Soutien

Si bmessage vous est utile, vous pouvez le soutenir :

[![Me soutenir sur Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/morganorix)

## Licence

[MIT](LICENSE)

Ressources intégrées :
- [Material Design Icons](https://pictogrammers.com/library/mdi/) (Apache-2.0), recolorées, voir [assets/mdi/NOTICE](assets/mdi/NOTICE).
- Graphismes [Twemoji](https://github.com/jdecked/twemoji) (CC-BY 4.0) via la crate `twemoji-assets`.

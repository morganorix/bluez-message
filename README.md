# bmessage (bluez-message)

**English** · [Français](README.fr.md)

**iPhone and Android texts and calls on a Linux PC, over Bluetooth only**: no third-party server, no Apple or
Google account, no app to install on the phone. Written in Rust, egui interface.

Unlike KDE Connect / GSConnect, nothing runs on the phone: the PC talks to it through standard Bluetooth
profiles (MAP, PBAP, HFP). Works with **iPhone** as well as Android.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/morganorix/bluez-message)](https://github.com/morganorix/bluez-message/releases)
[![CI](https://github.com/morganorix/bluez-message/actions/workflows/ci.yml/badge.svg)](https://github.com/morganorix/bluez-message/actions/workflows/ci.yml)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/morganorix)

- **Setup assistant**: turns the Bluetooth adapter on, finds and pairs the phone (code confirmed on
  both sides), then tells you what to enable on it; unpair a device from the assistant; several devices,
  each with its own history.
- **Texts**: read and send through the Bluetooth MAP profile (via `bluez-obex`), colour emojis,
  reactions, clickable links with optional previews (title and image), resend on failure.
- **Conversations**: SMS and Calls tabs, search in names and in the text of every message,
  mute, archive, local deletion, export to a JSON file.
- **Contacts**: synced over PBAP (size check every 5 min, full read every hour; names in conversations, search).
- **Calls**: ringing, answer, decline, hang up, mute, hold, call waiting, outgoing calls, quick replies
  by text after declining. Audio (mSBC) goes through PipeWire/WirePlumber in the HFP hands-free role.
- **Desktop notifications** (texts with Reply, incoming call with Answer / Decline / Quick reply),
  even with the window closed; iPhone battery level and link lights in the header.
- **Privacy and robustness**: local SQLite history (backed up before each migration), logs without
  numbers, names, texts or addresses, bounded waits on every Bluetooth exchange, sandboxed systemd service,
  translatable interface (English, French), no system font needed.

![Conversation](docs/bmessage-conversation.png)
![Settings](docs/bmessage-settings.png)

## Contents

- [Compatibility](#compatibility)
- [Components](#components)
- [Requirements](#requirements)
- [Installation](#installation)
- [Getting started](#getting-started)
- [Usage](#usage)
- [Files](#files)
- [Colours (matugen)](#colours-matugen)
- [Translations](#translations)
- [Code layout](#code-layout)
- [Development](#development)
- [About this project](#about-this-project)
- [Support](#support)
- [License](#license)

## Compatibility

| | Status |
|---|---|
| iPhone (iOS) | Texts (SMS, text of MMS), calls, contacts. **No iMessage** (not exposed over MAP). |
| Android | Texts, calls, contacts. Allow the PC to access messages and contacts when the phone asks (the MAP service only appears once sharing is allowed). |
| Tested on | Arch Linux, Hyprland, iPhone 11 and one Android phone |
| Other distributions / desktops | Signed `.deb` / `.rpm` / Arch packages provided; community testing welcome <!-- TODO: list confirmed setups --> |

### Known limits

- iOS does not expose iMessage over MAP (only SMS/MMS text).
- Photos and videos received on the iPhone are not sent over MAP: they show as a "📷 Photo" bubble, the
  picture stays on the phone.
- The MAP `sent`/`outbox` folders are empty on the iPhone, so messages sent from the app are recorded locally.
- Reactions (tapbacks) are sent as plain texts ("Liked “…”").
- If a phone forgets the PC, unpair it from the assistant too before pairing again.

## Components

| Binary | Role |
|---|---|
| `bluez-messaged` | Daemon (user service: systemd, dinit or runit, or started by the window): MAP, PBAP, calls, notifications, history, socket for clients. |
| `bluez-message` | Main window (menu entry: **bmessage**), client of the daemon. |
| `bluez-msg-call` | Small ongoing-call window, started by the daemon when a call is answered. |
| `bluez-msg` | Command-line tool (MAP/HFP tests, translation files). |

## Requirements

- Linux with BlueZ, `bluez-obex`, PipeWire and WirePlumber (≥ 0.5, `org.pipewire.Telephony` service).
- A notification server (mako, dunst, swaync…) for notifications.
- Vulkan recommended (lighter rendering), OpenGL fallback otherwise.
- No font to install: icons (Material Design Icons) and emojis (Twemoji) are embedded.
- To build: Rust ≥ 1.91 (2024 edition).

## Installation

### Arch Linux

Prebuilt package (x86_64) from the [releases](https://github.com/morganorix/bluez-message/releases),
signed with key `0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0`.

**Compatible with:**
![Arch Linux](https://img.shields.io/badge/Arch_Linux-1793D1?logo=archlinux&logoColor=white)
![Manjaro](https://img.shields.io/badge/Manjaro-35BF5C?logo=manjaro&logoColor=white)
![EndeavourOS](https://img.shields.io/badge/EndeavourOS-7F7FFF?logo=endeavouros&logoColor=white)
![Garuda](https://img.shields.io/badge/Garuda-2974A8)
— and other Arch derivatives. On Arch without systemd, such as Artix, the package works too: then set up the service as in [without systemd](#without-systemd).

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"

# Once: trust the signing key
curl -sL "$base/bluez-message.asc" | sudo pacman-key --add -
sudo pacman-key --lsign-key 0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0

# Install
sudo pacman -U "$base/bluez-message-${VER}-1-x86_64.pkg.tar.zst"
```

Or build it from a clone of the repository:

```sh
cd packaging/arch
makepkg -si
```

The package installs the four binaries, the `bluez-messaged` service (enabled for every user
session), the **bmessage** menu entry, the icon and the WirePlumber configuration. Details (French):
[`packaging/arch/README.md`](packaging/arch/README.md).

### Debian / Ubuntu (.deb)

Prebuilt `.deb` (x86_64) from the [releases](https://github.com/morganorix/bluez-message/releases),
GPG-signed with key `0FC9047F715A691A8C0F1BFDCB996B67A2CEA2E0`. Download the package, its
signature and the public key, verify, then install:

**Compatible with:**
![Ubuntu](https://img.shields.io/badge/Ubuntu_24.04+-E95420?logo=ubuntu&logoColor=white)
![Debian](https://img.shields.io/badge/Debian_13+-A81D33?logo=debian&logoColor=white)
![Linux Mint](https://img.shields.io/badge/Linux_Mint-87CF3E?logo=linuxmint&logoColor=white)
![Pop!_OS](https://img.shields.io/badge/Pop!__OS-48B9C7?logo=popos&logoColor=white)
![elementary OS](https://img.shields.io/badge/elementary_OS-64BAFF?logo=elementary&logoColor=white)
— and other Debian/Ubuntu derivatives (amd64).

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"
curl -LO "$base/bluez-message_${VER}-1_amd64.deb"
curl -LO "$base/bluez-message_${VER}-1_amd64.deb.sig"
curl -LO "$base/bluez-message.asc"

# Verify (once: import the key)
gpg --import bluez-message.asc
gpg --verify "bluez-message_${VER}-1_amd64.deb.sig" "bluez-message_${VER}-1_amd64.deb"

# Install (apt pulls in bluez, bluez-obexd, pipewire, wireplumber…)
sudo apt install "./bluez-message_${VER}-1_amd64.deb"
```

> **Older release?** The `.deb` needs glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+).
> On an older system `apt` refuses it with an unmet `libc6` dependency. Check with
> `ldd --version`; if it is older, [build the package yourself](#build-the-packages-yourself)
> on that system.

### Fedora (.rpm)

Prebuilt `.rpm` (x86_64) from the [releases](https://github.com/morganorix/bluez-message/releases),
GPG-signed with the same key:

**Compatible with:**
![Fedora](https://img.shields.io/badge/Fedora_40+-51A2DA?logo=fedora&logoColor=white)
![Nobara](https://img.shields.io/badge/Nobara-1E3A8A)
![RHEL](https://img.shields.io/badge/RHEL_10+-EE0000?logo=redhat&logoColor=white)
![Rocky Linux](https://img.shields.io/badge/Rocky_Linux-10B981?logo=rockylinux&logoColor=white)
![AlmaLinux](https://img.shields.io/badge/AlmaLinux-0D597F?logo=almalinux&logoColor=white)
— RHEL clones likely need EPEL for some dependencies.

```sh
VER=2.0.0
base="https://github.com/morganorix/bluez-message/releases/download/v$VER"
curl -LO "$base/bluez-message-${VER}-1.x86_64.rpm"
curl -LO "$base/bluez-message-${VER}-1.x86_64.rpm.sig"
curl -LO "$base/bluez-message.asc"

# Verify (once: import the key)
gpg --import bluez-message.asc
gpg --verify "bluez-message-${VER}-1.x86_64.rpm.sig" "bluez-message-${VER}-1.x86_64.rpm"

# Install (dnf resolves bluez, bluez-obexd, pipewire, wireplumber…)
sudo dnf install "./bluez-message-${VER}-1.x86_64.rpm"
```

> **Older release?** The `.rpm` is built on Fedora 40 and needs glibc 2.39 or newer
> (Fedora 40+, RHEL/Rocky/AlmaLinux 10+). On an older system, such as RHEL 9, `dnf`
> refuses it with a missing `libc.so.6(GLIBC_2.39)`. Check with `ldd --version`; if it is
> older, [build the package yourself](#build-the-packages-yourself) on that system.

Like the Arch package, the `.deb`/`.rpm` install the four binaries, enable the
`bluez-messaged` user service for every user session, and add the **bmessage** menu
entry, the icon and the WirePlumber configuration.

> **Supported baselines** (for PipeWire Telephony / HFP calls): Ubuntu 24.04+,
> Debian 13+, Fedora 40+. SMS (MAP) works on older releases; only the call features
> need the newer PipeWire.

#### Build the packages yourself

Requires a recent Rust via [`rustup`](https://rustup.rs) (the project needs the 2024 edition):

```sh
# .deb — on Debian/Ubuntu
sudo apt-get install -y pkg-config libsqlite3-dev libxkbcommon-dev libwayland-dev
cargo install cargo-deb && cargo deb                         # -> target/debian/*.deb

# .rpm — on Fedora
sudo dnf install -y gcc pkgconf-pkg-config sqlite-devel libxkbcommon-devel wayland-devel
cargo install cargo-generate-rpm
cargo build --release --features gui && cargo generate-rpm   # -> target/generate-rpm/*.rpm
```

> Build distributable packages **on the target distribution** (or via the CI
> [Packages workflow](.github/workflows/packages.yml)), not on a rolling-release
> system: a binary linked against a very recent glibc will not run on stable
> Debian/Ubuntu/Fedora.

### Other distributions (build from source)

Any distribution can run bmessage by building from source — needs Rust (2024
edition, via [`rustup`](https://rustup.rs)) plus the `sqlite`, `wayland` and
`libxkbcommon` development files, and the `bluez` + `bluez-obex`, `pipewire` and
`wireplumber` runtime services.

```sh
cargo build --release --all-features
install -Dm755 -t ~/.local/bin target/release/{bluez-msg,bluez-messaged,bluez-message,bluez-msg-call}

# User service (ExecStart pointed at ~/.local/bin/bluez-messaged)
install -Dm644 packaging/arch/bluez-messaged.service ~/.config/systemd/user/bluez-messaged.service
sed -i "s#/usr/bin/#$HOME/.local/bin/#" ~/.config/systemd/user/bluez-messaged.service

# Menu entry and icon
install -Dm644 packaging/arch/bluez-message.desktop ~/.local/share/applications/bluez-message.desktop
install -Dm644 packaging/arch/bluez-message.svg ~/.local/share/icons/hicolor/scalable/apps/bluez-message.svg

# Call audio (HFP hands-free role + gain on received audio)
install -Dm644 -t ~/.config/wireplumber/wireplumber.conf.d packaging/arch/5{2,3}-*.conf
install -Dm644 -t ~/.local/share/wireplumber/scripts packaging/arch/bluez-message-call-gain.lua

systemctl --user daemon-reload
systemctl --user restart wireplumber
systemctl --user enable --now bluez-messaged
```

After restarting WirePlumber, reconnect the iPhone (`bluetoothctl disconnect` then `connect`).

Dependency names and notes per distribution:

- ![Gentoo](https://img.shields.io/badge/Gentoo-54487A?logo=gentoo&logoColor=white) — `dev-db/sqlite`, `dev-libs/wayland`, `x11-libs/libxkbcommon`, `net-wireless/bluez` (with the `obex` USE flag), `media-video/pipewire`, `media-video/wireplumber`; Rust from `dev-lang/rust` or rustup. Follow the steps above.
- ![Alpine](https://img.shields.io/badge/Alpine_Linux-0D597F?logo=alpinelinux&logoColor=white) — `apk add rust cargo sqlite-dev wayland-dev libxkbcommon-dev bluez bluez-obexd pipewire wireplumber`. Alpine is musl-based: the CLI (`bluez-msg`) builds cleanly; the GUI (wgpu/winit) may need extra work, and `gcompat` if a dependency expects glibc. Alpine uses OpenRC: see [without systemd](#without-systemd).
- ![NixOS](https://img.shields.io/badge/NixOS-5277C3?logo=nixos&logoColor=white) — the immutable layout does not fit the `install -D` steps. Package it as a Nix derivation (`rustPlatform.buildRustPackage` with `sqlite`, `wayland`, `libxkbcommon` in `buildInputs`), enable `hardware.bluetooth`, `services.pipewire` and WirePlumber at the system level, and run `bluez-messaged` as a Home Manager user service. (A flake may be provided later.)

### Without systemd

When a window cannot reach the daemon, it starts it by the first means that works: the systemd user service,
then the dinit user service (`dinitctl start`), then a runit service supervised by your own `runsvdir`
(`sv up`, looked up in `$SVDIR`, `~/.config/service`, `~/service`), and lastly a direct launch, detached from
the window, logging to `${XDG_STATE_HOME:-~/.local/state}/bluez-messaged.log`. Two daemons never run together:
the second one stops at once. Without a service manager, a crashed daemon is restarted the next time a window
loses it; with one, the manager restarts it.

The service files assume `/usr/bin/bluez-messaged`; after a build from source, point them at `~/.local/bin`
as for the systemd service (`sed -i "s#/usr/bin/#$HOME/.local/bin/#" <file>`).

**dinit** (Artix, Chimera). The user instance of dinit must run with your graphical session (turnstile or
`dinit-user-spawn`), or the daemon has neither the session D-Bus (notifications) nor Wayland (call window).

```sh
install -Dm644 packaging/dinit/bluez-messaged ~/.config/dinit.d/bluez-messaged
dinitctl enable bluez-messaged
```

**runit** (Artix, Void). runit has no per-user manager started at login: run a `runsvdir` of your own from
the graphical session, so that it gets the session's environment. With Hyprland, for example:
`exec-once = sh -c 'pkill -HUP -u "$USER" -xf "runsvdir $HOME/.config/service"; exec runsvdir "$HOME/.config/service"'`
(the `pkill` stops the `runsvdir` left by a previous session and its services, which keep the old display; use this
line instead of any line that starts `bluez-messaged` itself, or that daemon would hold the lock and runit would
restart its own copy in a loop). A `runsvdir` started at boot, as in the Void handbook, does not work as is: the
daemon needs `XDG_RUNTIME_DIR` (a 0700 directory of yours, which does not exist before login) and `HOME`, to be
set in the `run` script; even then it has no notifications nor call window. Logs: `svlogd`, in
`${XDG_STATE_HOME:-~/.local/state}/bluez-messaged/current`.

```sh
mkdir -p ~/.config/service
cp -r packaging/runit/bluez-messaged ~/.config/service/
SVDIR=~/.config/service sv status bluez-messaged
```

**Other** (OpenRC, s6, none). Nothing to install: opening the window starts the daemon (direct launch). To start
it with the session instead, run `bluez-messaged` from your compositor's autostart.

### Call volume

Received call audio is amplified by +18 dB (linear gain `8.0`), because the iPhone sends it very low
over HFP (around -34 dBFS at peak). To change it, copy the script to
`~/.local/share/wireplumber/scripts/bluez-message-call-gain.lua` (it takes precedence over
`/usr/share/wireplumber/scripts/`), edit `local GAIN = 8.0` (`1.0` = no gain, `4.0` ≈ +12 dB), then
`systemctl --user restart wireplumber` and reconnect the iPhone.

## Getting started

1. Open **bmessage** from the menu. Without a configured device, the setup assistant opens (also
   available from **Settings > Devices > Set up a device**):
   1. **Bluetooth adapter**: turn it on if needed.
   2. **Device**: search, then pair the phone (confirm the same code on both sides), or pick an
      already paired one, or type its address.
   3. **Phone settings**: on iPhone, in Settings > Bluetooth > (i) next to the PC, enable **Show
      Notifications** (MAP) and **Sync Contacts** (PBAP); on Android, allow access to messages and contacts
      for the PC in the pairing prompt or the Bluetooth device settings; the Calls (HFP), Messages (MAP) and Contacts (PBAP) lights
      turn green. iOS also asks for permission on first access.
   4. **Done**.

   Manual equivalent: pair with `bluetoothctl` (`pair`, `trust`, `connect <address>`), write the address
   `AA:BB:CC:DD:EE:FF` to `~/.config/bluez-message/device`, then `systemctl --user restart bluez-messaged`.

## Usage

### Main window

- Left column, "Contacts": **SMS** and **Calls** tabs (half width each). Landlines only appear in Calls,
  under the contact name when they are in the address book. "Search" field (accents ignored, local or `+33…` format;
  Enter opens the first result). From 2 characters it also searches the text of every message
  ("Messages" section, accents and case ignored): a click opens the conversation on that message.
- Right-click on a conversation: Mute (no SMS notification, calls still ring), Archive (moved to the
  collapsible "Archived (N)" section until the next incoming SMS), Delete.
- Thread: send, emoji button, call button in the header; "Older messages" at the top loads the rest
  of the history. Web links (http/https) are clickable.
- Right-click on a bubble: reaction, Resend, Copy, Delete (local deletion only, never on the iPhone).
- A pending message shows a progress bar; if sending fails, a button resends it.
- Header: Calls (HFP), Messages (MAP) and Contacts (PBAP) lights, and the iPhone battery level (red
  below 20 %).
- New SMS notification: **Reply** opens the window on the conversation (started if closed).

Shortcuts: `↑`/`↓` + `Enter` in the list, `Esc`, `Ctrl+F` (search), `Ctrl+,` (settings).

### Calls

When the phone rings, a notification offers **Answer** / **Decline**, plus, for a mobile number,
**QUICK REPLY**: it declines and opens the conversation (the window is started if needed), with the quick
replies as chips above the input: a click fills it, nothing is sent automatically. In the window, the call
banner offers the same choices. Once the call is up, the
`bluez-msg-call` window shows the duration and the Mute, Hold, Hang up buttons (plus Answer / Decline /
Swap during call waiting). It closes by itself when the call ends.

### Settings

Tabs:
- **General**: language (applied live), phone number country (Automatic: from the language or the
  locale; used to recognise landlines and to group a number written as `06…` or `+33…`), Link previews
  (off by default: title and image under a link, fetched by the window over https, which reveals your
  IP address to the linked site; private addresses refused).
- **Notifications**: new SMS, incoming calls, hide message text.
- **Devices**: Bluetooth device, Connect automatically, Set up a device.
- **History**: retention (30 / 90 / 365 days), Export history (JSON file in the Downloads folder,
  or the home folder, readable by you only, the only export in the window; deleted messages left out), purge deleted messages, Clear history (double
  confirmation, contacts are kept).
- **Replies**: quick replies offered as chips after **QUICK REPLY** (5 at most, 160 characters each).

### Command line

```sh
bluez-msg list <address> [inbox|sent|outbox|deleted]   # JSON, one message per line
bluez-msg send <address> <number> "<text>"
bluez-msg watch <address> [--interval 5]
bluez-msg serve <address>                              # engine driven by JSON over stdin/stdout
bluez-msg hfp <address> [--answer]                     # raw RFCOMM HFP, no audio (hfp_hf disabled)
bluez-msg export [--key <number>]                     # via the daemon: whole history or one conversation
bluez-msg locale template | check <file>
bluez-message --open <number>                          # window on that conversation
```

## Files

| Path | Content |
|---|---|
| `~/.config/bluez-message/device` | iPhone Bluetooth address (0600). |
| `~/.config/bluez-message/settings.json` | Settings (written by the daemon only). |
| `~/.config/bluez-message/locales/<lang>.json` | Your own translations. |
| `~/.local/share/bluez-message/history.db` | SQLite history (texts, calls, contacts, read marks). Numbers are keyed in international format; an older database is migrated at startup, after a copy to `history.db.bak` (key format), `history.db.v<N>.bak` (schema) or `history.db.tronques.bak` (one-time repair of sends recorded twice); these copies are removed at the next successful start. Export: `bluez-message-<date>[-<n>].json` in the Downloads folder (`-2`…`-9` if the name is taken). |
| `$XDG_RUNTIME_DIR/bluez-message.sock` | Daemon socket (JSON lines). |
| `~/.config/bluez-message/colors.plm` | Optional: colour palette (matugen template), reloaded live. |

`BLUEZ_MESSAGE_LANG` variable: forces the language (`fr`, `en`…).
`BLUEZ_MESSAGE_LOG` variable: log level (`info` by default, without numbers, names, texts or addresses;
`debug` for troubleshooting, e.g. `systemctl --user edit bluez-messaged` → `Environment=BLUEZ_MESSAGE_LOG=debug`).

### Hyprland (optional)

Window classes: `bluez-message` (main; suggested: floating, centred, 900×640) and `bluez-msg-call`
(call; suggested: floating, pinned, 420×150, top of the screen).
When a notification opens a conversation, the window is focused with `hyprctl dispatch` (Lua syntax).

## Colours (matugen)

The main window and the call popup read their palette from
`~/.config/bluez-message/colors.plm` and **reload it live** (within ~5 s) whenever it
changes — so it can follow your [matugen](https://github.com/InioX/matugen) Material You
scheme (generated from your wallpaper).

The file is just a list of `let <name> = #RRGGBB` lines. Recognised names (anything else
is ignored; a missing one keeps its default):

| Name | Role | Default |
|------|------|---------|
| `accent` | primary accent | `#b0d18b` |
| `on_accent` | text/icons on the accent | `#1e3702` |
| `accent2` | secondary accent | `#bfcbad` |
| `fg` | foreground text | `#e2e3d8` |
| `bg` | background | `#12140e` |
| `danger` | errors / destructive | `#ffb4ab` |

To drive it from matugen, add a template and point its output at that file.

`~/.config/matugen/templates/bluez-message.plm`:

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

`~/.config/matugen/config.toml`:

```toml
[templates.bluez-message]
input_path = "~/.config/matugen/templates/bluez-message.plm"
output_path = "~/.config/bluez-message/colors.plm"
```

Then `matugen image /path/to/wallpaper.jpg` (re-run on each wallpaper change): bmessage
repaints itself with the new colours, no restart.

## Translations

Texts are written in English in the code and translated at run time from JSON files.
To add a language, see [`locales/README.md`](locales/README.md).

## Code layout

```
src/
├── lib.rs, main.rs      library (five layers below); bluez-msg CLI
├── bin/
│   ├── bluez-messaged.rs        daemon entry point (arguments, restart): runs controller::daemon
│   ├── bluez-message/main.rs    main window entry point (arguments, single instance): runs view::layout::ui
│   └── bluez-msg-call/main.rs   call window entry point: runs view::page::call
├── core/                base without business logic: error, log (masked addresses), i18n, config (socket,
│                        private files), paths (XDG directories), support/ (timestamp: MAP dates,
│                        process: no core dumps of the memory that holds SMS)
├── model/               shared types and rules, no outside access: protocol (Command commands / Out events),
│                        sms, call, address, bmessage (SMS encoding), numbering, phone, settings,
│                        state/ (conversations, call, sends, reads, device, history pages, effects),
│                        tapback (reactions), attachment, protocol/validate (limits of received commands)
├── service/             outside access: bluez (device, reconnection), obex + map (MAP), pbap (contacts),
│                        telephony (PipeWire calls), hfp (raw RFCOMM, CLI only), ipc/ (JSON-lines socket,
│                        snapshot on connection, open windows), setup (pairing agent), history/ (SQLite:
│                        store, reader, schema and migrations, export, rekey, repair) + history_reads, device (saved iPhone),
│                        settings_store (settings.json), notify (desktop notifications), window_launcher
│                        (starts the windows), daemon_launcher (starts the daemon: systemd, dinit, runit
│                        or direct), microphone (call mute via wpctl)
├── controller/          engine (MAP polling, sending, calls), json_lines (engine on stdin/stdout),
│                        daemon/ (events, commands, contacts, link watch, battery)
└── view/                egui: theme/ (theme, icons MDI), widget/ (widgets, emojis Twemoji, link
                         previews, public addresses only), layout/ (main window, Hyprland focus), page/ (conversation list, thread, composer,
                         settings, setup assistant, call window), startup
tests/layers.rs          each layer only uses itself and the layers above it in this list (view never uses controller)
tests/naming.rs          full names: no abbreviation in identifiers or file names
assets/mdi/              Material Design Icons SVG (white), LICENSE, NOTICE
assets/twemoji/          NOTICE (Twemoji CC-BY 4.0; the emojis come from the twemoji-assets crate)
locales/                 fr.json (embedded), template.json, README
packaging/arch/          PKGBUILD, systemd service, .desktop, icon, WirePlumber config
packaging/aur/           AUR PKGBUILD (sources from the GitHub tag)
packaging/debian/        .deb maintainer scripts (enable the user service)
packaging/dinit/         dinit user service
packaging/runit/         runit service (run + svlogd log) for a user runsvdir
.github/workflows/       CI (clippy/tests, cargo-deny) and Packages (signed .deb/.rpm/Arch on tags)
deny.toml, .cargo/       cargo-deny and cargo-audit rules (advisories, licences, sources)
clippy.toml, rustfmt.toml  lint and format settings
```

## Development

```sh
cargo build --all-features
cargo test --all-features
cargo clippy --all-features --all-targets -- -D warnings
cargo deny check advisories licenses bans sources          # needs cargo-deny
```

Every new `translate!("…")` string must be added to `locales/template.json` (checked by the
`template_matches_sources` test).

## About this project

"Vibe coded": the code was written by an AI ([Claude Code](https://claude.com/claude-code))
under the direction of the author, who set its structural, optimisation and security guidelines and
tested it on his own hardware (iPhone 11 and an Android phone, Arch Linux, Hyprland).
Bug reports and feedback are welcome in [issues](https://github.com/morganorix/bluez-message/issues).

## Support

If bmessage helps you, you can support it:

[![Support me on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/morganorix)

## License

[MIT](LICENSE)

Embedded assets:
- [Material Design Icons](https://pictogrammers.com/library/mdi/) (Apache-2.0), recoloured, see [assets/mdi/NOTICE](assets/mdi/NOTICE).
- [Twemoji](https://github.com/jdecked/twemoji) graphics (CC-BY 4.0) through the `twemoji-assets` crate.
